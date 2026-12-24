//! 把一张 PNG 或一段文本写进 Windows 剪贴板。
//!
//! **为什么不走 WebView 的 `navigator.clipboard`**：WebView2 的异步剪贴板要
//! `CoreWebView2` 的权限回调放行（wry 没暴露出来），失败还是静默的；而且它只写 PNG
//! 一种格式，认 CF_DIB 的老程序（画图、部分 Office 版本）粘出来是空的。文本同理：
//! `navigator.clipboard.writeText` 同样卡在那个权限回调上，所以取色 / 取字的文本出口
//! 也一并走这里。Win32 这条路图片一次能给齐三种格式，文本给 `CF_UNICODETEXT`，
//! 也与我们「宿主能力走 Rust」的口径一致。
//! Win32 这条路一次能给齐三种格式，也与我们「宿主能力走 Rust」的口径一致。
//!
//! 写的三种格式：
//!  - **CF_DIBV5**（带 alpha 的 32 位 DIB）：Windows 自己的截图工具、照片、Office 认它；
//!  - **CF_DIB**（`BITMAPINFOHEADER` + 32 位 BI_RGB，不认 alpha）：最保守的那一档，老程序靠它；
//!  - 注册格式 **`PNG`**：浏览器、Electron 系（VS Code、Discord 之类）优先取这个，无损。
//!
//! DIB 头是**按字节手写**的，不用 windows-sys 的 `BITMAPV5HEADER` 结构体：那份结构体
//! 的字段名与版本绑定得紧，而这里要的只是「124 个字节、小端、字段顺序固定」，
//! 手写反而更稳、也能直接单测。像素一律**自底向上**（DIB 的经典朝向，兼容性最好）。
//!
//! ## DPI 要按截到的那块屏写
//!
//! 截出来的像素是**物理像素**，而 DPI-aware 的程序（WPS / Word 这类）是照
//! `biXPelsPerMeter` 决定「一个像素该占多大」的。从前这里一律写 2835（72 DPI），
//! 于是 96/72 = 1.33 倍铺开、字就发虚 —— 值必须跟着屏走：`96 × scale`，100% 是
//! 3780，150% 是 5670。PNG 那份同理，补一个 `pHYs` 块（单位米），让不带 DIB 头的
//! 消费方也读得到。
//!
//! Chromium 系（含 Electron）粘图时先取注册格式 `PNG`、整条读图路径**不看 DPI**，
//! 所以这一项对它们没有效果；有影响的正是按 DPI 摆图的那批程序。

use std::path::PathBuf;
use std::time::Duration;

// GlobalFree 在 Foundation 里（windows-sys 把它与其余 Global* 分开放了），
// 其余三个在 System::Memory —— 都是同一份 kernel32，不新增编译单元。
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

/// CF_DIB / CF_DIBV5：windows-sys 0.61 没有这两个常量（它们是 Win32_System_Ole 那边的枚举），
/// 值来自 winuser.h，稳定不变。上一个是 8（CF_DIB），带 alpha 的那个是 17（CF_DIBV5）。
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
/// CF_UNICODETEXT：Unicode 文本（UTF-16LE + 结尾 NUL），值同样来自 winuser.h。
/// 取色 / 取字复制的字符都是 BMP 内的十六进制 / OCR 文本，UTF-16 编码一一对应。
const CF_UNICODETEXT: u32 = 13;
/// CF_HDROP：资源管理器里 Ctrl+C 复制的文件列表（双 NUL 结尾的 UTF-16 路径 + DROPFILES 头），值同样来自 winuser.h。
const CF_HDROP: u32 = 15;

/// `BITMAPV5HEADER` 的长度
const DIBV5_HEADER: u32 = 124;
/// `BITMAPINFOHEADER` 的长度
const DIB_HEADER: u32 = 40;
/// 96 DPI 对应的「像素/米」（96 / 0.0254 = 3779.5，Windows 那几家都取 3780）。
/// 其余档位按 96 这一档等比算：120 DPI → 4725，144 DPI → 5670
const PELS_PER_METER_96: i32 = 3780;

/// 某块屏的缩放 → 这份截图该声明的 DPI（96 × scale）
pub fn dpi_for_scale(scale: f64) -> u32 {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    (96.0 * scale).round() as u32
}

/// 把 PNG 字节写进剪贴板。`dpi` 见文件头「DPI 要按截到的那块屏写」
pub fn write_png(png: &[u8], dpi: u32) -> Result<(), String> {
    let image = image::load_from_memory(png)
        .map_err(|err| format!("剪贴板：这张图解不开（{err}）"))?
        .to_rgba8();
    write_rgba(&image, png, dpi)
}

/// 把已经解好的像素写进剪贴板。`png` 是这块图对应的 PNG 字节 —— 剪贴板里的 `PNG` 格式
/// 直接用它（补一个 `pHYs` 之后），不重编一遍；DIB 那两个格式才需要像素。
pub fn write_rgba(image: &image::RgbaImage, png: &[u8], dpi: u32) -> Result<(), String> {
    // **像素只转一遍**：两份 DIB 的像素段完全一样，共用这一份自底向上的 BGRA 缓冲
    let (dib_v5, dib) = build_dibs(image, dpi);

    with_clipboard(|| {
        // 顺序有意义：先放最精确的，后面的格式不会覆盖前面的（格式号不同）
        set_data(CF_DIBV5, &dib_v5)?;
        set_data(CF_DIB, &dib)?;
        let png_format = register_format("PNG");
        if png_format != 0 {
            set_data(png_format, &with_phys(png, dpi))?;
        }
        Ok(())
    })
}

/// 把一段文本写进剪贴板（`CF_UNICODETEXT`，UTF-16LE + 结尾 NUL）。
/// 取色的十六进制串、取字的 OCR 文本都走这条，不再经 WebView 的异步剪贴板。
pub fn write_text(text: &str) -> Result<(), String> {
    let bytes = utf16le_with_nul(text);
    with_clipboard(|| set_data(CF_UNICODETEXT, &bytes))
}

/// 文本 → `CF_UNICODETEXT` 的字节：UTF-16LE，末尾补一个 NUL 收尾（Windows 要求）。
/// 抽成纯函数好单测 —— 真正写剪贴板要在用户会话里打开它，单测里做不到。
fn utf16le_with_nul(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((text.chars().count() + 1) * 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// 打开剪贴板（会被别的进程挡住，重试几次）
fn open_clipboard() -> Result<(), String> {
    for _ in 0..8 {
        // 空窗口句柄：剪贴板是「一个会话」而不是某个窗口的，谁先打开归谁
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("剪贴板正被别的程序占用，稍后再试一次".into())
}

/// 打开 → 清空 → 做事 → 关闭
fn with_clipboard<F: FnOnce() -> Result<(), String>>(task: F) -> Result<(), String> {
    open_clipboard()?;
    // 必须先清空：不清的话上一次留下的那些格式还在，粘出来会是旧址
    unsafe { EmptyClipboard() };
    let outcome = task();
    // 失败也要关：不关的话剪贴板一直被我们占着，用户复制别的程序会失败
    unsafe { CloseClipboard() };
    outcome
}

/// 打开 → 读 → 关闭（不清空）
fn with_clipboard_read<F, T>(task: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String>,
{
    open_clipboard()?;
    let outcome = task();
    unsafe { CloseClipboard() };
    outcome
}

/// 把一段字节作为某种剪贴板格式放上去
fn set_data(format: u32, bytes: &[u8]) -> Result<(), String> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if handle.is_null() {
            return Err("剪贴板：内存分配失败".into());
        }

        let target = GlobalLock(handle);
        if target.is_null() {
            GlobalFree(handle);
            return Err("剪贴板：内存锁定失败".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target as *mut u8, bytes.len());
        GlobalUnlock(handle);

        // 交出去之后这块内存归剪贴板管，**不能**再 GlobalFree —— 那是双重释放，
        // 而剪贴板里那些数据还在被别的程序读
        if SetClipboardData(format, handle as HANDLE).is_null() {
            GlobalFree(handle);
            return Err("剪贴板：写入失败".into());
        }
    }
    Ok(())
}

/// 自定义格式要先注册拿格式号（同一个名字重复注册会拿到同一个号）
fn register_format(name: &str) -> u32 {
    use std::os::windows::ffi::OsStrExt;

    let mut wide: Vec<u16> = std::ffi::OsStr::new(name).encode_wide().collect();
    wide.push(0);
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

// ---------- 读剪贴板（远程协助剪贴板图片 / 文件同步用） ----------

/// 剪贴板里能同步的媒体类型（只看格式有没有，不读内容）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    None,
    Image,
}

impl MediaKind {
    /// 远程协助剪贴板协议里的字段值（与 ppdesk-host / viewer.js 一致）
    pub fn wire(self) -> &'static str {
        match self {
            MediaKind::None => "",
            MediaKind::Image => "img",
        }
    }
}

/// 剪贴板序号（内容每变一次就变；不打开剪贴板，轮询用）
pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// 看剪贴板里有没有同步的媒体（只看格式类型，不读内容）。
/// 剪贴板文件（`CF_HDROP`）不在这里同步：文件可能很大，走远程协助的显式文件传输（带进度 / 可取消），
/// 这里只保留图片（剪贴板截图 / 复制图片，方向性小、上限 10MB）。
pub fn media_kind() -> MediaKind {
    unsafe {
        let png = register_format("PNG");
        if IsClipboardFormatAvailable(CF_DIB) != 0
            || IsClipboardFormatAvailable(CF_DIBV5) != 0
            || (png != 0 && IsClipboardFormatAvailable(png) != 0)
        {
            return MediaKind::Image;
        }
    }
    MediaKind::None
}

/// 读剪贴板里的文本（CF_UNICODETEXT）；没有或打开失败返回空串
pub fn read_text() -> String {
    with_clipboard_read(|| unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(String::new());
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return Ok(String::new());
        }
        let size = GlobalSize(handle);
        if size < 2 {
            return Ok(String::new());
        }
        let ptr = GlobalLock(handle) as *const u16;
        if ptr.is_null() {
            return Ok(String::new());
        }
        let units = std::slice::from_raw_parts(ptr, size / 2);
        let mut end = 0usize;
        while end < units.len() && units[end] != 0 {
            end += 1;
        }
        let text = String::from_utf16_lossy(&units[..end]);
        GlobalUnlock(handle);
        Ok(text)
    })
    .unwrap_or_default()
}

/// 读剪贴板里的文件列表（CF_HDROP，可以含文件夹，调用方按需过滤）；没有或读失败返回 Err
pub fn read_files() -> Result<Vec<PathBuf>, String> {
    with_clipboard_read(|| unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return Err("剪贴板里没有文件".into());
        }
        let handle = GetClipboardData(CF_HDROP);
        if handle.is_null() {
            return Err("读取剪贴板文件失败".into());
        }
        let hdrop = handle as HDROP;
        let count = DragQueryFileW(hdrop, 0xffff_ffff, std::ptr::null_mut(), 0);
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
            if got == 0 {
                continue;
            }
            buf.truncate(got as usize);
            paths.push(PathBuf::from(String::from_utf16_lossy(&buf)));
        }
        Ok(paths)
    })
}

/// 读剪贴板里的图片（优先注册格式 PNG，其次 CF_DIBV5 / CF_DIB），返回 (宽, 高, RGBA)
pub fn read_image() -> Result<(usize, usize, Vec<u8>), String> {
    with_clipboard_read(|| unsafe {
        let png = register_format("PNG");
        if png != 0 && IsClipboardFormatAvailable(png) != 0 {
            if let Ok(bytes) = clipboard_bytes(png) {
                if let Ok(img) = image::load_from_memory(&bytes) {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    if w > 0 && h > 0 {
                        return Ok((w as usize, h as usize, rgba.into_raw()));
                    }
                }
            }
        }
        for fmt in [CF_DIBV5, CF_DIB] {
            if IsClipboardFormatAvailable(fmt) != 0 {
                if let Ok(bytes) = clipboard_bytes(fmt) {
                    if let Ok(v) = decode_dib(&bytes) {
                        return Ok(v);
                    }
                }
            }
        }
        Err("剪贴板里没有图片".into())
    })
}

/// 把某种剪贴板格式的全局内存拷成 Vec（调用方已打开剪贴板）
unsafe fn clipboard_bytes(format: u32) -> Result<Vec<u8>, String> {
    let handle = GetClipboardData(format);
    if handle.is_null() {
        return Err("读取剪贴板失败".into());
    }
    let size = GlobalSize(handle);
    if size == 0 {
        return Err("剪贴板数据为空".into());
    }
    let ptr = GlobalLock(handle) as *const u8;
    if ptr.is_null() {
        return Err("读取剪贴板失败".into());
    }
    let out = std::slice::from_raw_parts(ptr, size).to_vec();
    GlobalUnlock(handle);
    Ok(out)
}

/// 把文件列表写进剪贴板（CF_HDROP + Preferred DropEffect=复制），之后资源管理器里 Ctrl+V 可直接粘贴
pub fn write_files(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("没有要写入剪贴板的文件".into());
    }
    let bytes = dropfiles_bytes(paths);
    with_clipboard(|| {
        set_data(CF_HDROP, &bytes)?;
        // Explorer 靠 Preferred DropEffect 判断复制还是剪切；不写有时会被当成剪切
        let effect = register_format("Preferred DropEffect");
        if effect != 0 {
            let _ = set_data(effect, &1u32.to_le_bytes());
        }
        Ok(())
    })
}

/// DROPFILES + UTF-16 路径列表（双 NUL 结尾），纯函数好单测
fn dropfiles_bytes(paths: &[PathBuf]) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = Vec::new();
    for p in paths {
        wide.extend(p.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    let mut out = Vec::with_capacity(20 + wide.len() * 2);
    push_u32(&mut out, 20); // pFiles：从结构开头到路径列表的偏移
    push_i32(&mut out, 0); // pt.x
    push_i32(&mut out, 0); // pt.y
    push_u32(&mut out, 0); // fNC
    push_u32(&mut out, 1); // fWide = TRUE
    for unit in wide {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

// ---------- DIB 解码（读剪贴板图片用，纯函数可单测） ----------

fn le_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let b = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let b = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn le_i32(bytes: &[u8], off: usize) -> Option<i32> {
    le_u32(bytes, off).map(|v| v as i32)
}

/// 按位掩码取通道值（8 位；掩码连续低位）
fn mask_channel(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let m = mask >> shift;
    let bits = (32 - m.leading_zeros()) as usize;
    let raw = (v & mask) >> shift;
    let out = if bits >= 8 { raw >> (bits - 8) } else { raw << (8 - bits) };
    (out & 0xff) as u8
}

/// 解 CF_DIB / CF_DIBV5（BITMAPINFOHEADER 系列）为 RGBA。支持 24/32 位 BI_RGB 与 BI_BITFIELDS / BI_ALPHABITFIELDS
fn decode_dib(bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    if bytes.len() < 40 {
        return Err("图片数据无效".into());
    }
    let header = le_u32(bytes, 0).ok_or("图片数据无效")? as usize;
    if header < 40 || header > bytes.len() {
        return Err("图片数据无效".into());
    }
    let width = le_i32(bytes, 4).ok_or("图片数据无效")?;
    let height_raw = le_i32(bytes, 8).ok_or("图片数据无效")?;
    let bitcount = le_u16(bytes, 14).ok_or("图片数据无效")? as usize;
    let compression = le_u32(bytes, 16).ok_or("图片数据无效")?;
    if width <= 0 || height_raw == 0 || !matches!(bitcount, 16 | 24 | 32) {
        return Err("图片格式不支持".into());
    }
    let w = width as usize;
    let h = height_raw.unsigned_abs() as usize;
    let top_down = height_raw < 0;
    let (r_mask, g_mask, b_mask, a_mask, extra_masks) = match compression {
        0 => (0, 0, 0, 0, 0),
        3 | 6 => {
            let a = if compression == 6 || header >= 56 { le_u32(bytes, 52).unwrap_or(0) } else { 0 };
            let extra = if header == 40 {
                if compression == 6 { 16 } else { 12 }
            } else {
                0
            };
            (
                le_u32(bytes, 40).ok_or("图片数据无效")?,
                le_u32(bytes, 44).ok_or("图片数据无效")?,
                le_u32(bytes, 48).ok_or("图片数据无效")?,
                a,
                extra,
            )
        }
        _ => return Err("图片格式不支持".into()),
    };
    let clr_used = le_u32(bytes, 32).unwrap_or(0) as usize;
    let palette = if bitcount <= 8 {
        if clr_used > 0 { clr_used * 4 } else { (1usize << bitcount) * 4 }
    } else {
        0
    };
    let stride = (w * bitcount).div_ceil(32) * 4;
    let data_off = header + palette + extra_masks;
    let need = data_off.checked_add(stride.checked_mul(h).ok_or("图片数据无效")?).ok_or("图片数据无效")?;
    if need > bytes.len() {
        return Err("图片数据无效".into());
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = if top_down { y } else { h - 1 - y };
        let base = data_off + row * stride;
        for x in 0..w {
            let (r, g, b, a) = match (compression, bitcount) {
                (0, 24) => {
                    let p = base + x * 3;
                    (bytes[p + 2], bytes[p + 1], bytes[p], 255)
                }
                (0, 32) => {
                    let p = base + x * 4;
                    (bytes[p + 2], bytes[p + 1], bytes[p], 255)
                }
                (_, 16) => {
                    let v = le_u16(bytes, base + x * 2).unwrap_or(0) as u32;
                    (
                        mask_channel(v, r_mask),
                        mask_channel(v, g_mask),
                        mask_channel(v, b_mask),
                        if a_mask != 0 { mask_channel(v, a_mask) } else { 255 },
                    )
                }
                (_, 32) => {
                    let v = le_u32(bytes, base + x * 4).unwrap_or(0);
                    (
                        mask_channel(v, r_mask),
                        mask_channel(v, g_mask),
                        mask_channel(v, b_mask),
                        if a_mask != 0 { mask_channel(v, a_mask) } else { 255 },
                    )
                }
                _ => return Err("图片格式不支持".into()),
            };
            let o = (y * w + x) * 4;
            out[o] = r;
            out[o + 1] = g;
            out[o + 2] = b;
            out[o + 3] = a;
        }
    }
    Ok((w, h, out))
}

// ---------- DIB 构造（纯函数，可单测） ----------

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// 像素：自底向上按行写 BGRA。
///
/// **一趟转完、两份 DIB 共用这一份缓冲**：从前 `CF_DIBV5` / `CF_DIB` 各走一遍逐像素循环，
/// 同一张图要写两遍（4K 下是两趟 33MB）。这里换成「先写进一块预分配的缓冲、两份 DIB
/// 各自 `extend_from_slice` 拷过去」—— 换色与翻行只做一次，剩下的是内存带宽。
fn bgra_bottom_up(image: &image::RgbaImage) -> Vec<u8> {
    let (width, height) = image.dimensions();
    let stride = (width as usize) * 4;
    let data = image.as_raw();
    let mut out = vec![0u8; stride * height as usize];

    for row in 0..height as usize {
        let source = &data[(height as usize - 1 - row) * stride..][..stride];
        let target = &mut out[row * stride..][..stride];
        for (src, dst) in source.as_chunks::<4>().0.iter().zip(target.as_chunks_mut::<4>().0.iter_mut()) {
            dst[0] = src[2]; // B
            dst[1] = src[1]; // G
            dst[2] = src[0]; // R
            dst[3] = src[3]; // A
        }
    }
    out
}

/// `BITMAPV5HEADER` + 32 位 BGRA（带 alpha、`BI_BITFIELDS`、sRGB）
fn build_dib_v5(pixels: &[u8], width: u32, height: u32, dpi: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(DIBV5_HEADER as usize + pixels.len());

    push_u32(&mut out, DIBV5_HEADER);
    push_i32(&mut out, width as i32);
    push_i32(&mut out, height as i32); // 正数 = 自底向上
    push_u16(&mut out, 1); // 平面数
    push_u16(&mut out, 32); // 位深
    push_u32(&mut out, 3); // BI_BITFIELDS：下面四个掩码才有效
    push_u32(&mut out, width * height * 4); // 图像数据长度
    push_i32(&mut out, pels_per_meter(dpi));
    push_i32(&mut out, pels_per_meter(dpi));
    push_u32(&mut out, 0); // 调色板条目数
    push_u32(&mut out, 0); // 重要颜色数
    push_u32(&mut out, 0x00ff_0000); // 红掩码
    push_u32(&mut out, 0x0000_ff00); // 绿掩码
    push_u32(&mut out, 0x0000_00ff); // 蓝掩码
    push_u32(&mut out, 0xff00_0000); // alpha 掩码
    push_u32(&mut out, 0x7352_4742); // bV5CSType = 'sRGB'（LCS_WINDOWS_COLOR_SPACE）
    out.extend_from_slice(&[0u8; 36]); // CIEXYZTRIPLE，sRGB 下不用
    push_u32(&mut out, 0); // gamma 红
    push_u32(&mut out, 0); // gamma 绿
    push_u32(&mut out, 0); // gamma 蓝
    push_u32(&mut out, 4); // bV5Intent = LCS_GM_IMAGES
    push_u32(&mut out, 0); // 色彩配置文件偏移
    push_u32(&mut out, 0); // 色彩配置文件长度
    push_u32(&mut out, 0); // 保留

    out.extend_from_slice(pixels);
    out
}

/// `BITMAPINFOHEADER` + 32 位 BGRA（`BI_RGB`，alpha 被忽略）—— 最保守的那一档
fn build_dib(pixels: &[u8], width: u32, height: u32, dpi: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(DIB_HEADER as usize + pixels.len());

    push_u32(&mut out, DIB_HEADER);
    push_i32(&mut out, width as i32);
    push_i32(&mut out, height as i32);
    push_u16(&mut out, 1);
    push_u16(&mut out, 32);
    push_u32(&mut out, 0); // BI_RGB
    push_u32(&mut out, width * height * 4);
    push_i32(&mut out, pels_per_meter(dpi));
    push_i32(&mut out, pels_per_meter(dpi));
    push_u32(&mut out, 0);
    push_u32(&mut out, 0);

    out.extend_from_slice(pixels);
    out
}

fn build_dibs(image: &image::RgbaImage, dpi: u32) -> (Vec<u8>, Vec<u8>) {
    let (width, height) = image.dimensions();
    let pixels = bgra_bottom_up(image);
    (
        build_dib_v5(&pixels, width, height, dpi),
        build_dib(&pixels, width, height, dpi),
    )
}

fn pels_per_meter(dpi: u32) -> i32 {
    (PELS_PER_METER_96 as f64 * dpi as f64 / 96.0).round() as i32
}

// ---------- PNG 的 pHYs（纯函数，可单测） ----------

/// PNG 的 CRC-32（IEEE 802.3，多项式 0xEDB88320，反射写法）
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// 往 PNG 里补一个 `pHYs` 块（紧跟 IHDR），声明 DPI。已有 pHYs 的（不该有）原样返回。
///
/// **为什么自己插**：`image` 的 PNG 编码器不写这个块，而剪贴板里 PNG 那份要交给
/// 不看 DIB 头的消费方；重编一遍整张图只为一个 21 字节的块不划算。
fn with_phys(png: &[u8], dpi: u32) -> Vec<u8> {
    const SIGNATURE: usize = 8;
    const CHUNK_HEADER: usize = 8;
    const CHUNK_TAIL: usize = 4;

    // 签名 + IHDR（长度 4 + 类型 4 + 数据 13 + CRC 4）
    if png.len() < SIGNATURE + CHUNK_HEADER + 13 + CHUNK_TAIL || &png[SIGNATURE + 4..SIGNATURE + 8] != b"IHDR" {
        return png.to_vec();
    }
    let insert_at = SIGNATURE + CHUNK_HEADER + 13 + CHUNK_TAIL;
    // 已经有就不要再来一个：同名块重复的 PNG 不合规
    if png.len() >= insert_at + 8 && &png[insert_at + 4..insert_at + 8] == b"pHYs" {
        return png.to_vec();
    }

    let per_meter = pels_per_meter(dpi) as u32;
    let mut body = Vec::with_capacity(9);
    body.extend_from_slice(&per_meter.to_be_bytes());
    body.extend_from_slice(&per_meter.to_be_bytes());
    body.push(1); // 单位：米

    let mut chunk = Vec::with_capacity(4 + 4 + body.len() + 4);
    chunk.extend_from_slice(&(body.len() as u32).to_be_bytes());
    chunk.extend_from_slice(b"pHYs");
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&chunk[4..]).to_be_bytes());

    let mut out = Vec::with_capacity(png.len() + chunk.len());
    out.extend_from_slice(&png[..insert_at]);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&png[insert_at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两行两列，颜色能区分行与列，用来核对「自底向上 + BGRA」这两件事
    fn fixture() -> image::RgbaImage {
        let mut image = image::RgbaImage::new(2, 2);
        image.put_pixel(0, 0, image::Rgba([1, 2, 3, 255])); // 左上
        image.put_pixel(1, 0, image::Rgba([4, 5, 6, 128])); // 右上
        image.put_pixel(0, 1, image::Rgba([7, 8, 9, 255])); // 左下
        image.put_pixel(1, 1, image::Rgba([10, 11, 12, 255])); // 右下
        image
    }

    fn read_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn read_i32(bytes: &[u8], offset: usize) -> i32 {
        i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn utf16le_带结尾_nul() {
        // 取色的十六进制串：每字符一个小端 u16，末尾补 0,0
        assert_eq!(utf16le_with_nul("#A1"), vec![0x23, 0, 0x41, 0, 0x31, 0, 0, 0]);
        // 空串也有那个收尾 NUL
        assert_eq!(utf16le_with_nul(""), vec![0, 0]);
        // BMP 外字符按代理对编码，长度是 2 个 u16
        let emoji = utf16le_with_nul("😀");
        assert_eq!(emoji.len(), 6); // 代理对 4 字节 + 结尾 2 字节
        assert_eq!(&emoji[..4], &[0x3d, 0xd8, 0x00, 0xde]); // U+1F600 的 UTF-16LE
    }

    #[test]
    fn dibv5_头长与关键字段() {
        let (bytes, _) = build_dibs(&fixture(), 96);
        assert_eq!(bytes.len(), (DIBV5_HEADER + 16) as usize);
        assert_eq!(read_u32(&bytes, 0), 124);
        assert_eq!(read_i32(&bytes, 4), 2);
        // 正高度 = 自底向上
        assert_eq!(read_i32(&bytes, 8), 2);
        assert_eq!(read_u32(&bytes, 16), 3); // BI_BITFIELDS
        assert_eq!(read_u32(&bytes, 20), 16); // 图像数据长度
        assert_eq!(read_u32(&bytes, 40), 0x00ff_0000); // 红掩码
        assert_eq!(read_u32(&bytes, 56), 0x7352_4742); // 'sRGB'
        assert_eq!(read_u32(&bytes, 108), 4); // LCS_GM_IMAGES
    }

    #[test]
    fn dib_头长与关键字段() {
        let (_, bytes) = build_dibs(&fixture(), 96);
        assert_eq!(bytes.len(), (DIB_HEADER + 16) as usize);
        assert_eq!(read_u32(&bytes, 0), 40);
        assert_eq!(read_u32(&bytes, 16), 0); // BI_RGB
        assert_eq!(read_u32(&bytes, 20), 16);
        assert_eq!(read_i32(&bytes, 28), PELS_PER_METER_96);
    }

    #[test]
    fn 像素是自底向上的_bgra() {
        // 先写的是最后一行（左下角那个像素）：7,8,9 → B=9 G=8 R=7 A=255
        let (v5, _) = build_dibs(&fixture(), 96);
        assert_eq!(&v5[124..128], &[9, 8, 7, 255]);
        // 再是右下角：10,11,12
        assert_eq!(&v5[128..132], &[12, 11, 10, 255]);
        // 然后是上一行：左上 1,2,3（alpha 128 的那个在它后面）
        assert_eq!(&v5[132..136], &[3, 2, 1, 255]);
        assert_eq!(&v5[136..140], &[6, 5, 4, 128]);
    }

    #[test]
    fn 两种dib的像素段完全一致() {
        let (v5, dib) = build_dibs(&fixture(), 96);
        assert_eq!(&v5[124..], &dib[40..]);
    }

    #[test]
    fn dpi_按屏缩放换算() {
        assert_eq!(dpi_for_scale(1.0), 96);
        assert_eq!(dpi_for_scale(1.25), 120);
        assert_eq!(dpi_for_scale(1.5), 144);
        assert_eq!(dpi_for_scale(2.0), 192);
        // 拿不到缩放（0 / NaN / 负数）按 100% 算
        assert_eq!(dpi_for_scale(0.0), 96);
        assert_eq!(dpi_for_scale(f64::NAN), 96);
        assert_eq!(dpi_for_scale(-2.0), 96);
    }

    #[test]
    fn 像素每米按_96_这一档等比() {
        assert_eq!(pels_per_meter(96), 3780);
        assert_eq!(pels_per_meter(120), 4725);
        assert_eq!(pels_per_meter(144), 5670);
        // 两份 DIB 的头里写的是同一个值
        let (v5, dib) = build_dibs(&fixture(), 144);
        assert_eq!(read_i32(&v5, 24), 5670);
        assert_eq!(read_i32(&v5, 28), 5670);
        assert_eq!(read_i32(&dib, 24), 5670);
        assert_eq!(read_i32(&dib, 28), 5670);
    }

    #[test]
    fn crc32_与_png_规范一致() {
        // IEND 块（类型 "IEND"、无数据）的 CRC 是 0xAE426082
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
    }

    #[test]
    fn phys_块插在_ihdr_后面且自洽() {
        let png = tiny_png();
        let with = with_phys(&png, 144);
        assert_eq!(with.len(), png.len() + 21);

        let at = 33; // 签名 8 + IHDR（长度 4 + 类型 4 + 数据 13 + CRC 4）
        assert_eq!(be_u32(&with, at), 9); // 数据长度
        assert_eq!(&with[at + 4..at + 8], b"pHYs");
        assert_eq!(be_u32(&with, at + 8), 5670); // X
        assert_eq!(be_u32(&with, at + 12), 5670); // Y
        assert_eq!(with[at + 16], 1); // 单位：米
        assert_eq!(be_u32(&with, at + 17), crc32(&with[at + 4..at + 17]));
        // 原有的块原样接回去
        assert_eq!(&with[at + 21..], &png[at..]);
    }

    #[test]
    fn phys_不会被插两次() {
        let once = with_phys(&tiny_png(), 96);
        assert_eq!(with_phys(&once, 192), once);
    }

    #[test]
    fn 不是_png_就原样返回() {
        let junk = b"not a png at all";
        assert_eq!(with_phys(junk, 96), junk);
    }

    fn tiny_png() -> Vec<u8> {
        use image::ImageEncoder;
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(image.as_raw(), 2, 2, image::ExtendedColorType::Rgba8)
            .expect("测试图编码失败");
        out
    }

    fn be_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    /// 造一份 BITMAPINFOHEADER 开头的 DIB：返回头部（40 字节）+ 后面附加段（掩码 / 像素）
    fn dib_header(width: i32, height: i32, bitcount: u16, compression: u32, size_image: u32) -> Vec<u8> {
        let mut h = vec![0u8; 40];
        h[0..4].copy_from_slice(&40u32.to_le_bytes());
        h[4..8].copy_from_slice(&width.to_le_bytes());
        h[8..12].copy_from_slice(&height.to_le_bytes());
        h[12..14].copy_from_slice(&1u16.to_le_bytes());
        h[14..16].copy_from_slice(&bitcount.to_le_bytes());
        h[16..20].copy_from_slice(&compression.to_le_bytes());
        h[20..24].copy_from_slice(&size_image.to_le_bytes());
        h
    }

    #[test]
    fn dropfiles_头与路径列表() {
        let bytes = dropfiles_bytes(&[PathBuf::from(r"C:\a\b.txt"), PathBuf::from(r"D:\中文.png")]);
        assert_eq!(read_u32(&bytes, 0), 20, "pFiles 指向路径列表");
        assert_eq!(read_u32(&bytes, 16), 1, "fWide = TRUE");
        let units: Vec<u16> = bytes[20..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let s = String::from_utf16(&units).unwrap();
        assert_eq!(s, "C:\\a\\b.txt\u{0}D:\\中文.png\u{0}\u{0}");
        assert!(units.ends_with(&[0, 0]), "双 NUL 结尾");
    }

    #[test]
    fn 解_24_位自底向上_dib() {
        // 1x2：字节里第一行是底行 (1,2,3)，第二行是顶行 (4,5,6)；每行 4 字节对齐
        let mut bytes = dib_header(1, 2, 24, 0, 8);
        bytes.extend_from_slice(&[3, 2, 1, 0, 6, 5, 4, 0]);
        let (w, h, rgba) = decode_dib(&bytes).unwrap();
        assert_eq!((w, h), (1, 2));
        assert_eq!(rgba, vec![4, 5, 6, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn 解_32_位_bitfields_自顶向下_dib() {
        // 40 字节头 + 3 个掩码（红/绿/蓝），再 1 个像素；高度 -1 = 自顶向下
        let mut bytes = dib_header(1, -1, 32, 3, 4);
        bytes.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
        bytes.extend_from_slice(&0x0000_ff00u32.to_le_bytes());
        bytes.extend_from_slice(&0x0000_00ffu32.to_le_bytes());
        bytes.extend_from_slice(&0x0012_3456u32.to_le_bytes());
        let (w, h, rgba) = decode_dib(&bytes).unwrap();
        assert_eq!((w, h), (1, 1));
        assert_eq!(rgba, vec![0x12, 0x34, 0x56, 255], "没有 alpha 掩码时按不透明");
    }

    #[test]
    fn 解_dibv5_带_alpha() {
        // 124 字节头（掩码在 40..56 内），2x1；像素按 premultiplied 无关，直接取通道
        let mut bytes = dib_header(2, 1, 32, 3, 8);
        bytes.resize(124, 0);
        bytes[0..4].copy_from_slice(&124u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&0x00ff_0000u32.to_le_bytes());
        bytes[44..48].copy_from_slice(&0x0000_ff00u32.to_le_bytes());
        bytes[48..52].copy_from_slice(&0x0000_00ffu32.to_le_bytes());
        bytes[52..56].copy_from_slice(&0xff00_0000u32.to_le_bytes());
        bytes.extend_from_slice(&0x8011_2233u32.to_le_bytes());
        bytes.extend_from_slice(&0x00aa_bbccu32.to_le_bytes());
        let (w, h, rgba) = decode_dib(&bytes).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![0x11, 0x22, 0x33, 0x80, 0xaa, 0xbb, 0xcc, 0]);
    }

    #[test]
    fn 写进剪贴板的_dibv5_能原样解回来() {
        let img = fixture();
        let (v5, dib) = build_dibs(&img, 96);
        let (w, h, rgba) = decode_dib(&v5).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(rgba, img.into_raw(), "带 alpha 的 V5 往返一致");
        // CF_DIB 是 BI_RGB，不存 alpha，解回来一律不透明
        let (w, h, rgba) = decode_dib(&dib).unwrap();
        assert_eq!((w, h), (2, 2));
        let opaque: Vec<u8> = fixture()
            .into_raw()
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        assert_eq!(rgba, opaque);
    }

    #[test]
    fn dib_截断或格式不支持时报错() {
        let mut bytes = dib_header(2, 2, 24, 0, 16);
        bytes.truncate(40 + 4);
        assert!(decode_dib(&bytes).is_err(), "像素数据不够");
        let mut bad = dib_header(2, 2, 8, 0, 0);
        bad.resize(45, 0);
        assert!(decode_dib(&bad).is_err(), "8 位调色板图不支持");
        assert!(decode_dib(&[0u8; 10]).is_err());
    }
}
