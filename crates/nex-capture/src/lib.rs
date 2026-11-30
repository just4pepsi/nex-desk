use nex_core::Result;

#[cfg(target_os = "windows")]
pub mod dxgi;

/// BGRA8 格式的原始采集视频帧。
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub timestamp_us: u64,
    /// BGRA8 像素缓冲区（每像素 4 字节）。
    pub data: Vec<u8>,
}

/// 跨平台屏幕采集抽象接口。
pub trait ScreenCapturer: Send {
    /// 采集下一帧画面；若桌面无变化或超时则返回 `Ok(None)`。
    fn capture_frame(&mut self, timeout_ms: u32) -> Result<Option<CapturedFrame>>;

    /// 返回当前显示器分辨率 `(width, height)`。
    fn dimensions(&self) -> (u32, u32);
}
