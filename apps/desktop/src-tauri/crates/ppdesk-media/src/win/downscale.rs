//! 抓屏缩小的着色器：DXGI / WGC 的 BGRA 桌面纹理 → 目标尺寸的 BGRA（颜色转换仍由 Video Processor 1:1 完成，
//! 见 [`super::convert::GpuConvert`]）。
//!
//! 两趟可分离的 Catmull-Rom 双三次滤波（先横向后纵向），核的支撑按缩小比放大——每个输出像素覆盖到的输入纹素都参与平均，
//! 不像双线性那样在缩小比超过 2 时跳着取样。核与控制端呈现着色器（ppdesk-viewer 的 `render.rs`）是同一个：
//! 负瓣自带轻微锐化，文字缩小后不发糊。Video Processor 的缩小滤波由驱动决定（iGPU 上接近双线性），只能靠边缘增强补锐。
//!
//! 着色器用 `D3DCompile` 编译一次、进程内缓存（[`precompile`] 在开始抓屏时后台预编译）。
//! 建不起来（编译失败、纹理 / 视图建不出）时 [`super::convert::GpuConvert`] 回退 Video Processor 直接缩放。

use std::ffi::c_void;
use std::sync::OnceLock;
use windows::core::{s, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_RASTERIZER_DESC,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

const HLSL: &str = r#"
cbuffer C : register(b0) {
    // x/y = 本趟输入纹理的宽高；z = 缩小比（输入 / 输出，沿被滤波的轴）；w = 被滤波的轴（0 = 横向，1 = 纵向）
    float4 p;
};
Texture2D t0 : register(t0);
struct VOut { float4 pos : SV_Position; };
// 覆盖整个输出的三角形（不用顶点缓冲）
VOut vs(uint vid : SV_VertexID) {
    float2 v = float2((vid << 1) & 2, vid & 2);
    VOut o;
    o.pos = float4(v * 2.0 - 1.0, 0.0, 1.0);
    return o;
}
// Catmull-Rom
float cubic(float x) {
    float a = abs(x);
    if (a < 1.0) return (1.5 * a - 2.5) * a * a + 1.0;
    if (a < 2.0) return ((-0.5 * a + 2.5) * a - 4.0) * a + 2.0;
    return 0.0;
}
// 核支撑的一半（输入纹素）：缩小比的 2 倍，最多 6（缩小比超过 3 时按 3 算，略欠采样）
static const int MAX_HALF = 6;
float4 ps(VOut i) : SV_Target {
    // SV_Position 是像素中心（x + 0.5, y + 0.5）：取整就是输出像素坐标，不经插值。
    // 不被滤波的那条轴直接用它取同一行 / 列——那条轴上采样位置恰好是整数，
    // 按插值出的 uv 取 floor 会被浮点误差带偏一格（实测整幅横移 1 像素）。
    int2 pix = int2(i.pos.xy);
    float ratio = p.z;
    bool vertical = p.w > 0.5;
    // 被滤波轴上，输出像素中心落在输入纹理上的位置（纹素中心记为整数坐标）
    float c = (vertical ? i.pos.y : i.pos.x) * ratio - 0.5;
    float base = floor(c);
    float center = c - base;
    int half = min((int)ceil(2.0 * ratio), MAX_HALF);
    float4 sum = 0.0;
    float wsum = 0.0;
    [loop] for (int k = -MAX_HALF; k <= MAX_HALF; k++) {
        if (k < -half || k > half) continue;
        float w = cubic((float(k) - center) / ratio);
        int s = int(base) + k;
        int2 t = vertical ? int2(pix.x, s) : int2(s, pix.y);
        t = clamp(t, int2(0, 0), int2(p.xy) - 1);
        sum += w * t0.Load(int3(t, 0));
        wsum += w;
    }
    return saturate(sum / wsum);
}
"#;

struct ShaderBytes {
    vs: Vec<u8>,
    ps: Vec<u8>,
}

static SHADERS: OnceLock<Result<ShaderBytes, String>> = OnceLock::new();

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}：{e}")
}

fn compile(entry: &str, target: &str) -> Result<Vec<u8>, String> {
    let e = std::ffi::CString::new(entry).map_err(|_| "入口名")?;
    let t = std::ffi::CString::new(target).map_err(|_| "目标名")?;
    let mut code: Option<ID3DBlob> = None;
    let mut errs: Option<ID3DBlob> = None;
    // SAFETY: 源码与名字在调用期间有效；输出 blob 由我们持有
    let r = unsafe {
        D3DCompile(
            HLSL.as_ptr() as *const c_void,
            HLSL.len(),
            s!("ppdesk-capture-downscale.hlsl"),
            None,
            None,
            PCSTR(e.as_ptr() as *const u8),
            PCSTR(t.as_ptr() as *const u8),
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errs),
        )
    };
    if let Err(x) = r {
        let msg = errs
            .map(|b| unsafe {
                // SAFETY: 错误信息 blob 是以 0 结尾的 ASCII
                String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned()
            })
            .unwrap_or_default();
        return Err(format!("编译缩放着色器 {entry} 失败：{x} {msg}"));
    }
    let code = code.ok_or_else(|| format!("编译缩放着色器 {entry} 没有输出"))?;
    // SAFETY: blob 存活期间缓冲区有效
    Ok(unsafe { std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()) }.to_vec())
}

/// 两个入口编译后的字节码，进程内只编一次
fn shaders() -> Result<&'static ShaderBytes, String> {
    SHADERS
        .get_or_init(|| Ok(ShaderBytes { vs: compile("vs", "vs_4_0")?, ps: compile("ps", "ps_4_0")? }))
        .as_ref()
        .map_err(|e| e.clone())
}

/// 开始抓屏时后台预编译：第一次要缩小的画面不用在抓屏线程里等编译（失败只记日志，真正建着色器时再报错）
pub fn precompile() {
    let _ = std::thread::Builder::new().name("ppdesk-capture-shader-warmup".into()).spawn(|| {
        if let Err(e) = shaders() {
            log::warn!("[capture] 预编译缩放着色器失败：{e}");
        }
    });
}

/// 一张可渲染的 BGRA 纹理及其视图
struct Target {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

fn target(device: &ID3D11Device, w: u32, h: u32, what: &'static str) -> Result<Target, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        // 渲染目标 + 着色器资源：第二趟要读第一趟的输出；Video Processor 的输入视图也认这两个绑定
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    // SAFETY: 描述合法；返回的纹理与视图都经过检查
    unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(err("CreateTexture2D"))?;
        let tex = tex.ok_or_else(|| format!("{what}：CreateTexture2D 返回空"))?;
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        device.CreateRenderTargetView(&tex, None, Some(&mut rtv)).map_err(err("CreateRenderTargetView"))?;
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv)).map_err(err("CreateShaderResourceView"))?;
        let rtv = rtv.ok_or_else(|| format!("{what}：渲染目标视图为空"))?;
        let srv = srv.ok_or_else(|| format!("{what}：着色器资源视图为空"))?;
        Ok(Target { tex, rtv, srv })
    }
}

fn viewport(w: u32, h: u32) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 }
}

/// 一趟的常量：输入尺寸、缩小比、被滤波的轴
fn constants(device: &ID3D11Device, in_w: u32, in_h: u32, ratio: f32, axis: f32) -> Result<ID3D11Buffer, String> {
    let data = [in_w as f32, in_h as f32, ratio, axis];
    let bd = D3D11_BUFFER_DESC {
        ByteWidth: 16,
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: data.as_ptr() as *const c_void, SysMemPitch: 0, SysMemSlicePitch: 0 };
    // SAFETY: data 在调用期间有效
    unsafe {
        let mut cb: Option<ID3D11Buffer> = None;
        device.CreateBuffer(&bd, Some(&init), Some(&mut cb)).map_err(err("CreateBuffer"))?;
        cb.ok_or_else(|| "CreateBuffer 返回空".to_string())
    }
}

/// 按源 / 目标尺寸建一次、每帧复用的缩放着色器与中间纹理
pub(super) struct Downscale {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    raster: ID3D11RasterizerState,
    cb_h: ID3D11Buffer,
    cb_v: ID3D11Buffer,
    /// 第一趟（横向）的输出：宽已缩到目标宽、高仍是源高，同时是第二趟的输入
    mid: Target,
    /// 第二趟（纵向）的输出：目标尺寸的 BGRA，交给 Video Processor 做颜色转换
    out: Target,
    /// 桌面纹理不让直接建着色器资源视图时用的整幅拷贝：(宽, 高, 纹理)，按需创建
    copy: Option<(u32, u32, ID3D11Texture2D)>,
    vp_h: D3D11_VIEWPORT,
    vp_v: D3D11_VIEWPORT,
}

impl Downscale {
    pub(super) fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<Downscale, String> {
        let sh = shaders()?;
        // SAFETY: 标准 D3D11 资源创建，返回值都经过检查
        unsafe {
            let mut vs: Option<ID3D11VertexShader> = None;
            device.CreateVertexShader(&sh.vs, None, Some(&mut vs)).map_err(err("CreateVertexShader"))?;
            let mut ps: Option<ID3D11PixelShader> = None;
            device.CreatePixelShader(&sh.ps, None, Some(&mut ps)).map_err(err("CreatePixelShader"))?;
            // 不剔除：覆盖整个输出的三角形是逆时针绕的
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster: Option<ID3D11RasterizerState> = None;
            device.CreateRasterizerState(&rd, Some(&mut raster)).map_err(err("CreateRasterizerState"))?;
            let cb_h = constants(device, src_w, src_h, src_w as f32 / dst_w as f32, 0.0)?;
            let cb_v = constants(device, dst_w, src_h, src_h as f32 / dst_h as f32, 1.0)?;
            Ok(Downscale {
                device: device.clone(),
                ctx: ctx.clone(),
                vs: vs.ok_or("顶点着色器为空")?,
                ps: ps.ok_or("像素着色器为空")?,
                raster: raster.ok_or("光栅化状态为空")?,
                cb_h,
                cb_v,
                mid: target(device, dst_w, src_h, "缩小中间纹理")?,
                out: target(device, dst_w, dst_h, "缩小输出纹理")?,
                copy: None,
                vp_h: viewport(dst_w, src_h),
                vp_v: viewport(dst_w, dst_h),
            })
        }
    }

    /// 把 `src` 缩到目标尺寸；之后 [`output`](Self::output) 是本帧的结果（下一帧会被覆盖）
    pub(super) fn run(&mut self, src: &ID3D11Texture2D) -> Result<(), String> {
        // SAFETY: 着色器与视图都是本结构自己建的；每趟画完就把输出从管线上解绑，下一趟 / Video Processor 可以接着读
        unsafe {
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            self.device.CreateShaderResourceView(src, None, Some(&mut srv)).ok();
            let srv = match srv {
                Some(s) => s,
                None => {
                    // 桌面纹理没有着色器资源绑定：先整幅拷到自己的纹理（多一次显存内拷贝，仍在 GPU 上）
                    let copy = self.copy_of(src)?;
                    let mut s: Option<ID3D11ShaderResourceView> = None;
                    self.device.CreateShaderResourceView(&copy, None, Some(&mut s)).map_err(err("CreateShaderResourceView"))?;
                    s.ok_or("拷贝纹理的着色器资源视图为空")?
                }
            };
            self.draw(&srv, &self.mid.rtv, &self.cb_h, &self.vp_h);
            self.draw(&self.mid.srv, &self.out.rtv, &self.cb_v, &self.vp_v);
        }
        Ok(())
    }

    /// 与 `src` 同尺寸的可绑定着色器资源的拷贝（没有或尺寸变了就新建），返回纹理的引用计数副本。
    /// 只改绑定标志，其余描述照抄源纹理：`CopyResource` 要求两张纹理的格式 / 尺寸 / mip 层数 / 数组层数完全一致
    unsafe fn copy_of(&mut self, src: &ID3D11Texture2D) -> Result<ID3D11Texture2D, String> {
        let mut td = D3D11_TEXTURE2D_DESC::default();
        src.GetDesc(&mut td);
        if self.copy.as_ref().is_none_or(|c| c.0 != td.Width || c.1 != td.Height) {
            let desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                ..td
            };
            let mut tex: Option<ID3D11Texture2D> = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(err("CreateTexture2D(拷贝)"))?;
            self.copy = Some((td.Width, td.Height, tex.ok_or("CreateTexture2D(拷贝) 返回空")?));
        }
        let copy = self.copy.as_ref().ok_or("拷贝纹理未创建")?.2.clone();
        self.ctx.CopyResource(&copy, src);
        Ok(copy)
    }

    /// 画一趟：`srv` → `rtv`（常量 `cb` 决定滤波的轴与缩小比）
    unsafe fn draw(&self, srv: &ID3D11ShaderResourceView, rtv: &ID3D11RenderTargetView, cb: &ID3D11Buffer, vp: &D3D11_VIEWPORT) {
        let ctx = &self.ctx;
        ctx.RSSetViewports(Some(std::slice::from_ref(vp)));
        ctx.RSSetState(&self.raster);
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.OMSetBlendState(None, None, 0xffff_ffff);
        ctx.IASetInputLayout(None);
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
        ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
        ctx.Draw(3, 0);
        ctx.OMSetRenderTargets(None, None);
        ctx.PSSetShaderResources(0, Some(&[None]));
    }

    /// 缩好的 BGRA 纹理（目标尺寸）
    pub(super) fn output(&self) -> &ID3D11Texture2D {
        &self.out.tex
    }
}

/// 测试用：硬件 D3D11 设备，没有就 WARP；都没有返回 None
#[cfg(test)]
pub(super) fn test_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION};
    for drv in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut dev = None;
        let mut ctx = None;
        // SAFETY: 标准 D3D11CreateDevice
        let r = unsafe {
            D3D11CreateDevice(
                None,
                drv,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if r.is_ok() {
            if let (Some(d), Some(c)) = (dev, ctx) {
                return Some((d, c));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    };

    /// 按 `px`（紧凑 BGRA，行宽 `w * 4`）建一张源纹理
    fn bgra_texture(dev: &ID3D11Device, w: u32, h: u32, px: &[u8]) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let srd = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const c_void, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
        // SAFETY: px 的长度与 w×h 一致
        unsafe {
            let mut t: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&desc, Some(&srd), Some(&mut t)).expect("CreateTexture2D(BGRA)");
            t.expect("BGRA 纹理")
        }
    }

    /// 把纹理读回成紧凑 BGRA
    fn read_bgra(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, w: u32, h: u32) -> Vec<u8> {
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut out = vec![0u8; (w * h * 4) as usize];
        // SAFETY: staging 与纹理同格式同尺寸；Map / Unmap 配对
        unsafe {
            let mut st: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(&staging_desc, None, Some(&mut st)).expect("CreateTexture2D(staging)");
            let st = st.expect("staging 纹理");
            ctx.CopyResource(&st, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).expect("Map");
            let base = m.pData as *const u8;
            let pitch = m.RowPitch as usize;
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(base.add(y * pitch), out.as_mut_ptr().add(y * w as usize * 4), w as usize * 4);
            }
            ctx.Unmap(&st, 0);
        }
        out
    }

    /// 缩小 `sw×sh` 的 BGRA 到 `dw×dh`，读回结果（没有可用设备返回 None）
    fn downscale(sw: u32, sh: u32, dw: u32, dh: u32, px: &[u8]) -> Option<Vec<u8>> {
        let (dev, ctx) = test_device()?;
        let src = bgra_texture(&dev, sw, sh, px);
        let mut d = Downscale::new(&dev, &ctx, sw, sh, dw, dh).expect("建缩放着色器");
        d.run(&src).expect("缩小");
        Some(read_bgra(&dev, &ctx, d.output(), dw, dh))
    }

    /// 1 像素黑白棋盘缩 2 倍：每个输出像素覆盖 2×2 个输入，应平均成均匀的中灰，没有棋盘残留（摩尔纹）
    #[test]
    fn checkerboard_downscale_averages_out() {
        let (w, h) = (64u32, 64u32);
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let v = if (i % w + i / w) % 2 == 0 { 255 } else { 0 };
                [v, v, v, 255]
            })
            .collect();
        let Some(out) = downscale(w, h, w / 2, h / 2, &px) else {
            println!("没有可用 D3D11 设备，跳过");
            return;
        };
        // 边缘 2 个输出像素以内不查：核支撑碰到纹理边界按钳位取数，那里本来就不是均匀的棋盘
        let dw = (w / 2) as usize;
        for y in 2..dw - 2 {
            for x in 2..dw - 2 {
                let px = &out[(y * dw + x) * 4..(y * dw + x) * 4 + 3];
                for c in px {
                    assert!((i32::from(*c) - 128).abs() <= 4, "像素 ({x},{y}) 的通道 {c} 不是中灰（棋盘残留）");
                }
            }
        }
    }

    /// 黑白竖直阶跃边缩 1.5 倍：过渡只占 1–2 个输出像素（边缘保持锐利），远处不出现振铃
    #[test]
    fn step_edge_stays_sharp() {
        let (sw, sh, dw) = (96u32, 16u32, 64u32);
        let px: Vec<u8> = (0..sw * sh)
            .flat_map(|i| {
                let v = if i % sw < sw / 2 { 0 } else { 255 };
                [v, v, v, 255]
            })
            .collect();
        let Some(out) = downscale(sw, sh, dw, sh, &px) else {
            println!("没有可用 D3D11 设备，跳过");
            return;
        };
        let row: Vec<i32> = (0..dw).map(|x| i32::from(out[(sh / 2 * dw + x) as usize * 4])).collect();
        println!("阶跃边缩小后的红通道：{row:?}");
        let transition = row.iter().filter(|v| **v > 25 && **v < 230).count();
        assert!(transition <= 2, "过渡占了 {transition} 个输出像素：{row:?}");
        // 单调（允许 ±2 的量化噪声），离过渡 4 个像素以外是纯黑 / 纯白
        assert!(row.windows(2).all(|w| w[1] >= w[0] - 2), "出现振铃：{row:?}");
        let edge = row.iter().position(|v| *v >= 128).unwrap_or(dw as usize);
        assert!(row[..edge.saturating_sub(3)].iter().all(|v| *v <= 4), "黑侧不干净：{row:?}");
        assert!(row[(edge + 3).min(dw as usize)..].iter().all(|v| *v >= 251), "白侧不干净：{row:?}");
    }

    /// 一条 1 像素宽的线（`vertical` 为真是第 47 列的竖线，否则是第 47 行的横线）缩 1.5 倍后，
    /// 沿线方向累加出的响应的重心（像素中心记为 `i + 0.5`）
    fn impulse_centroid(vertical: bool) -> Option<f64> {
        let (sw, sh, dw, dh, s) = (96u32, 96u32, 64u32, 64u32, 47u32);
        let px: Vec<u8> = (0..sw * sh)
            .flat_map(|i| {
                let on = if vertical { i % sw == s } else { i / sw == s };
                let v = if on { 255 } else { 0 };
                [v, v, v, 255]
            })
            .collect();
        let out = downscale(sw, sh, dw, dh, &px)?;
        let (mut sum, mut acc) = (0f64, 0f64);
        for i in 0..dw {
            let profile: u64 = if vertical {
                (0..dh).map(|y| u64::from(out[((y * dw + i) * 4) as usize])).sum()
            } else {
                (0..dw).map(|x| u64::from(out[((i * dw + x) * 4) as usize])).sum()
            };
            sum += profile as f64;
            acc += (i as f64 + 0.5) * profile as f64;
        }
        Some(acc / sum)
    }

    /// 缩小不整体平移：线像的重心与「输出像素中心 = (i + 0.5) × 缩小比 − 0.5」的映射一致（横竖两趟都查）。
    /// 96 → 64 时输入第 47 个正好落在输出第 31.5（像素中心坐标）上；容差留给核归一化随相位的起伏（约 0.05）
    #[test]
    fn impulse_stays_centered() {
        let Some(cx) = impulse_centroid(true) else {
            println!("没有可用 D3D11 设备，跳过");
            return;
        };
        let cy = impulse_centroid(false).expect("同一台设备第二次也应可用");
        println!("线像重心：横向 {cx:.3}，纵向 {cy:.3}（应为 31.667）");
        for (axis, c) in [("横向", cx), ("纵向", cy)] {
            assert!((c - 47.5 * 64.0 / 96.0).abs() < 0.1, "{axis}整体偏移了：重心 {c:.3}（应为 31.667）");
        }
    }

    /// 只缩一条轴时，另一条轴必须原样照搬：逐行（或逐列）不同的条纹不能错位。
    /// 守的是「不被滤波的轴取输出像素的整数坐标」——按插值 uv 取 floor 时，采样位置恰好是整数，
    /// 浮点误差会让 floor 落到前一格（实测整幅横移 1 像素）
    #[test]
    fn untouched_axis_is_copied_exactly() {
        // 只缩横向（96 → 64，高度不变）：每行一个灰阶
        let (sw, sh, dw, dh) = (96u32, 96u32, 64u32, 96u32);
        let px: Vec<u8> = (0..sw * sh).flat_map(|i| { let v = (i / sw % 16 * 16) as u8; [v, v, v, 255] }).collect();
        let Some(out) = downscale(sw, sh, dw, dh, &px) else {
            println!("没有可用 D3D11 设备，跳过");
            return;
        };
        for y in 0..dh {
            let got = out[((y * dw + dw / 2) * 4) as usize];
            assert!(i32::from(got) == (y % 16 * 16) as i32, "只缩横向时第 {y} 行读错了：{got}（应为 {}）", y % 16 * 16);
        }
        // 只缩纵向（96 → 64，宽度不变）：每列一个灰阶
        let (sw, sh, dw, dh) = (96u32, 96u32, 96u32, 64u32);
        let px: Vec<u8> = (0..sw * sh).flat_map(|i| { let v = (i % sw % 16 * 16) as u8; [v, v, v, 255] }).collect();
        let Some(out) = downscale(sw, sh, dw, dh, &px) else { return };
        for x in 0..dw {
            let got = out[((dh / 2 * dw + x) * 4) as usize];
            assert!(i32::from(got) == (x % 16 * 16) as i32, "只缩纵向时第 {x} 列读错了：{got}（应为 {}）", x % 16 * 16);
        }
    }
}
