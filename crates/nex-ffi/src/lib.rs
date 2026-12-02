//! NexDesk 跨平台 FFI 接口层
//!
//! 供 Flutter（Windows / Android / macOS / iOS）通过 `flutter_rust_bridge` 调用，
//! 封装设备标识生成、信令连接、远控会话管理等核心能力。

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use tokio::runtime::Runtime;

/// 全局异步运行时（供 FFI 同步/异步桥接使用）
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("无法初始化 Tokio 异步运行时")
    })
}

/// 本机设备信息（展示在客户端首页）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// 9 位数字设备 ID（例如 "295308395"）
    pub device_id: String,
    /// 临时访问密码（6~8 位）
    pub temp_password: String,
    /// 是否允许他人远程协助本设备
    pub allow_remote: bool,
}

/// 远控连接请求参数
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectRequest {
    /// 信令服务器地址（例如 "127.0.0.1:21115"）
    pub server_addr: String,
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

/// 初始化 NexDesk 核心引擎（应用启动时调用一次）
pub fn init_core() -> Result<(), String> {
    let _ = runtime();
    tracing::info!("NexDesk FFI 核心引擎已初始化");
    Ok(())
}

/// 生成或获取本机 9 位数字设备 ID 与临时密码
pub fn get_local_device_info() -> DeviceInfo {
    // 后续可持久化到本地配置文件，此处先生成稳定的 9 位数字示例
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

/// 发起远程控制连接（异步）
pub async fn connect_remote(req: ConnectRequest) -> Result<ConnectionState, String> {
    if req.target_device_id.trim().len() != 9 {
        return Err("设备 ID 必须为 9 位数字".to_string());
    }
    if req.password.trim().is_empty() {
        return Err("请输入临时密码".to_string());
    }

    tracing::info!(
        "准备连接信令服务器 {}，目标设备: {}",
        req.server_addr,
        req.target_device_id
    );

    // TODO: 接入 nex-net 信令握手与媒体流通道
    Ok(ConnectionState::Connecting)
}

/// 生成简单临时密码（后续替换为加密随机数）
fn generate_temp_password() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(123456);
    format!("{:06}", nanos % 1_000_000)
}
