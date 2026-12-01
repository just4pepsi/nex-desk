//! `nex-host` 被控端主程序：负责屏幕采集、H.264 编码、QUIC 传输以及远端键鼠输入注入。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nex_capture::dxgi::DxgiCapturer;
use nex_capture::ScreenCapturer;
use nex_codec::h264::OpenH264Encoder;
use nex_codec::VideoEncoder;
use nex_core::{
    ControlMessage, HostConfig, NexError, Result, SignalingMessage, VideoCodecKind,
    VideoFrameHeader,
};
use nex_input::win_inject::WindowsInputInjector;
use nex_input::InputInjector;
use nex_net::{
    connect_relay, recv_relay_packet, send_relay_video_frame, QuicEndpoint, QuicSession,
    RelayPacket, SignalingClient,
};
use std::net::SocketAddr;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    let config = HostConfig::default();
    info!(addr = %config.listen_addr, "正在启动 nex-host QUIC 服务端...");

    let endpoint = QuicEndpoint::bind_server(config.listen_addr)?;
    info!(addr = %config.listen_addr, "nex-host 已就绪，等待控制端连接");

    // 若设置了 NEX_SERVER（例如 "1.2.3.4:21115"），则连接公网信令服务器并注册设备 ID
    if let Ok(server_str) = std::env::var("NEX_SERVER") {
        if let Ok(server_addr) = server_str.parse::<SocketAddr>() {
            let device_id =
                std::env::var("NEX_DEVICE_ID").unwrap_or_else(|_| "host-001".to_string());
            let cfg = config.clone();
            tokio::spawn(async move {
                run_signaling_loop(server_addr, device_id, cfg).await;
            });
        } else {
            warn!(%server_str, "NEX_SERVER 格式无效，期望 IP:PORT");
        }
    }

    // 持续接收控制端连接
    while let Some(incoming) = endpoint.accept().await {
        let cfg = config.clone();
        tokio::spawn(async move {
            match incoming.await {
                Ok(conn) => {
                    let remote = conn.remote_address();
                    info!(%remote, "控制端已连接");
                    if let Err(e) = handle_session(QuicSession::new(conn), cfg).await {
                        warn!(%remote, error = %e, "会话结束或发生错误");
                    } else {
                        info!(%remote, "控制端会话正常结束");
                    }
                }
                Err(e) => {
                    warn!(error = %e, "QUIC 握手失败");
                }
            }
        });
    }

    Ok(())
}

/// 处理单个控制端会话：同时运行控制消息接收（键鼠注入）与视频采集编码发送循环。
async fn handle_session(session: QuicSession, config: HostConfig) -> Result<()> {
    let keyframe_requested = Arc::new(AtomicBool::new(true));
    let running = Arc::new(AtomicBool::new(true));

    // 1. 启动控制消息接收任务（接收键鼠事件与关键帧请求）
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
                            if let Err(e) = injector.inject_mouse(&ev) {
                                warn!(error = %e, "注入鼠标事件失败");
                            }
                        }
                        ControlMessage::Key(ev) => {
                            if let Err(e) = injector.inject_key(&ev) {
                                warn!(error = %e, "注入键盘事件失败");
                            }
                        }
                        ControlMessage::RequestKeyFrame => {
                            ctrl_kf.store(true, Ordering::Relaxed);
                        }
                        ControlMessage::Ping { timestamp_us } => {
                            let _ = ctrl_session
                                .send_control(&ControlMessage::Pong { timestamp_us })
                                .await;
                        }
                        ControlMessage::Pong { .. }
                        | ControlMessage::AuthRequest { .. }
                        | ControlMessage::AuthResponse { .. }
                        | ControlMessage::ResolutionChange { .. }
                        | ControlMessage::QoSReport { .. } => {}
                    },
                    Err(e) => {
                        warn!(error = %e, "读取控制消息失败");
                    }
                },
                Err(e) => {
                    info!(error = %e, "控制流已关闭");
                    break;
                }
            }
        }
    });

    // 2. 启动视频采集、H.264 编码与 QUIC 发送线程
    let rt_handle = tokio::runtime::Handle::current();
    let video_session = session.clone();
    let video_kf = Arc::clone(&keyframe_requested);
    let video_running = Arc::clone(&running);

    let video_res = tokio::task::spawn_blocking(move || {
        run_video_loop(video_session, config, video_kf, video_running, rt_handle)
    })
    .await;

    running.store(false, Ordering::Relaxed);
    ctrl_handle.abort();

    match video_res {
        Ok(res) => res,
        Err(e) => Err(NexError::Io(std::io::Error::other(format!(
            "视频线程异常退出: {e}"
        )))),
    }
}

/// 阻塞循环：采集桌面画面 -> H.264 编码 -> 通过 QUIC 发送视频帧。
fn run_video_loop(
    session: QuicSession,
    config: HostConfig,
    keyframe_requested: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    rt: tokio::runtime::Handle,
) -> Result<()> {
    let mut capturer = DxgiCapturer::new(0)?;
    let (width, height) = capturer.dimensions();
    let fps = config.video.target_fps.max(1);
    let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);

    info!(width, height, fps, bitrate_kbps = config.video.bitrate_kbps, "DXGI 采集与 H.264 编码器初始化完成");

    let mut encoder = OpenH264Encoder::new(width, height, fps, config.video.bitrate_kbps)?;
    let start_time = Instant::now();
    let mut frame_id: u64 = 0;

    while running.load(Ordering::Relaxed) {
        let loop_start = Instant::now();

        if keyframe_requested.swap(false, Ordering::Relaxed) {
            encoder.request_keyframe();
        }

        match capturer.capture_frame(16) {
            Ok(Some(frame)) => {
                let timestamp_us = start_time.elapsed().as_micros() as u64;
                match encoder.encode_bgra(&frame.data, frame.width, frame.height, timestamp_us) {
                    Ok(packet) => {
                        frame_id += 1;
                        let header = VideoFrameHeader {
                            frame_id,
                            timestamp_us: packet.timestamp_us,
                            is_keyframe: packet.is_keyframe,
                            codec: VideoCodecKind::H264,
                            width: frame.width,
                            height: frame.height,
                            payload_len: packet.data.len() as u32,
                        };

                        if let Err(e) = rt.block_on(session.send_video_frame(&header, &packet.data)) {
                            warn!(error = %e, "发送视频帧失败，结束会话");
                            break;
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, "H.264 编码失败");
                    }
                }
            }
            Ok(None) => {
                // 桌面画面无变化，跳过本帧
            }
            Err(e) => {
                warn!(error = %e, "DXGI 抓屏失败");
            }
        }

        let elapsed = loop_start.elapsed();
        if elapsed < frame_interval {
            std::thread::sleep(frame_interval - elapsed);
        }
    }

    Ok(())
}

/// 连接公网信令服务器，监听控制端发起的中继/打洞请求。
async fn run_signaling_loop(server_addr: SocketAddr, device_id: String, config: HostConfig) {
    let local_addrs = vec![config.listen_addr];
    let mut client = match SignalingClient::connect(server_addr, device_id.clone(), local_addrs).await {
        Ok(c) => {
            info!(%device_id, public_addr = %c.public_addr, "已注册到信令服务器");
            c
        }
        Err(e) => {
            warn!(error = %e, "连接信令服务器失败");
            return;
        }
    };

    while let Ok(msg) = client.recv().await {
        if let SignalingMessage::RelayFallback {
            session_id,
            mut relay_addr,
        } = msg
        {
            if relay_addr.ip().is_unspecified() {
                relay_addr.set_ip(server_addr.ip());
            }
            info!(session_id, %relay_addr, "收到中继会话分配，正在接入中继...");
            let cfg = config.clone();
            tokio::spawn(async move {
                match connect_relay(relay_addr, session_id).await {
                    Ok(stream) => {
                        if let Err(e) = handle_relay_session(stream, cfg).await {
                            warn!(session_id, error = %e, "中继会话结束");
                        }
                    }
                    Err(e) => warn!(session_id, error = %e, "连接中继端口失败"),
                }
            });
        }
    }
}

/// 处理单个中继 TCP 会话：接收控制消息注入键鼠，并采集编码视频帧发送。
async fn handle_relay_session(
    stream: tokio::net::TcpStream,
    config: HostConfig,
) -> Result<()> {
    let (mut reader, writer) = stream.into_split();
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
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
                Err(_) => break,
            }
        }
    });

    let rt_handle = tokio::runtime::Handle::current();
    let video_kf = Arc::clone(&keyframe_requested);
    let video_running = Arc::clone(&running);
    let video_res = tokio::task::spawn_blocking(move || {
        let mut capturer = DxgiCapturer::new(0)?;
        let (width, height) = capturer.dimensions();
        let fps = config.video.target_fps.max(1);
        let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
        let mut encoder = OpenH264Encoder::new(width, height, fps, config.video.bitrate_kbps)?;
        let start_time = Instant::now();
        let mut frame_id: u64 = 0;

        while video_running.load(Ordering::Relaxed) {
            let loop_start = Instant::now();
            if video_kf.swap(false, Ordering::Relaxed) {
                encoder.request_keyframe();
            }
            if let Ok(Some(frame)) = capturer.capture_frame(16) {
                let timestamp_us = start_time.elapsed().as_micros() as u64;
                if let Ok(packet) =
                    encoder.encode_bgra(&frame.data, frame.width, frame.height, timestamp_us)
                {
                    frame_id += 1;
                    let header = VideoFrameHeader {
                        frame_id,
                        timestamp_us: packet.timestamp_us,
                        is_keyframe: packet.is_keyframe,
                        codec: VideoCodecKind::H264,
                        width: frame.width,
                        height: frame.height,
                        payload_len: packet.data.len() as u32,
                    };
                    let send_res = rt_handle.block_on(async {
                        let mut w = writer.lock().await;
                        send_relay_video_frame(&mut *w, &header, &packet.data).await
                    });
                    if send_res.is_err() {
                        break;
                    }
                }
            }
            let elapsed = loop_start.elapsed();
            if elapsed < frame_interval {
                std::thread::sleep(frame_interval - elapsed);
            }
        }
        Ok::<(), NexError>(())
    })
    .await;

    running.store(false, Ordering::Relaxed);
    ctrl_handle.abort();
    video_res.map_err(|e| NexError::Io(std::io::Error::other(format!("视频线程异常: {e}"))))?
}
