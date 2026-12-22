//! GPU 抓屏转换：D3D11 Video Processor 把 BGRA8 桌面纹理缩放 + 转成 NV12（BT.709 limited），
//! 再用一张 NV12 staging 纹理 Map 回 CPU（只读回 YUV，不再把 BGRA 拷回 CPU 做逐像素换算）。
//!
//! 画质口径不变：输出仍是 BT.709 limited NV12，尺寸由调用方决定（`scaled_size`），
//! 只是把原先 CPU 的 `downscale_bgra` + `bgra_to_nv12` 换成 GPU 硬件转换。

use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};

pub struct GpuConvert {
    ctx: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    out_tex: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    staging: ID3D11Texture2D,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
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
        // SAFETY: 标准 D3D11 Video 调用，返回值都经过检查
        unsafe {
            let video_device: ID3D11VideoDevice = device.cast().map_err(|e| format!("ID3D11VideoDevice：{e}"))?;
            let video_ctx: ID3D11VideoContext = ctx.cast().map_err(|e| format!("ID3D11VideoContext：{e}"))?;
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: src_w,
                InputHeight: src_h,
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

            let mut out_tex = None;
            device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: dst_w,
                        Height: dst_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    },
                    None,
                    Some(&mut out_tex),
                )
                .map_err(|e| format!("CreateTexture2D(NV12 输出)：{e}"))?;
            let out_tex = out_tex.ok_or("NV12 输出纹理为空")?;

            let mut staging = None;
            device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: dst_w,
                        Height: dst_h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    },
                    None,
                    Some(&mut staging),
                )
                .map_err(|e| format!("CreateTexture2D(NV12 staging)：{e}"))?;
            let staging = staging.ok_or("NV12 staging 纹理为空")?;

            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut out_view = None;
            video_device
                .CreateVideoProcessorOutputView(&out_tex, &enumerator, &out_desc, Some(&mut out_view))
                .map_err(|e| format!("CreateVideoProcessorOutputView：{e}"))?;
            let out_view = out_view.ok_or("输出视图为空")?;

            let src_rect = RECT { left: 0, top: 0, right: src_w as i32, bottom: src_h as i32 };
            let dst_rect = RECT { left: 0, top: 0, right: dst_w as i32, bottom: dst_h as i32 };
            video_ctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_ctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_ctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));
            // 输入 BGRA 全范围（8 位 0-255），输出 BT.709 limited（Nominal_Range=1）；与 nv12::rgb_to_yuv 同一口径
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: (1 << 2) | (1 << 4) };
            video_ctx.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_ctx.VideoProcessorSetOutputColorSpace(&processor, &out_cs);

            Ok(GpuConvert {
                ctx: ctx.clone(),
                video_device,
                video_ctx,
                enumerator,
                processor,
                out_tex,
                out_view,
                staging,
                src_w,
                src_h,
                dst_w,
                dst_h,
            })
        }
    }

    pub fn matches(&self, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> bool {
        self.src_w == src_w && self.src_h == src_h && self.dst_w == dst_w && self.dst_h == dst_h
    }

    /// 把 `src`（BGRA8，尺寸须与创建时一致）转成紧凑 NV12（Y 平面后紧跟 UV 平面，无行填充）写入 `out`
    pub fn convert(&mut self, src: &ID3D11Texture2D, out: &mut Vec<u8>) -> Result<(), String> {
        // SAFETY: 纹理与视图生命周期都在本函数内；Map 成功必 Unmap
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
                .VideoProcessorBlt(&self.processor, &self.out_view, 0, &streams)
                .map_err(|e| format!("VideoProcessorBlt：{e}"));
            // ManuallyDrop 字段不会被自动释放，手动取走
            drop(ManuallyDrop::take(&mut streams[0].pInputSurface));
            drop(ManuallyDrop::take(&mut streams[0].pInputSurfaceRight));
            r?;

            self.ctx.CopyResource(&self.staging, &self.out_tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(|e| format!("Map(NV12 staging)：{e}"))?;
            let (w, h) = (self.dst_w as usize, self.dst_h as usize);
            let pitch = m.RowPitch as usize;
            let base = m.pData as *const u8;
            out.clear();
            out.resize(w * h * 3 / 2, 0);
            for row in 0..h {
                let s = std::slice::from_raw_parts(base.add(row * pitch), w);
                out[row * w..(row + 1) * w].copy_from_slice(s);
            }
            // NV12：UV 平面紧跟在 Y 平面之后，行跨距同 RowPitch，每行 w 字节（交错 UV）
            let uv_base = base.add(pitch * h);
            let uv_off = w * h;
            for row in 0..h / 2 {
                let s = std::slice::from_raw_parts(uv_base.add(row * pitch), w);
                out[uv_off + row * w..uv_off + (row + 1) * w].copy_from_slice(s);
            }
            self.ctx.Unmap(&self.staging, 0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{D3D11CreateDevice, D3D11_SDK_VERSION};

    fn device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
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

    /// 8×8 四象限纯色：左上红、右上绿、左下蓝、右下白；验证 Y/UV 与 BT.709 limited 口径一致、UV 平面偏移正确
    #[test]
    fn gpu_convert_colors_match_nv12() {
        let Some((dev, ctx)) = device() else {
            println!("没有可用 D3D11 设备，跳过");
            return;
        };
        let (w, h) = (8usize, 8usize);
        let mut bgra = vec![0u8; w * h * 4];
        let colors: [(u8, u8, u8); 4] = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)];
        for y in 0..h {
            for x in 0..w {
                let q = (if x < 4 { 0 } else { 1 }) + (if y < 4 { 0 } else { 2 });
                let (r, g, b) = colors[q];
                let o = (y * w + x) * 4;
                bgra[o] = b;
                bgra[o + 1] = g;
                bgra[o + 2] = r;
                bgra[o + 3] = 255;
            }
        }
        let srd = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr().cast(),
            SysMemPitch: (w * 4) as u32,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        // SAFETY: 建一张带初始数据的 BGRA 纹理
        unsafe {
            dev.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: w as u32,
                    Height: h as u32,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: 0,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                },
                Some(&srd),
                Some(&mut tex),
            )
            .expect("CreateTexture2D(BGRA)");
        }
        let tex = tex.expect("BGRA 纹理");
        let mut conv = match GpuConvert::new(&dev, &ctx, w as u32, h as u32, w as u32, h as u32) {
            Ok(c) => c,
            Err(e) => {
                println!("当前环境不可用 Video Processor：{e}，跳过");
                return;
            }
        };
        let mut nv12 = vec![];
        conv.convert(&tex, &mut nv12).expect("convert");
        assert_eq!(nv12.len(), w * h * 3 / 2);
        // 每象限取 (2,2) 处的 Y 与对应 (1,1) 处的 UV（色度 2×2 块起点）
        for (i, &(r, g, b)) in colors.iter().enumerate() {
            let (x0, y0) = ((i % 2) * 4, (i / 2) * 4);
            let (ey, eu, ev) = crate::nv12::rgb_to_yuv(r, g, b);
            let y = nv12[(y0 + 2) * w + x0 + 2];
            let uv = w * h + ((y0 + 2) / 2) * w + ((x0 + 2) / 2) * 2;
            let (u, v) = (nv12[uv], nv12[uv + 1]);
            println!("象限 {i}: want Y={ey} U={eu} V={ev}; got Y={y} U={u} V={v}");
            assert!((i32::from(y) - i32::from(ey)).abs() <= 4, "Y 偏差过大");
            assert!((i32::from(u) - i32::from(eu)).abs() <= 6, "U 偏差过大");
            assert!((i32::from(v) - i32::from(ev)).abs() <= 6, "V 偏差过大");
        }
    }
}
