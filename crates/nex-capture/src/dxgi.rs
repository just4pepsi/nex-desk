use crate::{CapturedFrame, ScreenCapturer};
use nex_core::{NexError, Result};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{debug, warn};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

/// Windows DXGI Desktop Duplication 屏幕采集器。
pub struct DxgiCapturer {
    output_index: u32,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging_texture: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
}

impl DxgiCapturer {
    /// 为指定的显示器索引创建 DXGI 采集器（0 表示主显示器）。
    pub fn new(output_index: u32) -> Result<Self> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;

            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| NexError::Capture(format!("D3D11CreateDevice failed: {e}")))?;

            let device = device.ok_or_else(|| NexError::Capture("D3D11 device is null".into()))?;
            let context =
                context.ok_or_else(|| NexError::Capture("D3D11 context is null".into()))?;

            let (duplication, width, height) = Self::create_duplication(&device, output_index)?;

            Ok(Self {
                output_index,
                device,
                context,
                duplication,
                staging_texture: None,
                width,
                height,
            })
        }
    }

    unsafe fn create_duplication(
        device: &ID3D11Device,
        output_index: u32,
    ) -> Result<(IDXGIOutputDuplication, u32, u32)> {
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| NexError::Capture(format!("Cast to IDXGIDevice failed: {e}")))?;
        let adapter = dxgi_device
            .GetAdapter()
            .map_err(|e| NexError::Capture(format!("GetAdapter failed: {e}")))?;
        let output = adapter
            .EnumOutputs(output_index)
            .map_err(|e| NexError::Capture(format!("EnumOutputs({output_index}) failed: {e}")))?;
        let output1: IDXGIOutput1 = output
            .cast()
            .map_err(|e| NexError::Capture(format!("Cast to IDXGIOutput1 failed: {e}")))?;

        let duplication = output1
            .DuplicateOutput(device)
            .map_err(|e| NexError::Capture(format!("DuplicateOutput failed: {e}")))?;

        let dupl_desc = duplication.GetDesc();
        let width = dupl_desc.ModeDesc.Width;
        let height = dupl_desc.ModeDesc.Height;

        debug!("DXGI duplication initialized: {}x{}", width, height);
        Ok((duplication, width, height))
    }

    fn recreate_duplication(&mut self) -> Result<()> {
        self.staging_texture = None;
        unsafe {
            let (duplication, width, height) =
                Self::create_duplication(&self.device, self.output_index)?;
            self.duplication = duplication;
            self.width = width;
            self.height = height;
        }
        Ok(())
    }

    unsafe fn ensure_staging_texture(&mut self, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        if let Some(tex) = &self.staging_texture {
            return Ok(tex.clone());
        }

        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };

        let mut tex: Option<ID3D11Texture2D> = None;
        self.device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| NexError::Capture(format!("CreateTexture2D staging failed: {e}")))?;

        let tex = tex.ok_or_else(|| NexError::Capture("Staging texture is null".into()))?;
        self.staging_texture = Some(tex.clone());
        Ok(tex)
    }
}

impl ScreenCapturer for DxgiCapturer {
    fn capture_frame(&mut self, timeout_ms: u32) -> Result<Option<CapturedFrame>> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut desktop_resource = None;

            let hr = self.duplication.AcquireNextFrame(
                timeout_ms,
                &mut frame_info,
                &mut desktop_resource,
            );

            if let Err(err) = hr {
                if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None);
                }
                if err.code() == DXGI_ERROR_ACCESS_LOST {
                    warn!("DXGI access lost (resolution change or UAC/lock screen), recreating...");
                    self.recreate_duplication()?;
                    return Ok(None);
                }
                return Err(NexError::Capture(format!("AcquireNextFrame failed: {err}")));
            }

            // 桌面无任何更新时跳过静止帧，节省编码算力。
            if frame_info.LastPresentTime == 0 && frame_info.TotalMetadataBufferSize == 0 {
                let _ = self.duplication.ReleaseFrame();
                return Ok(None);
            }

            let resource = desktop_resource
                .ok_or_else(|| NexError::Capture("Desktop resource is null".into()))?;
            let src_texture: ID3D11Texture2D = resource
                .cast()
                .map_err(|e| NexError::Capture(format!("Cast to ID3D11Texture2D failed: {e}")))?;

            let staging = self.ensure_staging_texture(self.width, self.height)?;
            self.context.CopyResource(&staging, &src_texture);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| NexError::Capture(format!("Map staging texture failed: {e}")))?;

            let row_bytes = (self.width * 4) as usize;
            let src_pitch = mapped.RowPitch as usize;
            let mut data = vec![0u8; row_bytes * self.height as usize];

            let src_ptr = mapped.pData as *const u8;
            for y in 0..self.height as usize {
                let src_row = std::slice::from_raw_parts(src_ptr.add(y * src_pitch), row_bytes);
                let dst_row = &mut data[y * row_bytes..(y + 1) * row_bytes];
                dst_row.copy_from_slice(src_row);
            }

            self.context.Unmap(&staging, 0);
            let _ = self.duplication.ReleaseFrame();

            let timestamp_us = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_micros() as u64)
                .unwrap_or(0);

            Ok(Some(CapturedFrame {
                width: self.width,
                height: self.height,
                stride: self.width * 4,
                timestamp_us,
                data,
            }))
        }
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}
