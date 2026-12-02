//! 内嵌被控端后台服务：使 `nex-client` 同时具备被控端能力（本地 QUIC 监听 + 公网信令注册/中继 + 屏幕采集编码 + 键鼠注入）。

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nex_capture::dxgi::DxgiCapturer;
use nex_capture::ScreenCapturer;
use nex_codec::h264::OpenH264Encoder;
use nex_codec::VideoEncoder;
use nex_core::{
    ControlMessage, HostConfig, Result, SignalingMessage, VideoCodecKind, VideoFrameHeader,
};
use nex_input::win_inject::WindowsInputInjector;
use nex_input::InputInjector;
use nex_net::{
    connect_relay, recv_relay_packet, send_relay_video_frame, QuicEndpoint, QuicSession,
    RelayPacket, SignalingClient,
};
use tracing::{info, warn};

/// 启动内嵌被控端后台服务，返回用于停止服务的原子标志。
pub fn start_host_service(
    runtime: &tokio::runtime::Handle,
    device_id: String,
    server_addr: Option<SocketAddr>,
    status_tx: mpsc::Sender<String>,
) -> Arc<AtomicBool> {
    let active = Arc::new(AtomicBool::new(true));
    let config = HostConfig::default();

    // 1. 启动本地 QUIC 监听（局域网直连）
    let quic_active = Arc::clone(&active);
    let quic_cfg = config.clone();
    let quic_status_tx = status_tx.clone();
    runtime.spawn(async move {
        let endpoint = match QuicEndpoint::bind_server(quic_cfg.listen_addr) {
            Ok(ep) => {
                let _ = quic_status_tx
                    .send(format!("被控服务已就绪 (QUIC {})", quic_cfg.listen_addr));
                ep
            }
            Err(e) => {
                warn!(error = %e, "本地 QUIC 被控监听启动失败");
                let _ = quic_status_tx.send(format!("本地 QUIC 监听失败: {e}"));
                return;
            }
        };

        while quic_active.load(Ordering::Relaxed) {
            tokio::select! {
                incoming = endpoint.accept() => {
                    let Some(incoming) = incoming else { break; };
                    let cfg = quic_cfg.clone();
                    let stx = quic_status_tx.clone();
                    tokio::spawn(async move {
                        match incoming.await {
                            Ok(conn) => {
                                let remote = conn.remote_address();
                                let _ = stx.send(format!("收到远程控制连接: {remote}"));
                                if let Err(e) = handle_quic_session(QuicSession::new(conn), cfg).await {
                                    warn!(%remote, error = %e, "被控 QUIC 会话结束");
                                }
                                let _ = stx.send("被控服务待命中".to_string());
                            }
                            Err(e) => {
                                warn!(error = %e, "QUIC 握手失败");
                            }
                        }
                    });
                }
                _ = tokio::time::sleep(Duration::from_millis(300)) => {}
            }
        }
    });

    // 2. 若配置了公网信令服务器，则注册本机设备 ID 并等待中继会话
    if let Some(addr) = server_addr {
        let sig_active = Arc::clone(&active);
        let sig_cfg = config;
        let sig_status_tx = status_tx;
        runtime.spawn(async move {
            run_signaling_loop(addr, device_id, sig_cfg, sig_active, sig_status_tx).await;
        });
    }

    active
}

/// 处理单个 QUIC 控制端会话：同时运行键鼠注入与屏幕采集编码发送。
async fn handle_quic_session(session: QuicSession, config: HostConfig) -> Result<()> {
    let keyframe_requested = Arc::new(AtomicBool::new(true));
    let running = Arc::new(AtomicBool::new(true));

    let ctrl_session = session.clone();
    let ctrl_kf = Arc::clone(&keyframe_requested);
    let ctrl_running = Arc::clone(&running);
    let ctrl_handle = tokio::spawn(async move {
        let mut injector = WindowsInputInjector::new();
        while ctrl_running.load(Ordering::Relaxed) {
            match ctrl_session.connection().accept_uni().await {
                Ok(mut recv) => match QuicSession::recv_control(&mut recv).await {
                    Ok(msg) => match msg {
                        ControlMessage::Mouse(ev) => {
                            let _ = injector.inject_mouse(&ev);
                        }
                        ControlMessage::Key(ev) => {
                            let _ = injector.inject_key(&ev);
                        }
                        ControlMessage::RequestKeyFrame => {
                            ctrl_kf.store(true, Ordering::Relaxed);
                        }
                        ControlMessage::Ping { timestamp_us } => {
                            let _ = ctrl_session
                                .send_control(&ControlMessage::Pong { timestamp_us })
                                .await;
                        }
                        _ => {}
                    },
                    Err(e) => warn!(error = %e, "读取控制消息失败"),
                },
                Err(_) => {
                    ctrl_running.store(false, Ordering::Relaxed);
                    break;
                }
            }
        }
    });

    let vid_running = Arc::clone(&running);
    let vid_kf = Arc::clone(&keyframe_requested);
    let fps = config.video.target_fps.max(1);
    let bitrate_kbps = config.video.bitrate_kbps;
    let rt = tokio::runtime::Handle::current();

    let vid_handle = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut capturer = DxgiCapturer::new(0)?;
        let (width, height) = capturer.dimensions();
        let mut encoder = OpenH264Encoder::new(width, height, fps, bitrate_kbps)?;
        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
        let start_time = Instant::now();
        let mut seq: u64 = 0;

        while vid_running.load(Ordering::Relaxed) {
            let tick_start = Instant::now();
            if vid_kf.swap(false, Ordering::Relaxed) {
                encoder.request_keyframe();
            }

            if let Ok(Some(frame)) = capturer.capture_frame(16) {
                let timestamp_us = start_time.elapsed().as_micros() as u64;
                if let Ok(pkt) =
                    encoder.encode_bgra(&frame.data, frame.width, frame.height, timestamp_us)
                {
                    let header = VideoFrameHeader {
                        frame_id: seq,
                        timestamp_us,
                        width,
                        height,
                        is_keyframe: pkt.is_keyframe,
                        codec: VideoCodecKind::H264,
                        payload_len: pkt.data.len() as u32,
                    };
                    seq = seq.wrapping_add(1);
                    if rt.block_on(session.send_video_frame(&header, &pkt.data)).is_err() {
                        vid_running.store(false, Ordering::Relaxed);
                        break;
                    }
                }
            }

            let elapsed = tick_start.elapsed();
            if elapsed < frame_interval {
                std::thread::sleep(frame_interval - elapsed);
            }
        }
        Ok(())
    });

    let _ = ctrl_handle.await;
    running.store(false, Ordering::Relaxed);
    let _ = vid_handle.await;
    Ok(())
}

/// 公网信令循环：向 `nex-server` 注册本机设备 ID，并在收到中继指令时建立转发会话。
async fn run_signaling_loop(
    server_addr: SocketAddr,
    device_id: String,
    config: HostConfig,
    active: Arc<AtomicBool>,
    status_tx: mpsc::Sender<String>,
) {
    let local_addrs = vec![config.listen_addr];

    while active.load(Ordering::Relaxed) {
        match SignalingClient::connect(server_addr, device_id.clone(), local_addrs.clone()).await {
            Ok(mut sig) => {
                info!(%device_id, %server_addr, "内嵌被控端已注册到公网信令");
                let _ = status_tx.send(format!("公网信令已在线 (ID: {device_id})"));
                while active.load(Ordering::Relaxed) {
                    match sig.recv().await {
                        Ok(SignalingMessage::RelayFallback {
                            session_id,
                            mut relay_addr,
                        }) => {
                            if relay_addr.ip().is_unspecified() {
                                relay_addr.set_ip(server_addr.ip());
                            }
                            let cfg = config.clone();
                            let stx = status_tx.clone();
                            tokio::spawn(async move {
                                let _ = stx.send("收到公网中继远程控制请求".to_string());
                                if let Err(e) =
                                    handle_relay_session(relay_addr, session_id, cfg).await
                                {
                                    warn!(error = %e, "公网中继会话结束");
                                }
                                let _ = stx.send("公网信令已在线".to_string());
                            });
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            Err(e) => {
                warn!(error = %e, "连接公网信令失败，3秒后重试");
                let _ = status_tx.send("公网信令未连接（仅局域网可用）".to_string());
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// 通过公网 21117 中继通道处理被控会话。
async fn handle_relay_session(
    relay_addr: SocketAddr,
    session_id: u64,
    config: HostConfig,
) -> Result<()> {
    let stream = connect_relay(relay_addr, session_id).await?;
    let (mut reader, mut writer) = stream.into_split();

    let keyframe_requested = Arc::new(AtomicBool::new(true));
    let running = Arc::new(AtomicBool::new(true));

    let ctrl_kf = Arc::clone(&keyframe_requested);
    let ctrl_running = Arc::clone(&running);
    let ctrl_handle = tokio::spawn(async move {
        let mut injector = WindowsInputInjector::new();
        while ctrl_running.load(Ordering::Relaxed) {
            match recv_relay_packet(&mut reader).await {
                Ok(RelayPacket::Control(msg)) => match msg {
                    ControlMessage::Mouse(ev) => {
                        let _ = injector.inject_mouse(&ev);
                    }
                    ControlMessage::Key(ev) => {
                        let _ = injector.inject_key(&ev);
                    }
                    ControlMessage::RequestKeyFrame => {
                        ctrl_kf.store(true, Ordering::Relaxed);
                    }
                    _ => {}
                },
                Ok(_) => {}
                Err(_) => {
                    ctrl_running.store(false, Ordering::Relaxed);
                    break;
                }
            }
        }
    });

    let (vid_tx, mut vid_rx) = tokio::sync::mpsc::channel::<(VideoFrameHeader, Vec<u8>)>(4);
    let writer_handle = tokio::spawn(async move {
        while let Some((header, payload)) = vid_rx.recv().await {
            if send_relay_video_frame(&mut writer, &header, &payload)
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let vid_running = Arc::clone(&running);
    let vid_kf = Arc::clone(&keyframe_requested);
    let fps = config.video.target_fps.max(1);
    let bitrate_kbps = config.video.bitrate_kbps;

    let vid_handle = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut capturer = DxgiCapturer::new(0)?;
        let (width, height) = capturer.dimensions();
        let mut encoder = OpenH264Encoder::new(width, height, fps, bitrate_kbps)?;
        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
        let start_time = Instant::now();
        let mut seq: u64 = 0;

        while vid_running.load(Ordering::Relaxed) {
            let tick_start = Instant::now();
            if vid_kf.swap(false, Ordering::Relaxed) {
                encoder.request_keyframe();
            }

            if let Ok(Some(frame)) = capturer.capture_frame(16) {
                let timestamp_us = start_time.elapsed().as_micros() as u64;
                if let Ok(pkt) =
                    encoder.encode_bgra(&frame.data, frame.width, frame.height, timestamp_us)
                {
                    let header = VideoFrameHeader {
                        frame_id: seq,
                        timestamp_us,
                        width,
                        height,
                        is_keyframe: pkt.is_keyframe,
                        codec: VideoCodecKind::H264,
                        payload_len: pkt.data.len() as u32,
                    };
                    seq = seq.wrapping_add(1);
                    if vid_tx.blocking_send((header, pkt.data)).is_err() {
                        vid_running.store(false, Ordering::Relaxed);
                        break;
                    }
                }
            }
            let elapsed = tick_start.elapsed();
            if elapsed < frame_interval {
                std::thread::sleep(frame_interval - elapsed);
            }
        }
        Ok(())
    });

    let _ = ctrl_handle.await;
    running.store(false, Ordering::Relaxed);
    let _ = vid_handle.await;
    let _ = writer_handle.await;
    Ok(())
}
