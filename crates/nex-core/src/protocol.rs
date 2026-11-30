use crate::config::VideoCodecKind;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// 通过 QUIC 可靠流（Stream）传输的控制面消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlMessage {
    Ping { timestamp_us: u64 },
    Pong { timestamp_us: u64 },
    AuthRequest { device_id: String, token: String },
    AuthResponse { accepted: bool, reason: Option<String> },
    Mouse(MouseEvent),
    Key(KeyEvent),
    ResolutionChange { width: u32, height: u32 },
    RequestKeyFrame,
    QoSReport { rtt_ms: u32, loss_rate_ppm: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MouseEvent {
    /// 归一化绝对坐标，范围 `[0.0, 1.0]`。
    MoveAbsolute { x: f32, y: f32 },
    /// 相对位移增量（像素），用于 FPS 游戏或锁定指针模式。
    MoveRelative { dx: i32, dy: i32 },
    ButtonDown { button: MouseButton },
    ButtonUp { button: MouseButton },
    Wheel { delta_x: i32, delta_y: i32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyEvent {
    /// Windows 虚拟键/扫描码。
    pub scan_code: u16,
    pub extended: bool,
    pub pressed: bool,
}

/// 媒体通道中附加在编码视频帧负载前的帧头。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoFrameHeader {
    pub frame_id: u64,
    pub timestamp_us: u64,
    pub width: u32,
    pub height: u32,
    pub is_keyframe: bool,
    pub codec: VideoCodecKind,
    pub payload_len: u32,
}

/// 媒体通道中附加在 Opus 音频负载前的帧头。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioFrameHeader {
    pub timestamp_us: u64,
    pub sample_rate: u32,
    pub channels: u8,
    pub payload_len: u16,
}

/// 与 `nex-server` 交互的 NAT 穿透信令消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SignalingMessage {
    Register {
        device_id: String,
        local_addrs: Vec<SocketAddr>,
    },
    RegisterAck {
        public_addr: SocketAddr,
    },
    PunchRequest {
        from_id: String,
        target_id: String,
    },
    PunchCandidates {
        peer_id: String,
        candidates: Vec<SocketAddr>,
    },
    RelayFallback {
        session_id: u64,
        relay_addr: SocketAddr,
    },
}
