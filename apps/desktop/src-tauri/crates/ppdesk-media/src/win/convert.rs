//! GPU 抓屏转换：把 BGRA8 桌面纹理转成 NV12（BT.709 limited），
//! 输出直接写进调用方给的 GPU 纹理（[`GpuConvert::blit`]），不在抓屏线程 `Map` 回 CPU——
//! 帧以 GPU 常驻纹理交给编码线程，编码前再经 [`super::gpu::GpuFrame::download`] 读回系统内存。
//!
//! 尺寸不变时直接用 D3D11 Video Processor 做 1:1 颜色转换；要缩小（画质档限宽）时先用着色器做两趟双三次缩小
//! （[`super::downscale`]），再 1:1 转颜色——Video Processor 的缩小滤波由驱动决定（iGPU 上接近双线性），文字会发虚。
//! 着色器建不起来才让 Video Processor 直接缩放，并开边缘增强补锐（回退路径）。
//!
//! 画质口径不变：输出仍是 BT.709 limited NV12，尺寸由调用方决定（`scaled_size`）。

use super::downscale::Downscale;
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL};

pub struct GpuConvert {
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    /// 需要缩小时的着色器缩小；None = 尺寸不变，或着色器建不起来、由 Video Processor 直接缩放
    down: Option<Downscale>,
}

impl GpuConvert {
    /// 建转换器：源 `src_w×src_h` BGRA8，目标 `dst_w×dst_h` NV12；尺寸或格式不支持返回 Err（调用方回退 CPU 路径）
    pub fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Result<GpuConvert, String> {
        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || dst_w % 2 != 0 || dst_h % 2 != 0 {
            return Err("转换尺寸无效".into());
        }
        let scaled = dst_w != src_w || dst_h != src_h;
        let down = if scaled {
            match Downscale::new(device, ctx, src_w, src_h, dst_w, dst_h) {
                Ok(d) => Some(d),
                Err(e) => {
                    log::warn!("[capture] 着色器缩小不可用（{e}），缩放改由 Video Processor 完成");
                    None
                }
            }
        } else {
            None
        };
        // 着色器缩过的话 Video Processor 的输入就是目标尺寸，只做 1:1 颜色转换
        let (in_w, in_h) = if down.is_some() { (dst_w, dst_h) } else { (src_w, src_h) };
        // SAFETY: 标准 D3D11 Video 调用，返回值都经过检查
        unsafe {
            let video_device: ID3D11VideoDevice = device.cast().map_err(|e| format!("ID3D11VideoDevice：{e}"))?;
            let video_ctx: ID3D11VideoContext = ctx.cast().map_err(|e| format!("ID3D11VideoContext：{e}"))?;
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                OutputWidth: dst_w,
                OutputHeight: dst_h,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&desc)
                .map_err(|e| format!("CreateVideoProcessorEnumerator：{e}"))?;
            let in_fmt = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)
                .map_err(|e| format!("CheckVideoProcessorFormat(BGRA8)：{e}"))?;
            if in_fmt & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0 {
                return Err("Video Processor 不支持 BGRA8 输入".into());
            }
            let out_fmt = enumerator
                .CheckVideoProcessorFormat(DXGI_FORMAT_NV12)
                .map_err(|e| format!("CheckVideoProcessorFormat(NV12)：{e}"))?;
            if out_fmt & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0 {
                return Err("Video Processor 不支持 NV12 输出".into());
            }
            let processor = video_device.CreateVideoProcessor(&enumerator, 0).map_err(|e| format!("CreateVideoProcessor：{e}"))?;

            let src_rect = RECT { left: 0, top: 0, right: in_w as i32, bottom: in_h as i32 };
            let dst_rect = RECT { left: 0, top: 0, right: dst_w as i32, bottom: dst_h as i32 };
            video_ctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_ctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_ctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));
            // 输入 BGRA 全范围（8 位 0-255），输出 BT.709 limited（Nominal_Range=1）；与 nv12::rgb_to_yuv 同一口径
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (1 << 2) | (1 << 4) };
            video_ctx.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_ctx.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
            // 只有回退到 Video Processor 自己缩放时才把边缘增强推到属性范围偏高端，减轻双线性/iGPU 缩放后的发虚；
            // 着色器的 Catmull-Rom 自带轻微锐化，再叠会出白边
            if down.is_none() && scaled {
                if let Ok(range) = enumerator.GetVideoProcessorFilterRange(D3D11_VIDEO_PROCESSOR_FILTER_EDGE_ENHANCEMENT) {
                    if range.Maximum > range.Minimum {
                        let target = range.Default as f64 + (range.Maximum - range.Default) as f64 * 0.75;
                        let level = target.round().clamp(range.Minimum as f64, range.Maximum as f64) as i32;
                        video_ctx.VideoProcessorSetStreamFilter(
                            &processor,
                            0,
                            D3D11_VIDEO_PROCESSOR_FILTER_EDGE_ENHANCEMENT,
                            true,
                            level,
                        );
                    }
                }
            }

            Ok(GpuConvert { video_device, video_ctx, enumerator, processor, src_w, src_h, dst_w, dst_h, down })
        }
    }

    pub fn matches(&self, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> bool {
        self.src_w == src_w && self.src_h == src_h && self.dst_w == dst_w && self.dst_h == dst_h
    }

    /// 把 `src`（BGRA8）缩放/转成 NV12 写进 `dst`（NV12，尺寸须与创建时一致）。纯 GPU 操作，不等结果
    pub fn blit(&mut self, src: &ID3D11Texture2D, dst: &ID3D11Texture2D) -> Result<(), String> {
        // 着色器缩小（有的话）：之后交给 Video Processor 的就是目标尺寸的 BGRA
        let src = match self.down.as_mut() {
            Some(d) => {
                d.run(src)?;
                d.output()
            }
            None => src,
        };
        // SAFETY: 纹理与视图生命周期都在本函数内
        unsafe {
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                },
            };
            let mut in_view = None;
            self.video_device
                .CreateVideoProcessorInputView(src, &self.enumerator, &in_desc, Some(&mut in_view))
                .map_err(|e| format!("CreateVideoProcessorInputView：{e}"))?;
            let in_view = in_view.ok_or("输入视图为空")?;
            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut out_view = None;
            self.video_device
                .CreateVideoProcessorOutputView(dst, &self.enumerator, &out_desc, Some(&mut out_view))
                .map_err(|e| format!("CreateVideoProcessorOutputView：{e}"))?;
            let out_view = out_view.ok_or("输出视图为空")?;
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: ManuallyDrop::new(Some(in_view)),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            }];
            let r = self
                .video_ctx
                .VideoProcessorBlt(&self.processor, &out_view, 0, &streams)
                .map_err(|e| format!("VideoProcessorBlt：{e}"));
            // ManuallyDrop 字段不会被自动释放，手动取走
            drop(ManuallyDrop::take(&mut streams[0].pInputSurface));
            drop(ManuallyDrop::take(&mut streams[0].pInputSurfaceRight));
            r?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::downscale::test_device;
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_SUBRESOURCE_DATA, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

    fn texture_2d_desc(format: DXGI_FORMAT, w: u32, h: u32, usage: D3D11_USAGE, bind: u32, cpu: u32) -> D3D11_TEXTURE2D_DESC {
        D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        }
    }

    fn make_texture(dev: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC, init: Option<&D3D11_SUBRESOURCE_DATA>) -> ID3D11Texture2D {
        // SAFETY: 描述与初始数据由调用方保证有效
        unsafe {
            let mut t: Option<ID3D11Texture2D> = None;
            dev.CreateTexture2D(desc, init.map(|d| d as *const D3D11_SUBRESOURCE_DATA), Some(&mut t)).expect("CreateTexture2D");
            t.expect("纹理")
        }
    }

    /// NV12 纹理读回紧凑布局（Y 平面后紧跟 UV 平面）
    fn read_nv12(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, w: usize, h: usize) -> Vec<u8> {
        let st = make_texture(
            dev,
            &texture_2d_desc(DXGI_FORMAT_NV12, w as u32, h as u32, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32),
            None,
        );
        let mut nv12 = vec![0u8; w * h * 3 / 2];
        // SAFETY: staging 与纹理同设备同格式同尺寸；Map / Unmap 配对，按 RowPitch 逐行读
        unsafe {
            ctx.CopyResource(&st, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m)).expect("Map");
            let base = m.pData as *const u8;
            let pitch = m.RowPitch as usize;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(base.add(y * pitch), nv12.as_mut_ptr().add(y * w), w);
            }
            let uv_base = base.add(pitch * h);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv_base.add(y * pitch), nv12.as_mut_ptr().add(w * h + y * w), w);
            }
            ctx.Unmap(&st, 0);
        }
        nv12
    }

    /// 四象限纯色（每个象限 `n×n`）：左上红、右上绿、左下蓝、右下白
    fn quadrants(n: usize) -> (usize, Vec<u8>) {
        let w = 4 * n;
        let colors: [(u8, u8, u8); 4] = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)];
        let mut bgra = vec![0u8; w * w * 4];
        for y in 0..w {
            for x in 0..w {
                let q = (if x < w / 2 { 0 } else { 1 }) + (if y < w / 2 { 0 } else { 2 });
                let (r, g, b) = colors[q];
                let o = (y * w + x) * 4;
                bgra[o..o + 4].copy_from_slice(&[b, g, r, 255]);
            }
        }
        (w, bgra)
    }

    /// 颜色口径：Y/UV 与 nv12::rgb_to_yuv（BT.709 limited）一致、UV 平面偏移正确。
    /// 1:1（Video Processor 直接转）与缩小 2 倍（着色器缩小后再转）两条路径都查，源纹理带 / 不带着色器资源绑定各查一次
    /// （不带着色器资源绑定的桌面纹理走整幅拷贝后再缩）
    #[test]
    fn gpu_convert_colors_match_nv12() {
        let Some((dev, ctx)) = test_device() else {
            println!("没有可用 D3D11 设备，跳过");
            return;
        };
        // (源边长, 源纹理是否带着色器资源绑定)
        for (w, bind) in [(8usize, false), (16, false), (16, true)] {
            let (w, bgra) = quadrants(w / 4);
            let srd = D3D11_SUBRESOURCE_DATA { pSysMem: bgra.as_ptr() as *const c_void, SysMemPitch: (w * 4) as u32, SysMemSlicePitch: 0 };
            let bind = if bind { D3D11_BIND_SHADER_RESOURCE.0 as u32 } else { 0 };
            let tex = make_texture(&dev, &texture_2d_desc(DXGI_FORMAT_B8G8R8A8_UNORM, w as u32, w as u32, D3D11_USAGE_DEFAULT, bind, 0), Some(&srd));
            let mut conv = match GpuConvert::new(&dev, &ctx, w as u32, w as u32, 8, 8) {
                Ok(c) => c,
                Err(e) => {
                    println!("当前环境不可用 Video Processor：{e}，跳过");
                    return;
                }
            };
            let nv = make_texture(&dev, &texture_2d_desc(DXGI_FORMAT_NV12, 8, 8, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0), None);
            // 缩小的时候必须是着色器路径（Video Processor 只做 1:1 颜色转换）
            assert_eq!(conv.down.is_some(), w > 8, "源 {w}×{w}：着色器缩小的有无不对");
            conv.blit(&tex, &nv).expect("blit");
            let nv12 = read_nv12(&dev, &ctx, &nv, 8, 8);
            assert_eq!(nv12.len(), 8 * 8 * 3 / 2);
            // 每象限取离外侧边界最远的纯色：亮度取 (1 或 6, 1 或 6)，色度取它所在的 2×2 块。缩小后的象限边界有 1 像素过渡
            // （象限最外一圈挨着边界的那一列 / 行混了邻色），色度是 2×2 取平均，只有内侧的块不混进邻色
            // （彩色边缘的色度混色是 4:2:0 的固有现象）
            for (i, &(r, g, b)) in [(255u8, 0u8, 0u8), (0, 255, 0), (0, 0, 255), (255, 255, 255)].iter().enumerate() {
                let (x0, y0) = (i % 2, i / 2);
                let (px, py) = (if x0 == 0 { 1 } else { 6 }, if y0 == 0 { 1 } else { 6 });
                let (ey, eu, ev) = crate::nv12::rgb_to_yuv(r, g, b);
                let y = nv12[py * 8 + px];
                let uv = 8 * 8 + (py / 2) * 8 + (px / 2) * 2;
                let (u, v) = (nv12[uv], nv12[uv + 1]);
                println!("源 {w}×{w} 象限 {i}: want Y={ey} U={eu} V={ev}; got Y={y} U={u} V={v}");
                assert!((i32::from(y) - i32::from(ey)).abs() <= 4, "Y 偏差过大");
                assert!((i32::from(u) - i32::from(eu)).abs() <= 6, "U 偏差过大");
                assert!((i32::from(v) - i32::from(ev)).abs() <= 6, "V 偏差过大");
            }
        }
    }
}
