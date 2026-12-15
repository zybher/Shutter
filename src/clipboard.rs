use std::ffi::c_void;

const CF_DIB: u32 = 8;
const GMEM_MOVEABLE: u32 = 0x0002;
const BI_RGB: u32 = 0;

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

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd_new_owner: isize) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, mem: isize) -> isize;
    fn CloseClipboard() -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(mem: isize) -> *mut c_void;
    fn GlobalUnlock(mem: isize) -> i32;
    fn GlobalFree(mem: isize) -> isize;
}

/// Copies a top-down BGRA8 image directly to the Windows clipboard as a standard bottom-up 32-bit `CF_DIB`.
/// Zero per-pixel swizzling needed because `CF_DIB` is natively BGRA!
pub fn copy_bgra_to_clipboard(width: u32, height: u32, bgra: &[u8]) -> bool {
    copy_dib_inner(width, height, bgra, false)
}

/// Copies a top-down RGBA8 image directly to the Windows clipboard as a standard bottom-up 32-bit `CF_DIB`.
/// Universally supported on Ctrl+V in Discord, Chrome, Slack, Word, Paint, Figma, VS Code, etc.
pub fn copy_rgba_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> bool {
    copy_dib_inner(width, height, rgba, true)
}

fn copy_dib_inner(width: u32, height: u32, src: &[u8], swap_rb: bool) -> bool {
    if width == 0 || height == 0 || src.len() < (width as usize) * (height as usize) * 4 {
        return false;
    }

    let hdr_size = std::mem::size_of::<BitmapInfoHeader>();
    let img_bytes = (width as usize) * (height as usize) * 4;
    let total_bytes = hdr_size + img_bytes;

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
        if hmem == 0 {
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            GlobalFree(hmem);
            return false;
        }

        let hdr = BitmapInfoHeader {
            bi_size: hdr_size as u32,
            bi_width: width as i32,
            bi_height: height as i32, // positive = bottom-up DIB (maximum app compatibility)
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: img_bytes as u32,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        };
        std::ptr::write(ptr as *mut BitmapInfoHeader, hdr);

        let dst_pixels = std::slice::from_raw_parts_mut(ptr.add(hdr_size), img_bytes);
        let row_bytes = (width as usize) * 4;
        for y in 0..(height as usize) {
            let src_row = &src[y * row_bytes..(y + 1) * row_bytes];
            let dst_y = (height as usize - 1) - y;
            let dst_row = &mut dst_pixels[dst_y * row_bytes..(dst_y + 1) * row_bytes];
            if swap_rb {
                for (d, s) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                    d[0] = s[2]; // B
                    d[1] = s[1]; // G
                    d[2] = s[0]; // R
                    d[3] = 255;
                }
            } else {
                dst_row.copy_from_slice(src_row);
                // Ensure opaque alpha for apps that inspect the alpha byte of 32-bit CF_DIB
                for px in dst_row.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        }

        GlobalUnlock(hmem);

        // Retry OpenClipboard briefly in case another app has it locked for a few ms.
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(0) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        if !opened {
            GlobalFree(hmem);
            return false;
        }

        EmptyClipboard();
        let res = SetClipboardData(CF_DIB, hmem);
        CloseClipboard();
        if res == 0 {
            GlobalFree(hmem);
            return false;
        }
        true
    }
}
