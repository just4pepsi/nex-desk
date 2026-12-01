use crate::{DecodedFrame, EncodedPacket, VideoDecoder, VideoEncoder};
use nex_core::{NexError, Result};
use openh264::decoder::Decoder;
use openh264::encoder::{Encoder, EncoderConfig, FrameType};
use openh264::formats::{YUVBuffer, YUVSource};
use tracing::debug;

/// 基于 OpenH264 的软件 H.264 编码器（零外部 DLL 依赖，后续可扩展 NVENC/QSV 硬编）。
pub struct OpenH264Encoder {
    encoder: Encoder,
    width: u32,
    height: u32,
    force_keyframe: bool,
    yuv_buf: Vec<u8>,
}

impl OpenH264Encoder {
    /// 创建指定分辨率、帧率与码率的 H.264 编码器。
    pub fn new(width: u32, height: u32, target_fps: u32, bitrate_kbps: u32) -> Result<Self> {
        let config = EncoderConfig::new()
            .max_frame_rate(target_fps as f32)
            .set_bitrate_bps(bitrate_kbps * 1_000)
            .enable_skip_frame(false);

        let encoder = Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
            .map_err(|e| NexError::Codec(format!("创建 OpenH264 编码器失败: {e}")))?;

        let yuv_len = (width * height * 3 / 2) as usize;
        debug!("OpenH264 编码器初始化完成: {}x{} @ {}fps, {}kbps", width, height, target_fps, bitrate_kbps);

        Ok(Self {
            encoder,
            width,
            height,
            force_keyframe: true,
            yuv_buf: vec![0u8; yuv_len],
        })
    }
}

impl VideoEncoder for OpenH264Encoder {
    fn encode_bgra(
        &mut self,
        bgra: &[u8],
        width: u32,
        height: u32,
        timestamp_us: u64,
    ) -> Result<EncodedPacket> {
        if width != self.width || height != self.height {
            return Err(NexError::Codec(format!(
                "编码器分辨率不匹配: 期望 {}x{}, 实际 {}x{}",
                self.width, self.height, width, height
            )));
        }

        // 将 BGRA8 转换为紧凑 YUV420P（BT.601），供 OpenH264 编码。
        bgra_to_yuv420p(bgra, width as usize, height as usize, &mut self.yuv_buf);
        let yuv = YUVBuffer::from_vec(self.yuv_buf.clone(), width as usize, height as usize);

        if self.force_keyframe {
            self.encoder.force_intra_frame();
            self.force_keyframe = false;
        }

        let bitstream = self
            .encoder
            .encode(&yuv)
            .map_err(|e| NexError::Codec(format!("OpenH264 编码失败: {e}")))?;

        let is_keyframe = matches!(
            bitstream.frame_type(),
            FrameType::IDR | FrameType::I
        );

        Ok(EncodedPacket {
            timestamp_us,
            is_keyframe,
            data: bitstream.to_vec(),
        })
    }

    fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    fn set_bitrate(&mut self, _bitrate_kbps: u32) -> Result<()> {
        // OpenH264 动态调码率可在后续版本通过重建或底层参数接口实现。
        Ok(())
    }
}

/// 基于 OpenH264 的 H.264 解码器。
pub struct OpenH264Decoder {
    decoder: Decoder,
}

impl OpenH264Decoder {
    /// 创建 H.264 解码器实例。
    pub fn new() -> Result<Self> {
        let decoder = Decoder::new()
            .map_err(|e| NexError::Codec(format!("创建 OpenH264 解码器失败: {e}")))?;
        Ok(Self { decoder })
    }
}

impl VideoDecoder for OpenH264Decoder {
    fn decode(&mut self, data: &[u8], timestamp_us: u64) -> Result<Option<DecodedFrame>> {
        let maybe_yuv = self
            .decoder
            .decode(data)
            .map_err(|e| NexError::Codec(format!("OpenH264 解码失败: {e}")))?;

        let Some(yuv) = maybe_yuv else {
            return Ok(None);
        };

        let (w, h) = yuv.dimensions();
        let (y_stride, u_stride, v_stride) = yuv.strides();

        let y = copy_plane(yuv.y(), w, h, y_stride);
        let u = copy_plane(yuv.u(), w / 2, h / 2, u_stride);
        let v = copy_plane(yuv.v(), w / 2, h / 2, v_stride);

        Ok(Some(DecodedFrame {
            width: w as u32,
            height: h as u32,
            timestamp_us,
            y,
            u,
            v,
        }))
    }
}

/// 按行去除 stride 填充，拷贝为紧凑平面数据。
fn copy_plane(src: &[u8], width: usize, height: usize, stride: usize) -> Vec<u8> {
    if stride == width {
        return src[..width * height].to_vec();
    }
    let mut dst = Vec::with_capacity(width * height);
    for row in 0..height {
        let start = row * stride;
        dst.extend_from_slice(&src[start..start + width]);
    }
    dst
}

/// 将 BGRA8 像素缓冲转换为紧凑 YUV420P（I420）格式。
pub fn bgra_to_yuv420p(bgra: &[u8], width: usize, height: usize, yuv_out: &mut [u8]) {
    let y_size = width * height;
    let uv_size = (width / 2) * (height / 2);
    let (y_plane, uv_planes) = yuv_out.split_at_mut(y_size);
    let (u_plane, v_plane) = uv_planes.split_at_mut(uv_size);

    for y in 0..height {
        let row_offset = y * width;
        for x in 0..width {
            let idx = (row_offset + x) * 4;
            let b = bgra[idx] as i32;
            let g = bgra[idx + 1] as i32;
            let r = bgra[idx + 2] as i32;

            let y_val = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            y_plane[row_offset + x] = y_val.clamp(0, 255) as u8;

            if (y & 1) == 0 && (x & 1) == 0 {
                let uv_idx = (y / 2) * (width / 2) + (x / 2);
                let u_val = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v_val = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
                u_plane[uv_idx] = u_val.clamp(0, 255) as u8;
                v_plane[uv_idx] = v_val.clamp(0, 255) as u8;
            }
        }
    }
}
