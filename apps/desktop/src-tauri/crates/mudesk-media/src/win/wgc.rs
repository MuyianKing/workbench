//! Windows Graphics Capture（WGC，Win10 1903+）：从桌面合成器（DWM）取整个显示器的画面。
//!
//! 为什么需要：没接显示器的电脑（远程主机大多如此；win188 GTX 1050 Ti 空接口）显卡不往外扫描输出，
//! DXGI Desktop Duplication 一帧不给，以前只能退回 GDI BitBlt（2560×1440 约 12fps，Electron 版 Chromium 只有 1fps）。
//! WGC 拿的是 DWM 合成结果，不依赖扫描输出：2026-12-10 win188 实测 2560×1440 46fps。
//! 所以 DXGI 不出画面时先用 WGC，WGC 也用不了（UAC 安全桌面、旧系统）才用 GDI，见 dxgi.rs 的 run。
//!
//! - 帧池用 CreateFreeThreaded（不需要 DispatcherQueue），抓屏线程轮询 TryGetNextFrame，只取最新一帧；
//! - 不画光标（光标经 ctrl `cur` 单独同步）、不要黄色边框（Win11 支持，旧系统设置失败就算了）；
//! - 转换直接用 GPU Video Processor 写进共享设备的 NV12 纹理池（[`FrameData::Gpu`]，编码线程再 `download` 回读），
//!   转换不可用才把画面拷到 staging 纹理再 Map 回 CPU 输出紧凑 BGRA。

use super::convert::GpuConvert;
use super::gpu::{GpuDevice, GpuFrame};
use std::sync::Arc;
use windows::core::Interface;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{POINT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const BUFFERS: i32 = 2;

pub enum WgcFrame {
    None,
    Gpu,
    Bgra(usize, usize),
}

pub struct Wgc {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    gpu: Arc<GpuDevice>,
    d3d: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    size: SizeInt32,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    /// GPU 转换（BGRA→NV12）：与 DXGI 路径同一套，失败回退 CPU
    conv: Option<GpuConvert>,
    gpu_off: bool,
}

impl Wgc {
    /// 抓虚拟桌面坐标 (x, y) 所在的显示器（显示器左上角往里一个像素）
    pub fn new(x: i32, y: i32) -> Result<Wgc, String> {
        // `IsSupported` 只是保守门禁：安全桌面 / SYSTEM 无界面宿主下它可能返回 false 或 Err，
        // 但 DWM 合成实际仍可用（实测 GUI 进程在安全桌面下 WGC 正常出帧）。不据此提前放弃，
        // 继续真正建会话，让 CreateForMonitor / StartCapture 给出确切原因。
        match GraphicsCaptureSession::IsSupported() {
            Ok(true) => {}
            Ok(false) => log::warn!("[capture] WGC IsSupported=false，继续尝试建立捕获会话"),
            Err(e) => log::warn!("[capture] WGC IsSupported 查询失败（{e}），继续尝试建立捕获会话"),
        }
        // SAFETY: 标准 D3D11 / WinRT 互操作调用，返回值都经过检查
        unsafe {
            let (device, ctx) = super::gpu::create_device().map_err(|e| format!("D3D11CreateDevice：{e}"))?;
            let gpu = GpuDevice::from_raw(device.clone(), ctx.clone())?;
            let dxgi: IDXGIDevice = device.cast().map_err(|e| format!("IDXGIDevice：{e}"))?;
            let d3d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
                .and_then(|i| i.cast())
                .map_err(|e| format!("CreateDirect3D11DeviceFromDXGIDevice：{e}"))?;
            let mon = MonitorFromPoint(POINT { x: x + 1, y: y + 1 }, MONITOR_DEFAULTTONULL);
            if mon.is_invalid() {
                return Err(format!("找不到 ({x}, {y}) 处的显示器"));
            }
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .map_err(|e| format!("IGraphicsCaptureItemInterop：{e}"))?;
            let item: GraphicsCaptureItem = interop.CreateForMonitor(mon).map_err(|e| format!("CreateForMonitor：{e}"))?;
            let size = item.Size().map_err(|e| format!("GraphicsCaptureItem.Size：{e}"))?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, FORMAT, BUFFERS, size)
                .map_err(|e| format!("CreateFreeThreaded：{e}"))?;
            let session = pool.CreateCaptureSession(&item).map_err(|e| format!("CreateCaptureSession：{e}"))?;
            // 光标单独同步；Win11 才能去掉黄框，旧系统设置失败不影响抓屏
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture().map_err(|e| format!("StartCapture：{e}"))?;
            Ok(Wgc { device, ctx, gpu, d3d, pool, session, _item: item, size, staging: None, conv: None, gpu_off: false })
        }
    }

    /// 取最新一帧（不等待）：有新画面时优先用 GPU 转成 NV12 放进 `pending`（返回 Gpu），
    /// 不可用时回退把紧凑 BGRA 写进 `px`（返回 Bgra(宽, 高)）；没有新画面返回 None
    pub fn poll(
        &mut self,
        dst: (u32, u32),
        pending: &mut Option<GpuFrame>,
        px: &mut Vec<u8>,
    ) -> Result<WgcFrame, String> {
        // 帧池里可能攒了几帧，只要最新的；旧的立刻还给帧池
        let mut latest = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            if let Some(old) = latest.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(frame) = latest else { return Ok(WgcFrame::None) };
        let r = self.handle_frame(&frame, dst, pending, px);
        let _ = frame.Close();
        r
    }

    fn handle_frame(
        &mut self,
        frame: &windows::Graphics::Capture::Direct3D11CaptureFrame,
        dst: (u32, u32),
        pending: &mut Option<GpuFrame>,
        px: &mut Vec<u8>,
    ) -> Result<WgcFrame, String> {
        let cs = frame.ContentSize().map_err(|e| format!("ContentSize：{e}"))?;
        if cs.Width != self.size.Width || cs.Height != self.size.Height {
            // 显示器分辨率变了：按新尺寸重建帧池，这一帧不要（会话通常也会按新尺寸重开抓屏）
            self.size = cs;
            self.pool.Recreate(&self.d3d, FORMAT, BUFFERS, cs).map_err(|e| format!("Recreate：{e}"))?;
            return Ok(WgcFrame::None);
        }
        if !self.gpu_off {
            match self.gpu_frame(frame, cs, dst, pending) {
                Ok(()) => return Ok(WgcFrame::Gpu),
                Err(e) => {
                    log::warn!("[capture] WGC GPU 转换不可用（{e}），回退 CPU 转换（BGRA→NV12）");
                    self.gpu_off = true;
                    self.conv = None;
                    *pending = None;
                }
            }
        }
        match self.copy_frame(frame, px)? {
            Some((w, h)) => Ok(WgcFrame::Bgra(w, h)),
            None => Ok(WgcFrame::None),
        }
    }

    fn gpu_frame(
        &mut self,
        frame: &windows::Graphics::Capture::Direct3D11CaptureFrame,
        cs: SizeInt32,
        dst: (u32, u32),
        pending: &mut Option<GpuFrame>,
    ) -> Result<(), String> {
        let surf = frame.Surface().map_err(|e| format!("Surface：{e}"))?;
        let access: IDirect3DDxgiInterfaceAccess = surf.cast().map_err(|e| format!("IDirect3DDxgiInterfaceAccess：{e}"))?;
        // SAFETY: 取帧纹理后交给 GPU Video Processor 转换
        let tex: ID3D11Texture2D = unsafe { access.GetInterface().map_err(|e| format!("GetInterface：{e}"))? };
        let (sw, sh) = (cs.Width as u32, cs.Height as u32);
        let (dw, dh) = dst;
        let need_new = self.conv.as_ref().is_none_or(|c| !c.matches(sw, sh, dw, dh));
        if need_new {
            // SAFETY: 标准 D3D11 Video 调用
            self.conv = Some(GpuConvert::new(&self.device, &self.ctx, sw, sh, dw, dh)?);
        }
        let conv = self.conv.as_mut().ok_or("GpuConvert 未创建")?;
        let out = self.gpu.acquire_nv12(dw, dh)?;
        conv.blit(&tex, out.texture())?;
        *pending = Some(out);
        Ok(())
    }

    fn copy_frame(
        &mut self,
        frame: &windows::Graphics::Capture::Direct3D11CaptureFrame,
        px: &mut Vec<u8>,
    ) -> Result<Option<(usize, usize)>, String> {
        let cs = frame.ContentSize().map_err(|e| format!("ContentSize：{e}"))?;
        if cs.Width != self.size.Width || cs.Height != self.size.Height {
            // 显示器分辨率变了：按新尺寸重建帧池，这一帧不要（会话通常也会按新尺寸重开抓屏）
            self.size = cs;
            self.pool.Recreate(&self.d3d, FORMAT, BUFFERS, cs).map_err(|e| format!("Recreate：{e}"))?;
            return Ok(None);
        }
        let surf = frame.Surface().map_err(|e| format!("Surface：{e}"))?;
        let access: IDirect3DDxgiInterfaceAccess = surf.cast().map_err(|e| format!("IDirect3DDxgiInterfaceAccess：{e}"))?;
        // SAFETY: 取帧纹理、建 staging 纹理、拷贝并 Map 回 CPU；Map 成功必须 Unmap
        unsafe {
            let tex: ID3D11Texture2D = access.GetInterface().map_err(|e| format!("GetInterface：{e}"))?;
            let mut td = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut td);
            if self.staging.as_ref().is_none_or(|s| s.1 != td.Width || s.2 != td.Height) {
                let mut sd = td;
                sd.Usage = D3D11_USAGE_STAGING;
                sd.BindFlags = 0;
                sd.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                sd.MiscFlags = 0;
                sd.MipLevels = 1;
                sd.ArraySize = 1;
                let mut st = None;
                self.device.CreateTexture2D(&sd, None, Some(&mut st)).map_err(|e| format!("CreateTexture2D：{e}"))?;
                self.staging = st.map(|t| (t, td.Width, td.Height));
            }
            let Some((staging, _, _)) = self.staging.as_ref() else { return Err("staging 纹理为空".into()) };
            self.ctx.CopyResource(staging, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(|e| format!("Map：{e}"))?;
            // 只取内容区域（纹理可能比内容大）
            let w = (cs.Width.max(0) as usize).min(td.Width as usize);
            let h = (cs.Height.max(0) as usize).min(td.Height as usize);
            let pitch = m.RowPitch as usize;
            let src = std::slice::from_raw_parts(m.pData as *const u8, pitch * td.Height as usize);
            px.resize(w * h * 4, 0);
            for y in 0..h {
                px[y * w * 4..(y + 1) * w * 4].copy_from_slice(&src[y * pitch..y * pitch + w * 4]);
            }
            self.ctx.Unmap(staging, 0);
            Ok(Some((w, h)))
        }
    }
}

impl Drop for Wgc {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
