use nex_core::Result;

pub mod h264;

/// 编码后的视频数据包。
#[derive(Debug, Clone)]
pub struct EncodedPacket {
    /// 编码时间戳（微秒）。
    pub timestamp_us: u64,
    /// 是否为 IDR 关键帧。
    pub is_keyframe: bool,
    /// H.264 Annex-B 码流数据。
    pub data: Vec<u8>,
}

/// 解码后的 YUV420P 视频帧（供 `wgpu` Shader 直接渲染）。
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_us: u64,
    /// Y 亮度平面（长度 = width * height）。
    pub y: Vec<u8>,
    /// U 色度平面（长度 = (width/2) * (height/2)）。
    pub u: Vec<u8>,
    /// V 色度平面（长度 = (width/2) * (height/2)）。
    pub v: Vec<u8>,
}

/// 视频编码器抽象接口。
pub trait VideoEncoder: Send {
    /// 将 BGRA8 原始帧编码为压缩数据包。
    fn encode_bgra(
        &mut self,
        bgra: &[u8],
        width: u32,
        height: u32,
        timestamp_us: u64,
    ) -> Result<EncodedPacket>;

    /// 强制下一帧输出 IDR 关键帧。
    fn request_keyframe(&mut self);

    /// 动态调整目标码率（kbps），用于 QoS 自适应。
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<()>;
}

/// 视频解码器抽象接口。
pub trait VideoDecoder: Send {
    /// 解码 H.264 码流，返回 YUV420P 帧（若当前包未产出完整帧则返回 `Ok(None)`）。
    fn decode(&mut self, data: &[u8], timestamp_us: u64) -> Result<Option<DecodedFrame>>;
}
