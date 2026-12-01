mod renderer;

use eframe::egui;
use eframe::egui_wgpu;
use nex_codec::h264::OpenH264Decoder;
use nex_codec::{DecodedFrame, VideoDecoder};
use nex_core::SignalingMessage;
use nex_net::{
    connect_relay, recv_relay_packet, QuicEndpoint, QuicSession, RelayPacket, SignalingClient,
};
use renderer::{YuvGpuState, YuvPaintCallback};
use std::net::SocketAddr;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Runtime;
use tracing::{error, info, warn};

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("NexDesk - 原生低延迟远程桌面")
            .with_inner_size([1280.0, 760.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "NexDesk",
        options,
        Box::new(|cc| Ok(Box::new(NexClientApp::new(cc)))),
    )
}

/// 纯 Rust 原生控制端应用（无 WebView）。
struct NexClientApp {
    target_addr: String,
    server_addr: String,
    target_id: String,
    status_text: String,
    connected: bool,
    runtime: Arc<Runtime>,
    gpu_state: Option<Arc<Mutex<YuvGpuState>>>,
    frame_rx: Option<mpsc::Receiver<DecodedFrame>>,
    latest_frame: Option<DecodedFrame>,
}

impl NexClientApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let gpu_state = cc.wgpu_render_state.as_ref().map(|rs| {
            Arc::new(Mutex::new(YuvGpuState::new(&rs.device, rs.target_format)))
        });

        let runtime = Arc::new(Runtime::new().expect("创建 Tokio 运行时失败"));

        Self {
            target_addr: "127.0.0.1:21118".to_string(),
            server_addr: std::env::var("NEX_SERVER").unwrap_or_else(|_| "127.0.0.1:21115".to_string()),
            target_id: "host-001".to_string(),
            status_text: "未连接".to_string(),
            connected: false,
            runtime,
            gpu_state,
            frame_rx: None,
            latest_frame: None,
        }
    }

    /// 发起局域网 QUIC 连接并启动后台视频解码循环。
    fn connect(&mut self, ctx: egui::Context) {
        let Ok(addr) = self.target_addr.parse::<SocketAddr>() else {
            self.status_text = "地址格式无效（示例: 127.0.0.1:21118）".to_string();
            return;
        };

        let (tx, rx) = mpsc::sync_channel::<DecodedFrame>(2);
        self.frame_rx = Some(rx);
        self.connected = true;
        self.status_text = format!("正在连接 {addr}...");

        let rt = self.runtime.clone();
        std::thread::spawn(move || {
            rt.block_on(async move {
                let session = match QuicEndpoint::connect_client(addr).await {
                    Ok(s) => s,
                    Err(e) => {
                        error!("连接被控端失败: {e}");
                        return;
                    }
                };

                let mut decoder = match OpenH264Decoder::new() {
                    Ok(d) => d,
                    Err(e) => {
                        error!("初始化解码器失败: {e}");
                        return;
                    }
                };

                // 持续接收单向视频流并解码送入渲染队列。
                loop {
                    match session.connection().accept_uni().await {
                        Ok(mut stream) => {
                            if let Ok((header, payload)) = QuicSession::recv_video_frame(&mut stream).await {
                                if let Ok(Some(frame)) = decoder.decode(&payload, header.timestamp_us) {
                                    let _ = tx.try_send(frame);
                                    ctx.request_repaint();
                                }
                            }
                        }
                        Err(e) => {
                            error!("QUIC 连接已断开: {e}");
                            break;
                        }
                    }
                }
            });
        });
    }

    /// 通过公网信令服务器连接目标设备（优先尝试直连候选地址，失败自动回落到中继）。
    fn connect_via_signaling(&mut self, ctx: egui::Context) {
        let Ok(srv_addr) = self.server_addr.parse::<SocketAddr>() else {
            self.status_text = "信令地址格式无效（示例: 1.2.3.4:21115）".to_string();
            return;
        };
        let target_id = self.target_id.trim().to_string();
        if target_id.is_empty() {
            self.status_text = "请输入目标设备 ID".to_string();
            return;
        }

        let (tx, rx) = mpsc::sync_channel::<DecodedFrame>(2);
        self.frame_rx = Some(rx);
        self.connected = true;
        self.status_text = format!("正在通过信令连接 {target_id}...");

        let rt = self.runtime.clone();
        std::thread::spawn(move || {
            rt.block_on(async move {
                let my_id = format!("client-{}", std::process::id());
                let mut client = match SignalingClient::connect(srv_addr, my_id.clone(), vec![]).await {
                    Ok(c) => c,
                    Err(e) => {
                        error!("连接信令服务器失败: {e}");
                        return;
                    }
                };

                if let Err(e) = client.request_punch(my_id, target_id).await {
                    error!("发送打洞请求失败: {e}");
                    return;
                }

                let mut candidates = Vec::new();
                let mut relay_info: Option<(u64, SocketAddr)> = None;

                // 等待服务端返回候选地址与中继兜底信息
                for _ in 0..2 {
                    match tokio::time::timeout(Duration::from_secs(3), client.recv()).await {
                        Ok(Ok(SignalingMessage::PunchCandidates { candidates: c, .. })) => {
                            candidates = c;
                        }
                        Ok(Ok(SignalingMessage::RelayFallback { session_id, mut relay_addr })) => {
                            if relay_addr.ip().is_unspecified() {
                                relay_addr.set_ip(srv_addr.ip());
                            }
                            relay_info = Some((session_id, relay_addr));
                        }
                        _ => break,
                    }
                }

                let mut decoder = match OpenH264Decoder::new() {
                    Ok(d) => d,
                    Err(e) => {
                        error!("初始化解码器失败: {e}");
                        return;
                    }
                };

                // 1. 优先尝试直连候选地址（1.5 秒超时）
                for addr in candidates {
                    if let Ok(Ok(session)) =
                        tokio::time::timeout(Duration::from_millis(1500), QuicEndpoint::connect_client(addr)).await
                    {
                        info!(%addr, "P2P 直连成功");
                        while let Ok(mut stream) = session.connection().accept_uni().await {
                            if let Ok((header, payload)) = QuicSession::recv_video_frame(&mut stream).await {
                                if let Ok(Some(frame)) = decoder.decode(&payload, header.timestamp_us) {
                                    let _ = tx.try_send(frame);
                                    ctx.request_repaint();
                                }
                            }
                        }
                        return;
                    }
                }

                // 2. 直连失败，自动回落到中继
                if let Some((session_id, relay_addr)) = relay_info {
                    warn!(session_id, %relay_addr, "直连失败，自动切换为中继模式");
                    match connect_relay(relay_addr, session_id).await {
                        Ok(mut stream) => {
                            while let Ok(pkt) = recv_relay_packet(&mut stream).await {
                                if let RelayPacket::Video(header, payload) = pkt {
                                    if let Ok(Some(frame)) = decoder.decode(&payload, header.timestamp_us) {
                                        let _ = tx.try_send(frame);
                                        ctx.request_repaint();
                                    }
                                }
                            }
                        }
                        Err(e) => error!("连接中继服务器失败: {e}"),
                    }
                }
            });
        });
    }
}

impl eframe::App for NexClientApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 从后台解码线程拉取最新一帧。
        if let Some(rx) = &self.frame_rx {
            while let Ok(frame) = rx.try_recv() {
                self.status_text = format!("已连接 ({}x{})", frame.width, frame.height);
                self.latest_frame = Some(frame);
            }
        }

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("直连地址:");
                ui.add(egui::TextEdit::singleline(&mut self.target_addr).desired_width(130.0));
                if ui.button("直连").clicked() {
                    self.connect(ctx.clone());
                }
                ui.separator();
                ui.label("信令:");
                ui.add(egui::TextEdit::singleline(&mut self.server_addr).desired_width(130.0));
                ui.label("设备ID:");
                ui.add(egui::TextEdit::singleline(&mut self.target_id).desired_width(90.0));
                if ui.button("连接设备").clicked() {
                    self.connect_via_signaling(ctx.clone());
                }
                ui.separator();
                ui.label(&self.status_text);
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let rect = ui.available_rect_before_wrap();
            if let Some(gpu_state) = &self.gpu_state {
                let pending_frame = self.latest_frame.take();
                let cb = egui_wgpu::Callback::new_paint_callback(
                    rect,
                    YuvPaintCallback {
                        gpu_state: gpu_state.clone(),
                        pending_frame,
                    },
                );
                ui.painter().add(cb);
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label("wgpu 渲染器未就绪");
                });
            }
        });
    }
}
