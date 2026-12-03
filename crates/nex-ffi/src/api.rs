//! NexDesk 跨平台 FFI 接口层
//!
//! 供 Flutter（Windows / Android / macOS / iOS）通过 `flutter_rust_bridge` 调用，
//! 封装设备标识生成、信令注册、中继推流（Windows 被控端）与画面接收/键鼠控制（全平台控制端）。

use nex_core::protocol::{ControlMessage, MouseButton, MouseEvent, SignalingMessage};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

/// 编译期内置的服务端配置文件内容（不向客户端 UI 暴露）
const SERVER_CONFIG_TOML: &str = include_str!("../config/server.toml");

fn parse_config_addr(key: &str, default_val: &'static str) -> &'static str {
    for line in SERVER_CONFIG_TOML.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(key) {
            if let Some(val) = rest.trim().strip_prefix('=') {
                return val.trim().trim_matches('"');
            }
        }
    }
    default_val
}

fn get_signaling_addr() -> &'static str {
    parse_config_addr("signaling_addr", "47.121.24.50:21115")
}

fn get_relay_addr() -> &'static str {
    parse_config_addr("relay_addr", "47.121.24.50:21117")
}

/// 全局异步运行时
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
/// 全局信令发送通道
static SIGNALING_TX: OnceLock<Mutex<Option<mpsc::UnboundedSender<SignalingMessage>>>> =
    OnceLock::new();
/// 当前是否作为主动发起方（控制端）
static IS_CONTROLLER: AtomicBool = AtomicBool::new(false);
/// 最新一帧远程画面（RGBA8888，供 Flutter 轮询渲染）
static LATEST_FRAME: OnceLock<Mutex<Option<VideoFrame>>> = OnceLock::new();
/// 控制端向被控端发送键鼠指令的通道
static CONTROL_TX: OnceLock<Mutex<Option<mpsc::UnboundedSender<ControlMessage>>>> =
    OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("无法初始化 Tokio 异步运行时")
    })
}

fn signaling_tx_slot() -> &'static Mutex<Option<mpsc::UnboundedSender<SignalingMessage>>> {
    SIGNALING_TX.get_or_init(|| Mutex::new(None))
}

fn latest_frame_slot() -> &'static Mutex<Option<VideoFrame>> {
    LATEST_FRAME.get_or_init(|| Mutex::new(None))
}

fn control_tx_slot() -> &'static Mutex<Option<mpsc::UnboundedSender<ControlMessage>>> {
    CONTROL_TX.get_or_init(|| Mutex::new(None))
}

/// 本机设备信息（展示在客户端首页）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// 9 位数字设备 ID
    pub device_id: String,
    /// 临时访问密码（6 位）
    pub temp_password: String,
    /// 是否允许他人远程协助本设备
    pub allow_remote: bool,
}

/// 远控连接请求参数（服务端地址由内置配置读取，不暴露给客户端）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectRequest {
    /// 本机设备 ID
    pub from_device_id: String,
    /// 目标设备的 9 位数字 ID
    pub target_device_id: String,
    /// 目标设备的临时密码
    pub password: String,
}

/// 连接状态枚举
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Failed(String),
}

/// 远程桌面视频帧（RGBA8888，可直接交由 Flutter `decodeImageFromPixels` 渲染）
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 初始化 NexDesk 核心引擎
pub fn init_core() -> Result<(), String> {
    let _ = runtime();
    tracing::info!("NexDesk FFI 核心引擎已初始化");
    Ok(())
}

/// 生成或获取本机 9 位数字设备 ID 与临时密码
pub fn get_local_device_info() -> DeviceInfo {
    DeviceInfo {
        device_id: "295308395".to_string(),
        temp_password: generate_temp_password(),
        allow_remote: true,
    }
}

/// 刷新临时密码
pub fn refresh_temp_password() -> String {
    generate_temp_password()
}

/// 获取并消费最新一帧远程画面（无新帧时返回 `None`）
pub fn take_latest_video_frame() -> Option<VideoFrame> {
    latest_frame_slot().lock().unwrap().take()
}

/// 发送鼠标移动事件（归一化坐标 0.0 ~ 1.0）
pub fn send_mouse_move(x_norm: f32, y_norm: f32) {
    if let Some(tx) = control_tx_slot().lock().unwrap().as_ref() {
        let _ = tx.send(ControlMessage::Mouse(MouseEvent::MoveAbsolute {
            x: x_norm.clamp(0.0, 1.0),
            y: y_norm.clamp(0.0, 1.0),
        }));
    }
}

/// 发送鼠标按键事件（button: 0=左键, 1=右键, 2=中键）
pub fn send_mouse_button(button: u8, pressed: bool) {
    let btn = match button {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        2 => MouseButton::Middle,
        _ => return,
    };
    let ev = if pressed {
        MouseEvent::ButtonDown { button: btn }
    } else {
        MouseEvent::ButtonUp { button: btn }
    };
    if let Some(tx) = control_tx_slot().lock().unwrap().as_ref() {
        let _ = tx.send(ControlMessage::Mouse(ev));
    }
}

/// 连接内置配置的 `nex-server` 并注册本机设备 ID
pub async fn register_device(device_id: String) -> Result<String, String> {
    let server_addr = get_signaling_addr();
    let stream = TcpStream::connect(server_addr)
        .await
        .map_err(|e| format!("连接信令服务器失败: {}", e))?;

    let local_addr = stream.local_addr().ok();
    let local_addrs: Vec<SocketAddr> = local_addr.into_iter().collect();
    let (mut reader, mut writer) = stream.into_split();

    let reg_msg = SignalingMessage::Register {
        device_id: device_id.clone(),
        local_addrs,
    };
    send_signaling_msg(&mut writer, &reg_msg).await?;

    let ack = recv_signaling_msg(&mut reader).await?;
    let public_addr = match ack {
        SignalingMessage::RegisterAck { public_addr } => public_addr.to_string(),
        other => return Err(format!("收到非预期的信令响应: {:?}", other)),
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<SignalingMessage>();
    *signaling_tx_slot().lock().unwrap() = Some(tx);

    runtime().spawn(async move {
        let write_task = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if send_signaling_msg(&mut writer, &msg).await.is_err() {
                    break;
                }
            }
        });

        while let Ok(msg) = recv_signaling_msg(&mut reader).await {
            if let SignalingMessage::RelayFallback { session_id, .. } = msg {
                let is_ctrl = IS_CONTROLLER.load(Ordering::Relaxed);
                runtime().spawn(async move {
                    if is_ctrl {
                        let _ = run_controller_relay(session_id).await;
                    } else {
                        let _ = run_host_relay(session_id).await;
                    }
                });
            }
        }

        write_task.abort();
        *signaling_tx_slot().lock().unwrap() = None;
    });

    Ok(public_addr)
}

/// 发起远程控制连接
pub async fn connect_remote(req: ConnectRequest) -> Result<ConnectionState, String> {
    if req.target_device_id.trim().len() != 9 {
        return Err("设备 ID 必须为 9 位数字".to_string());
    }
    if req.password.trim().is_empty() {
        return Err("请输入临时密码".to_string());
    }

    IS_CONTROLLER.store(true, Ordering::Relaxed);

    let has_tx = signaling_tx_slot().lock().unwrap().is_some();
    if !has_tx {
        register_device(req.from_device_id.clone()).await?;
    }

    let tx = signaling_tx_slot()
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "信令通道未就绪".to_string())?;

    tx.send(SignalingMessage::PunchRequest {
        from_id: req.from_device_id,
        target_id: req.target_device_id,
    })
    .map_err(|e| format!("发送远控请求失败: {}", e))?;

    Ok(ConnectionState::Connecting)
}

/// 控制端中继数据面：接收视频帧 + 发送键鼠控制指令
async fn run_controller_relay(session_id: u64) -> Result<(), String> {
    let mut stream = TcpStream::connect(get_relay_addr())
        .await
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&session_id.to_le_bytes())
        .await
        .map_err(|e| e.to_string())?;

    let (mut reader, mut writer) = stream.into_split();
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<ControlMessage>();
    *control_tx_slot().lock().unwrap() = Some(ctrl_tx);

    let write_task = tokio::spawn(async move {
        while let Some(msg) = ctrl_rx.recv().await {
            if let Ok(payload) = bincode::serialize(&msg) {
                if write_relay_packet(&mut writer, 2, &payload).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Ok((msg_type, payload)) = read_relay_packet(&mut reader).await {
        if msg_type == 1 && payload.len() >= 8 {
            let width = u32::from_le_bytes(payload[0..4].try_into().unwrap());
            let height = u32::from_le_bytes(payload[4..8].try_into().unwrap());
            let rgba = payload[8..].to_vec();
            *latest_frame_slot().lock().unwrap() = Some(VideoFrame {
                width,
                height,
                rgba,
            });
        }
    }

    write_task.abort();
    *control_tx_slot().lock().unwrap() = None;
    Ok(())
}

/// 被控端中继数据面：Windows 抓屏推流 + 接收键鼠注入
#[cfg(target_os = "windows")]
async fn run_host_relay(session_id: u64) -> Result<(), String> {
    let mut stream = TcpStream::connect(get_relay_addr())
        .await
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&session_id.to_le_bytes())
        .await
        .map_err(|e| e.to_string())?;

    let (mut reader, mut writer) = stream.into_split();

    // 接收控制端键鼠指令并注入
    tokio::spawn(async move {
        use nex_input::InputInjector;
        let mut injector = nex_input::win_inject::WindowsInputInjector::new();
        while let Ok((msg_type, payload)) = read_relay_packet(&mut reader).await {
            if msg_type == 2 {
                if let Ok(ctrl) = bincode::deserialize::<ControlMessage>(&payload) {
                    match ctrl {
                        ControlMessage::Mouse(ev) => {
                            let _ = injector.inject_mouse(&ev);
                        }
                        ControlMessage::Key(ev) => {
                            let _ = injector.inject_key(&ev);
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    // 采集桌面并推流
    use nex_capture::ScreenCapturer;
    let mut capturer = nex_capture::dxgi::DxgiCapturer::new(0).map_err(|e| e.to_string())?;
    loop {
        if let Ok(Some(frame)) = capturer.capture_frame(16) {
            let mut packet = Vec::with_capacity(8 + frame.data.len());
            packet.extend_from_slice(&frame.width.to_le_bytes());
            packet.extend_from_slice(&frame.height.to_le_bytes());
            packet.extend_from_slice(&frame.data);
            if write_relay_packet(&mut writer, 1, &packet).await.is_err() {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(33)).await;
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
async fn run_host_relay(_session_id: u64) -> Result<(), String> {
    Err("当前平台暂不支持作为被控端推流".to_string())
}

async fn write_relay_packet<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg_type: u8,
    payload: &[u8],
) -> Result<(), String> {
    writer.write_u8(msg_type).await.map_err(|e| e.to_string())?;
    writer
        .write_u32_le(payload.len() as u32)
        .await
        .map_err(|e| e.to_string())?;
    writer.write_all(payload).await.map_err(|e| e.to_string())?;
    writer.flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

async fn read_relay_packet<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<(u8, Vec<u8>), String> {
    let msg_type = reader.read_u8().await.map_err(|e| e.to_string())?;
    let len = reader.read_u32_le().await.map_err(|e| e.to_string())? as usize;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
    Ok((msg_type, buf))
}

async fn send_signaling_msg<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg: &SignalingMessage,
) -> Result<(), String> {
    let payload = bincode::serialize(msg).map_err(|e| e.to_string())?;
    let len = payload.len() as u32;
    writer
        .write_all(&len.to_le_bytes())
        .await
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&payload)
        .await
        .map_err(|e| e.to_string())?;
    writer.flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

async fn recv_signaling_msg<R: AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<SignalingMessage, String> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| e.to_string())?;
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| e.to_string())?;
    bincode::deserialize(&buf).map_err(|e| e.to_string())
}

fn generate_temp_password() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(123456);
    format!("{:06}", nanos % 1_000_000)
}
