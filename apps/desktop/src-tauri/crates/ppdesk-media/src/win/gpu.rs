//! GPU 常驻帧与共享 D3D11 设备（Windows 被控端媒体管线）：
//! - 抓屏转换（[`convert::GpuConvert`]）直接写进池里的 NV12 纹理，不再 `Map` 回 CPU；
//! - 帧经 [`GpuFrame`] 以 Arc 引用计数在抓屏线程和编码线程之间传递，纹理池只在没人引用时复用；
//! - 硬件编码 MFT 直接吃这张纹理（见 `mf_hw.rs`）；软件编码 / 不支持 D3D11 输入的硬件编码器用
//!   [`GpuFrame::download`] 取回系统内存 NV12（只在回退路径发生，复用 staging 纹理与目标缓冲）。
//!
//! 同一设备上的立即上下文开了多线程保护，抓屏线程的 VideoProcessorBlt / Map 与编码线程的 MF 上传
//! 串行在设备驱动层，不会互相覆盖。

use std::sync::{Arc, Mutex};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIDevice, DXGI_ADAPTER_FLAG_SOFTWARE};

/// 同一块 D3D11 设备上共享的部分：设备 / 立即上下文 / 回退下载用的 staging 纹理缓存
struct GpuShared {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    mt: Option<ID3D11Multithread>,
    staging: Mutex<Option<(u32, u32, ID3D11Texture2D)>>,
}

struct CtxGuard<'a>(Option<&'a ID3D11Multithread>);

impl Drop for CtxGuard<'_> {
    fn drop(&mut self) {
        if let Some(mt) = self.0 {
            // SAFETY: 与 lock() 里的 Enter 配对
            unsafe { mt.Leave() };
        }
    }
}

impl GpuShared {
    fn lock(&self) -> CtxGuard<'_> {
        if let Some(mt) = &self.mt {
            // SAFETY: Enter / Leave 配对（CtxGuard 的 Drop）
            unsafe { mt.Enter() };
        }
        CtxGuard(self.mt.as_ref())
    }
}

/// 共用的 D3D11 设备 + NV12 纹理池（抓屏侧持有）
pub struct GpuDevice {
    shared: Arc<GpuShared>,
    pool: Mutex<Vec<GpuFrame>>,
    /// 硬件适配器（不是 WARP / Basic Render Driver）
    pub hardware: bool,
    pub adapter: String,
}

// SAFETY: D3D11 设备与立即上下文是自由线程的，已开多线程保护；纹理池用 Mutex 串行
unsafe impl Send for GpuDevice {}
// SAFETY: 同上
unsafe impl Sync for GpuDevice {}

fn adapter_info(device: &ID3D11Device) -> (bool, String) {
    // SAFETY: 只读查询
    unsafe {
        let Ok(dxgi) = device.cast::<IDXGIDevice>() else { return (false, "?".into()) };
        let Ok(adapter) = dxgi.GetAdapter() else { return (false, "?".into()) };
        let Ok(a1) = adapter.cast::<IDXGIAdapter1>() else { return (false, "?".into()) };
        let Ok(d) = a1.GetDesc1() else { return (false, "?".into()) };
        let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
        let name = String::from_utf16_lossy(&d.Description[..n]);
        let soft = (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 || (d.VendorId == 0x1414 && d.DeviceId == 0x8c);
        (!soft, name)
    }
}

/// 创建默认硬件 D3D11 设备（测试 / WGC 路径用）：优先带 VIDEO_SUPPORT，失败退 BGRA_SUPPORT，硬件失败退 WARP
pub(crate) fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{D3D11CreateDevice, D3D11_SDK_VERSION};
    let try_create = |kind: windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE, flags: D3D11_CREATE_DEVICE_FLAG| -> Result<(ID3D11Device, ID3D11DeviceContext), windows::core::Error> {
        let mut dev = None;
        let mut ctx = None;
        // SAFETY: 标准 D3D11CreateDevice，输出参数是本地变量
        unsafe {
            D3D11CreateDevice(None, kind, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        }
        match (dev, ctx) {
            (Some(d), Some(c)) => Ok((d, c)),
            _ => Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL)),
        }
    };
    let base = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    let video = base | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let mut err = String::new();
    for flags in [video, base] {
        match try_create(D3D_DRIVER_TYPE_HARDWARE, flags) {
            Ok(x) => return Ok(x),
            Err(e) => err = format!("{e}"),
        }
    }
    match try_create(D3D_DRIVER_TYPE_WARP, base) {
        Ok(x) => Ok(x),
        Err(e) => Err(format!("D3D11CreateDevice：{err} / WARP：{e}")),
    }
}

impl GpuDevice {
    /// 把一个已建好的 D3D11 设备包成共享设备（抓屏侧 DXGI / WGC 各建一个设备）
    pub fn from_raw(device: ID3D11Device, ctx: ID3D11DeviceContext) -> Result<Arc<GpuDevice>, String> {
        let mt: Option<ID3D11Multithread> = ctx.cast().ok();
        if let Some(mt) = &mt {
            // SAFETY: 开了多线程保护后，抓屏与编码两条线程可以共用立即上下文
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        let (hardware, adapter) = adapter_info(&device);
        log::info!("[capture] D3D11 设备：{adapter}（{}）", if hardware { "硬件" } else { "软件" });
        Ok(Arc::new(GpuDevice {
            shared: Arc::new(GpuShared { device, ctx, mt, staging: Mutex::new(None) }),
            pool: Mutex::new(Vec::new()),
            hardware,
            adapter,
        }))
    }

    /// 从池里拿一张 w×h 的 NV12 纹理；没有空闲的就新建。池里残留的旧尺寸空闲纹理顺手释放
    pub fn acquire_nv12(self: &Arc<Self>, w: u32, h: u32) -> Result<GpuFrame, String> {
        let mut pool = self.pool.lock().unwrap_or_else(|p| p.into_inner());
        // 换了分辨率：只留还在用的帧，空闲旧纹理释放
        pool.retain(|f| Arc::strong_count(&f.inner) > 1 || (f.inner.w == w && f.inner.h == h));
        if let Some(f) = pool.iter().find(|f| f.inner.w == w && f.inner.h == h && Arc::strong_count(&f.inner) == 1) {
            return Ok(f.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            // 视频处理器输出要求 RENDER_TARGET；编码 MFT 的 D3D11 输入兼容给 SHADER_RESOURCE
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let tex = {
            let _g = self.shared.lock();
            // SAFETY: 描述合法（w/h 为偶数，NV12）
            unsafe {
                let mut tex: Option<ID3D11Texture2D> = None;
                self.shared.device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(|e| format!("CreateTexture2D(NV12 帧)：{e}"))?;
                tex.ok_or_else(|| "CreateTexture2D(NV12 帧) 返回空".to_string())?
            }
        };
        let frame = GpuFrame { inner: Arc::new(GpuFrameInner { shared: self.shared.clone(), tex, w, h }) };
        pool.push(frame.clone());
        // 池最多留 6 张；超了先丢空闲纹理
        while pool.len() > 6 {
            let Some(pos) = pool.iter().position(|f| Arc::strong_count(&f.inner) == 1) else { break };
            pool.remove(pos);
        }
        Ok(frame)
    }
}

struct GpuFrameInner {
    shared: Arc<GpuShared>,
    tex: ID3D11Texture2D,
    w: u32,
    h: u32,
}

/// 一帧 GPU 常驻的 NV12 纹理（可跨线程 clone；释放回纹理池）
#[derive(Clone)]
pub struct GpuFrame {
    inner: Arc<GpuFrameInner>,
}

// SAFETY: D3D11 资源对象跨线程共享由设备的多线程保护约束
unsafe impl Send for GpuFrame {}
// SAFETY: 同上
unsafe impl Sync for GpuFrame {}

impl GpuFrame {
    pub fn width(&self) -> u32 {
        self.inner.w
    }

    pub fn height(&self) -> u32 {
        self.inner.h
    }

    pub fn device(&self) -> ID3D11Device {
        self.inner.shared.device.clone()
    }

    /// 设备对象身份（判断编码器建在哪块设备上）
    pub fn device_raw(&self) -> isize {
        self.inner.shared.device.as_raw() as isize
    }

    pub(crate) fn texture(&self) -> &ID3D11Texture2D {
        &self.inner.tex
    }

    /// 回退路径：把纹理读回紧凑 NV12（Y 平面后紧跟 UV 平面，无行填充）写进 `out`。
    /// staging 纹理按尺寸缓存在共享设备上，`out` 可复用，不重复分配 / 清零
    pub fn download(&self, out: &mut Vec<u8>) -> Result<(), String> {
        let (w, h) = (self.inner.w as usize, self.inner.h as usize);
        let need = w * h * 3 / 2;
        let staging = {
            let mut st = self.inner.shared.staging.lock().unwrap_or_else(|p| p.into_inner());
            match st.as_ref() {
                Some((sw, sh, t)) if *sw == self.inner.w && *sh == self.inner.h => t.clone(),
                _ => {
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: self.inner.w,
                        Height: self.inner.h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let _g = self.inner.shared.lock();
                    // SAFETY: 描述合法
                    let t = unsafe {
                        let mut t: Option<ID3D11Texture2D> = None;
                        self.inner.shared.device.CreateTexture2D(&desc, None, Some(&mut t)).map_err(|e| format!("CreateTexture2D(staging)：{e}"))?;
                        t.ok_or_else(|| "CreateTexture2D(staging) 返回空".to_string())?
                    };
                    *st = Some((self.inner.w, self.inner.h, t.clone()));
                    t
                }
            }
        };
        if out.len() != need {
            out.resize(need, 0);
        }
        let _g = self.inner.shared.lock();
        // SAFETY: staging 与纹理同设备同格式同尺寸；Map / Unmap 配对，按 RowPitch 逐行读
        unsafe {
            let ctx = &self.inner.shared.ctx;
            ctx.CopyResource(&staging, &self.inner.tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(|e| format!("Map(NV12 staging)：{e}"))?;
            let base = m.pData as *const u8;
            let pitch = m.RowPitch as usize;
            for row in 0..h {
                std::ptr::copy_nonoverlapping(base.add(row * pitch), out.as_mut_ptr().add(row * w), w);
            }
            let uv_base = base.add(pitch * h);
            let uv_off = w * h;
            for row in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv_base.add(row * pitch), out.as_mut_ptr().add(uv_off + row * w), w);
            }
            ctx.Unmap(&staging, 0);
        }
        Ok(())
    }

    /// 测试用：把紧凑 NV12 写进纹理（与抓屏转换后的布局一致）
    #[cfg(test)]
    pub fn upload(&self, data: &[u8]) -> Result<(), String> {
        use std::ffi::c_void;
        let (w, h) = (self.inner.w, self.inner.h);
        if data.len() < (w * h * 3 / 2) as usize {
            return Err("上传数据太短".into());
        }
        let _g = self.inner.shared.lock();
        // SAFETY: 数据长度已检查；NV12 的行跨距 = 宽，深度跨距 = w*h
        unsafe {
            self.inner.shared.ctx.UpdateSubresource(&self.inner.tex, 0, None, data.as_ptr() as *const c_void, w, w * h);
        }
        Ok(())
    }
}
/// 测试用：按初始数据建一帧 GPU 纹理
#[cfg(test)]
pub fn test_frame(device: &GpuDevice, w: u32, h: u32, data: &[u8]) -> Result<GpuFrame, String> {
    use std::ffi::c_void;
    use windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const c_void, SysMemPitch: w, SysMemSlicePitch: w * h };
    let _g = device.shared.lock();
    // SAFETY: 描述与初始数据合法
    let tex = unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device.shared.device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)).map_err(|e| format!("CreateTexture2D(test)：{e}"))?;
        tex.ok_or_else(|| "CreateTexture2D(test) 返回空".to_string())?
    };
    Ok(GpuFrame { inner: Arc::new(GpuFrameInner { shared: device.shared.clone(), tex, w, h }) })
}
