use std::ffi::c_void;
use std::time::Instant;

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

const SRCCOPY: u32 = 0x00CC_0020;
const CAPTUREBLT: u32 = 0x4000_0000;
const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[link(name = "user32")]
extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn DeleteDC(hdc: isize) -> i32;
    fn CreateDIBSection(
        hdc: isize,
        pbmi: *const BitmapInfo,
        usage: u32,
        ppv_bits: *mut *mut c_void,
        h_section: isize,
        offset: u32,
    ) -> isize;
    fn SelectObject(hdc: isize, h: isize) -> isize;
    fn DeleteObject(ho: isize) -> i32;
    fn BitBlt(
        hdc_dest: isize,
        x_dest: i32,
        y_dest: i32,
        w: i32,
        h: i32,
        hdc_src: isize,
        x_src: i32,
        y_src: i32,
        rop: u32,
    ) -> i32;
}

pub struct CapturedDesktop {
    pub vx: i32,
    pub vy: i32,
    pub width: u32,
    pub height: u32,
    /// Top-down tightly packed RGBA8 pixels (ready for egui texture & PNG saving).
    pub rgba: Vec<u8>,
    /// Capture + conversion time in milliseconds.
    pub capture_ms: f32,
}

/// Captures the entire multi-monitor virtual desktop in physical pixels (without recording bench stats).
pub fn capture_virtual_screen_raw() -> Option<CapturedDesktop> {
    capture_virtual_screen_inner(false)
}

/// Captures the entire multi-monitor virtual desktop in physical pixels.
pub fn capture_virtual_screen() -> Option<CapturedDesktop> {
    capture_virtual_screen_inner(true)
}

fn capture_virtual_screen_inner(record_bench: bool) -> Option<CapturedDesktop> {
    let t0 = Instant::now();
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return None;
        }

        let hdc_screen = GetDC(0);
        if hdc_screen == 0 {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem == 0 {
            ReleaseDC(0, hdc_screen);
            return None;
        }

        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: vw,
                bi_height: -vh, // negative = top-down DIB
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0],
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        if hbm == 0 || bits.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(0, hdc_screen);
            return None;
        }

        let old = SelectObject(hdc_mem, hbm);
        let t_blt = Instant::now();
        let ok = BitBlt(hdc_mem, 0, 0, vw, vh, hdc_screen, vx, vy, SRCCOPY | CAPTUREBLT);
        let bitblt_ms = t_blt.elapsed().as_secs_f32() * 1000.0;

        let t_swiz = Instant::now();
        let byte_len = (vw as usize) * (vh as usize) * 4;
        let mut rgba = vec![0u8; byte_len];

        if ok != 0 {
            let src = std::slice::from_raw_parts(bits as *const u8, byte_len);
            // Fast BGRA -> RGBA conversion (force alpha = 255 for opaque desktop pixels)
            for (dst_px, src_px) in rgba.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            }
        }
        let swizzle_ms = t_swiz.elapsed().as_secs_f32() * 1000.0;

        SelectObject(hdc_mem, old);
        DeleteObject(hbm);
        DeleteDC(hdc_mem);
        ReleaseDC(0, hdc_screen);

        if ok == 0 {
            return None;
        }

        let total_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if record_bench {
            crate::bench::record_capture(bitblt_ms, swizzle_ms, total_ms);
        }

        Some(CapturedDesktop {
            vx,
            vy,
            width: vw as u32,
            height: vh as u32,
            rgba,
            capture_ms: total_ms,
        })
    }
}

/// Crops an RGBA8 buffer to `[x0..x1, y0..y1]`. Returns `(crop_w, crop_h, rgba)`.
pub fn crop_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let x0 = x0.min(src_w);
    let y0 = y0.min(src_h);
    let x1 = x1.min(src_w);
    let y1 = y1.min(src_h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    let x_off = (x0 as usize) * 4;
    for row in 0..(ch as usize) {
        let s_start = (y0 as usize + row) * src_stride + x_off;
        let d_start = row * dst_stride;
        out[d_start..d_start + dst_stride].copy_from_slice(&src[s_start..s_start + dst_stride]);
    }
    Some((cw, ch, out))
}
