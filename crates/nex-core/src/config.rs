use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodecKind {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoConfig {
    pub codec: VideoCodecKind,
    pub target_fps: u32,
    pub bitrate_kbps: u32,
    pub prefer_hardware: bool,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            codec: VideoCodecKind::H264,
            target_fps: 60,
            bitrate_kbps: 15_000,
            prefer_hardware: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub listen_addr: SocketAddr,
    pub device_id: String,
    pub video: VideoConfig,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:21118".parse().unwrap(),
            device_id: "nex-host-local".to_string(),
            video: VideoConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub target_addr: SocketAddr,
    pub relative_mouse: bool,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            target_addr: "127.0.0.1:21118".parse().unwrap(),
            relative_mouse: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub signaling_addr: SocketAddr,
    pub relay_addr: SocketAddr,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            signaling_addr: "0.0.0.0:21115".parse().unwrap(),
            relay_addr: "0.0.0.0:21117".parse().unwrap(),
        }
    }
}
