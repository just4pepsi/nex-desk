mod host_service;
mod renderer;

use eframe::egui;
use eframe::egui_wgpu;
use host_service::start_host_service;
use nex_codec::h264::OpenH264Decoder;
use nex_codec::{DecodedFrame, VideoDecoder};
use nex_core::SignalingMessage;
use nex_net::{
    connect_relay, recv_relay_packet, QuicEndpoint, QuicSession, RelayPacket, SignalingClient,
};
use renderer::{YuvGpuState, YuvPaintCallback};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;
use tracing::{error, info, warn};

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("NexDesk - 远程桌面")
            .with_inner_size([1060.0, 680.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "NexDesk",
        options,
        Box::new(|cc| Ok(Box::new(NexClientApp::new(cc)))),
    )
}

/// 主界面导航模块。
#[derive(PartialEq, Eq, Clone, Copy)]
enum NavTab {
    RemoteAssist,
    MyDevices,
    Settings,
}

/// “我的设备”中的设备条目。
#[derive(Clone)]
struct SavedDevice {
    name: String,
    device_id: String,
    direct_addr: String,
}

/// 生成 9 位数字设备 ID（优先使用环境变量 `NEX_DEVICE_ID`）。
fn generate_9_digit_id() -> String {
    if let Ok(id) = std::env::var("NEX_DEVICE_ID") {
        let digits: String = id.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 9 {
            return digits;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(123456789);
    let pid = std::process::id() as u64;
    let val = 100_000_000 + ((nanos ^ (pid << 16)) % 900_000_000);
    format!("{val:09}")
}

/// 生成 6 位数字临时密码。
fn generate_temp_password() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(654321);
    let code = 100_000 + (nanos % 900_000);
    format!("{code:06}")
}

/// 将 9 位设备 ID 格式化为 `295 308 395` 三段式展示。
fn format_device_id(id: &str) -> String {
    let clean: String = id.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() == 9 {
        format!("{} {} {}", &clean[0..3], &clean[3..6], &clean[6..9])
    } else {
        clean
    }
}

/// 纯 Rust 原生一体化客户端（参考 UU远程 交互设计）。
struct NexClientApp {
    active_tab: NavTab,
    // 控制端状态
    target_addr: String,
    server_addr: String,
    target_id: String,
    target_password: String,
    status_text: String,
    connected: bool,
    recent_ids: Vec<String>,
    // 被控端状态
    local_device_id: String,
    temp_password: String,
    show_password: bool,
    copied_hint_until: Option<std::time::Instant>,
    host_enabled: bool,
    host_active_flag: Option<Arc<AtomicBool>>,
    host_status: String,
    host_status_rx: mpsc::Receiver<String>,
    host_status_tx: mpsc::Sender<String>,
    // 我的设备列表
    saved_devices: Vec<SavedDevice>,
    new_device_name: String,
    new_device_id: String,
    new_device_addr: String,
    // 运行时与渲染
    runtime: Arc<Runtime>,
    gpu_state: Option<Arc<Mutex<YuvGpuState>>>,
    frame_rx: Option<mpsc::Receiver<DecodedFrame>>,
    latest_frame: Option<DecodedFrame>,
}

impl NexClientApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_chinese_fonts(&cc.egui_ctx);
        setup_light_theme(&cc.egui_ctx);
        let gpu_state = cc.wgpu_render_state.as_ref().map(|rs| {
            Arc::new(Mutex::new(YuvGpuState::new(&rs.device, rs.target_format)))
        });

        let runtime = Arc::new(Runtime::new().expect("创建 Tokio 运行时失败"));
        let server_addr =
            std::env::var("NEX_SERVER").unwrap_or_else(|_| "127.0.0.1:21115".to_string());
        let local_device_id = generate_9_digit_id();
        let temp_password = generate_temp_password();

        let (host_status_tx, host_status_rx) = mpsc::channel();
        let parsed_server = server_addr.parse::<SocketAddr>().ok();
        let host_active_flag = Some(start_host_service(
            runtime.handle(),
            local_device_id.clone(),
            parsed_server,
            host_status_tx.clone(),
        ));

        Self {
            active_tab: NavTab::RemoteAssist,
            target_addr: "127.0.0.1:21118".to_string(),
            server_addr,
            target_id: String::new(),
            target_password: String::new(),
            status_text: String::new(),
            connected: false,
            recent_ids: vec![],
            local_device_id,
            temp_password,
            show_password: false,
            copied_hint_until: None,
            host_enabled: true,
            host_active_flag,
            host_status: "正在启动被控服务...".to_string(),
            host_status_rx,
            host_status_tx,
            saved_devices: vec![SavedDevice {
                name: "本机回环测试".to_string(),
                device_id: "123456789".to_string(),
                direct_addr: "127.0.0.1:21118".to_string(),
            }],
            new_device_name: String::new(),
            new_device_id: String::new(),
            new_device_addr: String::new(),
            runtime,
            gpu_state,
            frame_rx: None,
            latest_frame: None,
        }
    }

    /// 切换被控服务启停状态。
    fn toggle_host_service(&mut self, enable: bool) {
        if let Some(flag) = self.host_active_flag.take() {
            flag.store(false, Ordering::Relaxed);
        }
        self.host_enabled = enable;
        if enable {
            let parsed_server = self.server_addr.parse::<SocketAddr>().ok();
            self.host_active_flag = Some(start_host_service(
                self.runtime.handle(),
                self.local_device_id.clone(),
                parsed_server,
                self.host_status_tx.clone(),
            ));
            self.host_status = "正在启动被控服务...".to_string();
        } else {
            self.host_status = "被控服务已暂停".to_string();
        }
    }

    /// 发起局域网 QUIC 直连。
    fn start_connect(&mut self) {
        let addr: SocketAddr = match self.target_addr.parse() {
            Ok(a) => a,
            Err(e) => {
                self.status_text = format!("地址格式错误: {e}");
                return;
            }
        };

        let (tx, rx) = mpsc::channel::<DecodedFrame>();
        self.frame_rx = Some(rx);
        self.connected = true;
        self.status_text = format!("正在直连 {addr}...");

        self.runtime.spawn(async move {
            if let Err(e) = run_quic_client(addr, tx).await {
                error!(error = %e, "控制端直连会话异常结束");
            }
        });
    }

    /// 通过 9 位设备 ID 和临时密码连接目标设备。
    fn start_connect_by_id(&mut self) {
        let server_addr: SocketAddr = match self.server_addr.parse() {
            Ok(a) => a,
            Err(e) => {
                self.status_text = format!("信令地址格式错误: {e}");
                return;
            }
        };
        let clean_id: String = self.target_id.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean_id.len() != 9 {
            self.status_text = "请输入 9 位数字设备 ID".to_string();
            return;
        }
        if self.target_password.trim().is_empty() {
            self.status_text = "请输入临时密码".to_string();
            return;
        }

        if !self.recent_ids.contains(&clean_id) {
            self.recent_ids.insert(0, clean_id.clone());
            if self.recent_ids.len() > 5 {
                self.recent_ids.pop();
            }
        }

        let (tx, rx) = mpsc::channel::<DecodedFrame>();
        self.frame_rx = Some(rx);
        self.connected = true;
        self.status_text = format!("正在连接设备 {}...", format_device_id(&clean_id));

        self.runtime.spawn(async move {
            if let Err(e) = run_signaling_client(server_addr, clean_id, tx).await {
                error!(error = %e, "公网控制端会话异常结束");
            }
        });
    }

    /// 断开当前远程控制会话，返回主界面。
    fn disconnect(&mut self) {
        self.connected = false;
        self.frame_rx = None;
        self.latest_frame = None;
        self.status_text.clear();
    }
}

impl eframe::App for NexClientApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.host_status_rx.try_recv() {
            self.host_status = msg;
        }

        if let Some(rx) = &self.frame_rx {
            while let Ok(frame) = rx.try_recv() {
                self.latest_frame = Some(frame);
            }
        }

        // 已连接时显示远程画面控制视图
        if self.connected {
            egui::TopBottomPanel::top("remote_toolbar").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&self.status_text);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("断开并返回").clicked() {
                            self.disconnect();
                        }
                    });
                });
            });

            egui::CentralPanel::default().show(ctx, |ui| {
                if let (Some(frame), Some(gpu_state)) = (&self.latest_frame, &self.gpu_state) {
                    let avail = ui.available_size();
                    let (rect, _response) =
                        ui.allocate_exact_size(avail, egui::Sense::click_and_drag());
                    let callback = egui_wgpu::Callback::new_paint_callback(
                        rect,
                        YuvPaintCallback {
                            gpu_state: Arc::clone(gpu_state),
                            pending_frame: Some(frame.clone()),
                        },
                    );
                    ui.painter().add(callback);
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.label("正在等待远端画面...");
                    });
                }
            });

            ctx.request_repaint();
            return;
        }

        // 网易 UU远程 风格浅色极简主题配色
        let page_bg = egui::Color32::from_rgb(245, 247, 250);
        let white = egui::Color32::WHITE;
        let border_gray = egui::Color32::from_rgb(229, 231, 235);
        let primary_blue = egui::Color32::from_rgb(37, 99, 235);
        let nav_active_bg = egui::Color32::from_rgb(239, 246, 255);
        let text_primary = egui::Color32::from_rgb(17, 24, 39);
        let text_secondary = egui::Color32::from_rgb(107, 114, 128);

        // 左侧纯白导航栏
        egui::SidePanel::left("nav_sidebar")
            .resizable(false)
            .default_width(210.0)
            .frame(
                egui::Frame::none()
                    .fill(white)
                    .inner_margin(egui::Margin::symmetric(14.0, 20.0))
                    .stroke(egui::Stroke::new(1.0_f32, border_gray)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 6.0, primary_blue);
                    ui.label(
                        egui::RichText::new("NexDesk")
                            .size(18.0)
                            .strong()
                            .color(text_primary),
                    );
                });
                ui.add_space(26.0);

                let nav_item = |ui: &mut egui::Ui, active: bool, label: &str| -> bool {
                    let fill = if active {
                        nav_active_bg
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let color = if active { primary_blue } else { text_primary };
                    ui.add_sized(
                        [ui.available_width(), 38.0],
                        egui::Button::new(egui::RichText::new(label).size(14.5).color(color))
                            .fill(fill)
                            .stroke(egui::Stroke::NONE)
                            .rounding(8.0),
                    )
                    .clicked()
                };

                if nav_item(ui, self.active_tab == NavTab::RemoteAssist, "  远程协助") {
                    self.active_tab = NavTab::RemoteAssist;
                }
                ui.add_space(4.0);
                if nav_item(ui, self.active_tab == NavTab::MyDevices, "  我的设备") {
                    self.active_tab = NavTab::MyDevices;
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if nav_item(ui, self.active_tab == NavTab::Settings, "  设置") {
                        self.active_tab = NavTab::Settings;
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(&self.host_status)
                            .size(11.0)
                            .color(text_secondary),
                    );
                });
            });

        // 右侧主内容区
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(page_bg)
                    .inner_margin(egui::Margin::symmetric(32.0, 26.0)),
            )
            .show(ctx, |ui| match self.active_tab {
                NavTab::RemoteAssist => {
                    ui.label(
                        egui::RichText::new("远程协助")
                            .size(22.0)
                            .strong()
                            .color(text_primary),
                    );
                    ui.add_space(18.0);

                    // 卡片 1：本设备（9位数字设备ID + 临时密码）
                    egui::Frame::none()
                        .fill(white)
                        .rounding(10.0)
                        .inner_margin(22.0)
                        .stroke(egui::Stroke::new(1.0_f32, border_gray))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("本设备")
                                        .size(16.0)
                                        .strong()
                                        .color(text_primary),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let mut enabled = self.host_enabled;
                                        if ui
                                            .checkbox(&mut enabled, "允许他人远程协助")
                                            .changed()
                                        {
                                            self.toggle_host_service(enabled);
                                        }
                                    },
                                );
                            });

                            ui.add_space(12.0);
                            ui.separator();
                            ui.add_space(14.0);

                            ui.columns(2, |cols| {
                                // 左栏：本设备 ID（9位数字）
                                cols[0].label(
                                    egui::RichText::new("本设备ID")
                                        .size(12.5)
                                        .color(text_secondary),
                                );
                                cols[0].add_space(6.0);
                                cols[0].label(
                                    egui::RichText::new(format_device_id(&self.local_device_id))
                                        .size(28.0)
                                        .strong()
                                        .color(text_primary),
                                );

                                // 右栏：临时密码
                                cols[1].label(
                                    egui::RichText::new("临时密码")
                                        .size(12.5)
                                        .color(text_secondary),
                                );
                                cols[1].add_space(6.0);
                                cols[1].horizontal(|ui| {
                                    let pwd_text = if self.show_password {
                                        self.temp_password.clone()
                                    } else {
                                        "••••••".to_string()
                                    };
                                    ui.label(
                                        egui::RichText::new(pwd_text)
                                            .size(26.0)
                                            .strong()
                                            .color(text_primary),
                                    );
                                    ui.add_space(8.0);
                                    if ui
                                        .button(if self.show_password { "隐藏" } else { "显示" })
                                        .clicked()
                                    {
                                        self.show_password = !self.show_password;
                                    }
                                    if ui.button("刷新").clicked() {
                                        self.temp_password = generate_temp_password();
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let copied = self
                                                .copied_hint_until
                                                .map(|t| t.elapsed() < Duration::from_secs(2))
                                                .unwrap_or(false);
                                            let btn_label =
                                                if copied { "已复制" } else { "复制并分享" };
                                            if ui.button(btn_label).clicked() {
                                                let share = format!(
                                                    "NexDesk 远程协助\n设备ID: {}\n临时密码: {}",
                                                    self.local_device_id, self.temp_password
                                                );
                                                ctx.copy_text(share);
                                                self.copied_hint_until =
                                                    Some(std::time::Instant::now());
                                            }
                                        },
                                    );
                                });
                            });
                        });

                    ui.add_space(16.0);

                    // 卡片 2：远控伙伴设备（输入9位数字ID + 临时密码）
                    egui::Frame::none()
                        .fill(white)
                        .rounding(10.0)
                        .inner_margin(22.0)
                        .stroke(egui::Stroke::new(1.0_f32, border_gray))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                egui::RichText::new("远控伙伴设备")
                                    .size(16.0)
                                    .strong()
                                    .color(text_primary),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(
                                    "通过其他设备的【9位设备ID】及【临时密码】启动远程控制",
                                )
                                .size(12.5)
                                .color(text_secondary),
                            );
                            ui.add_space(16.0);

                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        egui::RichText::new("伙伴的设备ID")
                                            .size(12.5)
                                            .color(text_secondary),
                                    );
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.target_id)
                                            .hint_text("请输入9位数字设备ID")
                                            .desired_width(220.0),
                                    );
                                });
                                ui.add_space(12.0);
                                ui.vertical(|ui| {
                                    ui.label(
                                        egui::RichText::new("临时密码")
                                            .size(12.5)
                                            .color(text_secondary),
                                    );
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.target_password)
                                            .password(true)
                                            .hint_text("请输入临时密码")
                                            .desired_width(160.0),
                                    );
                                });
                                ui.add_space(12.0);
                                ui.vertical(|ui| {
                                    ui.add_space(20.0);
                                    let can_connect = !self.target_id.trim().is_empty()
                                        && !self.target_password.trim().is_empty();
                                    let btn_fill = if can_connect {
                                        primary_blue
                                    } else {
                                        egui::Color32::from_rgb(191, 195, 201)
                                    };
                                    if ui
                                        .add_sized(
                                            [110.0, 32.0],
                                            egui::Button::new(
                                                egui::RichText::new("连接")
                                                    .color(white)
                                                    .strong(),
                                            )
                                            .fill(btn_fill)
                                            .stroke(egui::Stroke::NONE)
                                            .rounding(6.0),
                                        )
                                        .clicked()
                                    {
                                        self.start_connect_by_id();
                                    }
                                });
                            });

                            if !self.status_text.is_empty() {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(&self.status_text)
                                        .size(12.0)
                                        .color(egui::Color32::from_rgb(220, 38, 38)),
                                );
                            }

                            if !self.recent_ids.is_empty() {
                                ui.add_space(16.0);
                                ui.separator();
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("最近连接")
                                            .size(12.5)
                                            .color(text_secondary),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("清除记录").clicked() {
                                                self.recent_ids.clear();
                                            }
                                        },
                                    );
                                });
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    for id in self.recent_ids.clone() {
                                        if ui.button(format_device_id(&id)).clicked() {
                                            self.target_id = id;
                                        }
                                    }
                                });
                            }
                        });
                }
                NavTab::MyDevices => {
                    ui.label(
                        egui::RichText::new("我的设备")
                            .size(22.0)
                            .strong()
                            .color(text_primary),
                    );
                    ui.add_space(16.0);

                    egui::Frame::none()
                        .fill(white)
                        .rounding(10.0)
                        .inner_margin(16.0)
                        .stroke(egui::Stroke::new(1.0_f32, border_gray))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("名称:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_device_name)
                                        .desired_width(110.0),
                                );
                                ui.label("9位设备ID:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_device_id)
                                        .desired_width(120.0),
                                );
                                ui.label("直连地址:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_device_addr)
                                        .desired_width(140.0),
                                );
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("添加设备").color(white),
                                        )
                                        .fill(primary_blue)
                                        .stroke(egui::Stroke::NONE)
                                        .rounding(6.0),
                                    )
                                    .clicked()
                                    && !self.new_device_name.trim().is_empty()
                                {
                                    self.saved_devices.push(SavedDevice {
                                        name: self.new_device_name.trim().to_string(),
                                        device_id: self.new_device_id.trim().to_string(),
                                        direct_addr: self.new_device_addr.trim().to_string(),
                                    });
                                    self.new_device_name.clear();
                                    self.new_device_id.clear();
                                    self.new_device_addr.clear();
                                }
                            });
                        });

                    ui.add_space(12.0);
                    let mut connect_id: Option<String> = None;
                    let mut connect_addr: Option<String> = None;
                    let mut remove_idx: Option<usize> = None;

                    for (idx, dev) in self.saved_devices.iter().enumerate() {
                        egui::Frame::none()
                            .fill(white)
                            .rounding(10.0)
                            .inner_margin(16.0)
                            .stroke(egui::Stroke::new(1.0_f32, border_gray))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(&dev.name)
                                            .size(14.5)
                                            .strong()
                                            .color(text_primary),
                                    );
                                    if !dev.device_id.is_empty() {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "ID: {}",
                                                format_device_id(&dev.device_id)
                                            ))
                                            .color(text_secondary),
                                        );
                                    }
                                    if !dev.direct_addr.is_empty() {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "直连: {}",
                                                dev.direct_addr
                                            ))
                                            .color(text_secondary),
                                        );
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.button("删除").clicked() {
                                                remove_idx = Some(idx);
                                            }
                                            if !dev.direct_addr.is_empty()
                                                && ui.button("直连").clicked()
                                            {
                                                connect_addr = Some(dev.direct_addr.clone());
                                            }
                                            if !dev.device_id.is_empty()
                                                && ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("连接")
                                                                .color(white),
                                                        )
                                                        .fill(primary_blue)
                                                        .stroke(egui::Stroke::NONE)
                                                        .rounding(6.0),
                                                    )
                                                    .clicked()
                                            {
                                                connect_id = Some(dev.device_id.clone());
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(8.0);
                    }

                    if let Some(idx) = remove_idx {
                        self.saved_devices.remove(idx);
                    }
                    if let Some(id) = connect_id {
                        self.target_id = id;
                        self.active_tab = NavTab::RemoteAssist;
                    } else if let Some(addr) = connect_addr {
                        self.target_addr = addr;
                        self.start_connect();
                    }
                }
                NavTab::Settings => {
                    ui.label(
                        egui::RichText::new("设置")
                            .size(22.0)
                            .strong()
                            .color(text_primary),
                    );
                    ui.add_space(16.0);

                    egui::Frame::none()
                        .fill(white)
                        .rounding(10.0)
                        .inner_margin(22.0)
                        .stroke(egui::Stroke::new(1.0_f32, border_gray))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                egui::RichText::new("公网信令服务器地址")
                                    .size(13.0)
                                    .strong()
                                    .color(text_primary),
                            );
                            ui.add_space(6.0);
                            ui.text_edit_singleline(&mut self.server_addr);
                            ui.add_space(14.0);

                            ui.label(
                                egui::RichText::new("局域网 / IP 直连地址")
                                    .size(13.0)
                                    .strong()
                                    .color(text_primary),
                            );
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.text_edit_singleline(&mut self.target_addr);
                                if ui.button("立即直连").clicked() {
                                    self.start_connect();
                                }
                            });
                        });
                }
            });
    }
}

/// 配置浅色极简主题样式（参考 UU远程）。
fn setup_light_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::light();
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.visuals.widgets.inactive.rounding = egui::Rounding::same(6.0);
    style.visuals.widgets.hovered.rounding = egui::Rounding::same(6.0);
    style.visuals.widgets.active.rounding = egui::Rounding::same(6.0);
    ctx.set_style(style);
}

/// 为 `egui` 加载系统中文字体，解决中文显示为方块（乱码）的问题。
fn setup_chinese_fonts(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyh.ttf",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
    ];

    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("chinese".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "chinese".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("chinese".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// 异步运行控制端 QUIC 会话：接收 H.264 视频帧并解码推送至渲染线程。
async fn run_quic_client(addr: SocketAddr, frame_tx: mpsc::Sender<DecodedFrame>) -> nex_core::Result<()> {
    let session = QuicEndpoint::connect_client(addr).await?;
    info!(%addr, "已连接到被控端");

    let mut decoder = OpenH264Decoder::new()?;
    while let Ok(mut recv) = session.connection().accept_uni().await {
        match QuicSession::recv_video_frame(&mut recv).await {
            Ok((header, payload)) => match decoder.decode(&payload, header.timestamp_us) {
                Ok(Some(decoded)) => {
                    if frame_tx.send(decoded).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(e) => warn!(error = %e, "视频帧解码失败"),
            },
            Err(e) => {
                warn!(error = %e, "接收视频帧结束");
                break;
            }
        }
    }
    Ok(())
}

/// 通过公网信令服务器发起连接（优先尝试 P2P 直连，超时或收到中继指令后走 21117 中继）。
async fn run_signaling_client(
    server_addr: SocketAddr,
    target_id: String,
    frame_tx: mpsc::Sender<DecodedFrame>,
) -> nex_core::Result<()> {
    let client_id = format!("client-{}", std::process::id());
    let mut sig = SignalingClient::connect(server_addr, client_id.clone(), vec![]).await?;
    sig.request_punch(client_id, target_id).await?;

    loop {
        match tokio::time::timeout(Duration::from_secs(5), sig.recv()).await {
            Ok(Ok(SignalingMessage::PunchCandidates { .. })) => {}
            Ok(Ok(SignalingMessage::RelayFallback {
                session_id,
                mut relay_addr,
            })) => {
                if relay_addr.ip().is_unspecified() {
                    relay_addr.set_ip(server_addr.ip());
                }
                let stream = connect_relay(relay_addr, session_id).await?;
                let (mut reader, _writer) = stream.into_split();
                let mut decoder = OpenH264Decoder::new()?;
                loop {
                    match recv_relay_packet(&mut reader).await {
                        Ok(RelayPacket::Video(header, data)) => {
                            if let Ok(Some(decoded)) = decoder.decode(&data, header.timestamp_us) {
                                if frame_tx.send(decoded).is_err() {
                                    break;
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                return Ok(());
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                warn!("等待信令响应超时");
                return Ok(());
            }
        }
    }
}
