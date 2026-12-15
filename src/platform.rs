use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};

static PREV_FG_HWND: AtomicIsize = AtomicIsize::new(0);

pub type Hwnd = isize;
pub type Handle = isize;
pub type Hkey = isize;

const ERROR_ALREADY_EXISTS: u32 = 183;
const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;

const WS_POPUP: isize = 0x8000_0000u32 as isize;
const WS_CAPTION: isize = 0x00C0_0000;
const WS_THICKFRAME: isize = 0x0004_0000;
const WS_MINIMIZEBOX: isize = 0x0002_0000;
const WS_MAXIMIZEBOX: isize = 0x0001_0000;
const WS_SYSMENU: isize = 0x0008_0000;

const WS_EX_TOPMOST: isize = 0x0000_0008;
const WS_EX_TRANSPARENT: isize = 0x0000_0020;
const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
const WS_EX_APPWINDOW: isize = 0x0004_0000;
const WS_EX_LAYERED: isize = 0x0008_0000;

const LWA_ALPHA: u32 = 0x0000_0002;

const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
const DWMWA_CLOAK: u32 = 13;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_DONOTROUND: u32 = 1;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

const SW_SHOWNORMAL: i32 = 1;
const SW_SHOWNOACTIVATE: i32 = 4;

const HWND_TOPMOST: Hwnd = -1;
const HWND_BOTTOM: Hwnd = 1;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SWP_NOOWNERZORDER: u32 = 0x0200;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOSIZE: u32 = 0x0001;

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

const HKEY_CURRENT_USER: Hkey = 0x8000_0001u32 as isize;
const KEY_READ: u32 = 0x20019;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

#[repr(C)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[repr(C)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// FOLDERID_Pictures = {33E28130-4E1E-4676-835A-98395C3BC3BB}
const FOLDERID_PICTURES: Guid = Guid {
    data1: 0x33E2_8130,
    data2: 0x4E1E,
    data3: 0x4676,
    data4: [0x83, 0x5A, 0x98, 0x39, 0x5C, 0x3B, 0xC3, 0xBB],
};

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> Handle;
    fn GetLastError() -> u32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentThreadId() -> u32;
    fn SetProcessWorkingSetSize(process: Handle, min: usize, max: usize) -> i32;
    fn GetLocalTime(st: *mut SystemTime);
    fn K32GetProcessMemoryInfo(process: Handle, counters: *mut ProcessMemoryCounters, cb: u32) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> Hwnd;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, new_long: isize) -> isize;
    fn SetLayeredWindowAttributes(hwnd: Hwnd, cr_key: u32, b_alpha: u8, dw_flags: u32) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn AttachThreadInput(attach: u32, attach_to: u32, flag: i32) -> i32;
    fn SetFocus(hwnd: Hwnd) -> Hwnd;
    fn SetCursor(hcursor: isize) -> isize;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn EnumDisplayMonitors(
        hdc: isize,
        clip: *const Rect,
        cb: unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
        data: isize,
    ) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, val: *const c_void, cb: u32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHGetKnownFolderPath(rfid: *const Guid, flags: u32, token: Handle, path: *mut *mut u16) -> i32;
    fn ShellExecuteW(
        hwnd: Hwnd,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(key: Hkey, subkey: *const u16, opts: u32, sam: u32, out: *mut Hkey) -> i32;
    fn RegQueryValueExW(
        key: Hkey,
        name: *const u16,
        reserved: *mut u32,
        ty: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegSetValueExW(key: Hkey, name: *const u16, reserved: u32, ty: u32, data: *const u8, len: u32) -> i32;
    fn RegDeleteValueW(key: Hkey, name: *const u16) -> i32;
    fn RegCloseKey(key: Hkey) -> i32;
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ensures only a single instance of Shutter can run at any time.
/// Returns `Some(handle)` if this is the first instance (keep handle alive until exit).
pub fn ensure_single_instance() -> Option<Handle> {
    let name = to_wide("Local\\ShutterSnippingTool_SingleInstance_v1");
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if h == 0 {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return None;
        }
        Some(h)
    }
}

/// Enables Per-Monitor V2 DPI awareness so all virtual screen coordinates are true physical pixels.
pub fn enable_per_monitor_dpi() {
    unsafe {
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
        SetProcessDpiAwarenessContext(-4);
    }
}

pub fn find_window_by_title(title: &str) -> Hwnd {
    let w = to_wide(title);
    unsafe { FindWindowW(std::ptr::null(), w.as_ptr()) }
}

fn set_cloak(hwnd: Hwnd, cloak: bool) {
    if hwnd == 0 {
        return;
    }
    let val: u32 = if cloak { 1 } else { 0 };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &val as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Configures the overlay HWND once at startup: sets `WS_POPUP`, disables DWM transitions/rounding/border,
/// cloaks via `DWMWA_CLOAK = TRUE` (invisible even if `eframe` calls `set_visible(true)`!), and pre-sizes
/// to the full virtual desktop so the GL swapchain is warm before the first PrintScreen.
pub fn configure_overlay_window(hwnd: Hwnd) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let disable_transitions: u32 = 1;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disable_transitions as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let corner_pref: u32 = DWMWCP_DONOTROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let no_border: u32 = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        // Cloak FIRST so the window is 100% invisible to DWM before any resize or frame
        set_cloak(hwnd, true);

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let clean_style = (style & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU))
            | WS_POPUP;
        SetWindowLongPtrW(hwnd, GWL_STYLE, clean_style);

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (ex | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT) & !WS_EX_APPWINDOW,
        );
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw > 0 && vh > 0 {
            SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                vx,
                vy,
                vw,
                vh,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

/// Sets the overlay window's layered opacity.
pub fn set_window_alpha(hwnd: Hwnd, alpha: u8) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
    }
}

/// Keeps the window shown (so `eframe` sleeps cleanly at 0% CPU and never needs `SW_RESTORE`)
/// while cloaking it via `DWMWA_CLOAK = TRUE` + `WS_EX_TRANSPARENT` (100% invisible & click-through).
pub fn hide_to_tray(hwnd: Hwnd) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        set_cloak(hwnd, true);
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (ex | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT) & !(WS_EX_APPWINDOW | WS_EX_TOPMOST),
        );
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        // Cleanly hand focus back to the exact window that was active before PrintScreen
        let prev = PREV_FG_HWND.swap(0, Ordering::Relaxed);
        if prev != 0 && prev != hwnd {
            SetForegroundWindow(prev);
        }
    }
}

/// Prepares the already-shown cloaked overlay at `(x, y, w, h)` on `HWND_TOPMOST` while still
/// cloaked (`DWMWA_CLOAK = TRUE`), skipping `SW_RESTORE` completely!
pub fn prepare_overlay_hidden(hwnd: Hwnd, x: i32, y: i32, w: i32, h: i32) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        set_cloak(hwnd, true);
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (ex | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED) & !(WS_EX_APPWINDOW | WS_EX_TRANSPARENT),
        );
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            h,
            SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// Atomically uncloaks the already-painted overlay window and grabs keyboard focus.
pub fn reveal_overlay(hwnd: Hwnd) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        set_cloak(hwnd, false);

        // Reliably grab keyboard focus so Esc cancels immediately, saving previous foreground window.
        let fg = GetForegroundWindow();
        if fg != 0 && fg != hwnd {
            PREV_FG_HWND.store(fg, Ordering::Relaxed);
            let fg_tid = GetWindowThreadProcessId(fg, std::ptr::null_mut());
            let target_tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
            let my_tid = GetCurrentThreadId();
            if fg_tid != 0 && fg_tid != my_tid {
                AttachThreadInput(fg_tid, my_tid, 1);
            }
            if target_tid != 0 && target_tid != my_tid {
                AttachThreadInput(target_tid, my_tid, 1);
            }
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            if target_tid != 0 && target_tid != my_tid {
                AttachThreadInput(target_tid, my_tid, 0);
            }
            if fg_tid != 0 && fg_tid != my_tid {
                AttachThreadInput(fg_tid, my_tid, 0);
            }
        }
        // Immediately hide the OS cursor so it never lingers before the first mouse move.
        SetCursor(0);
    }
}

/// Returns unused pages (shader compiler, font atlas, capture buffers) to Windows.
pub fn trim_working_set() {
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Current process working set in megabytes (for F3 stats overlay).
pub fn working_set_mb() -> f32 {
    unsafe {
        let mut pmc: ProcessMemoryCounters = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            pmc.working_set_size as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

pub fn cursor_pos() -> (i32, i32) {
    let mut pt = Point { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

pub fn monitor_rects() -> Vec<Rect> {
    unsafe extern "system" fn cb(_hmon: isize, _hdc: isize, rect: *mut Rect, data: isize) -> i32 {
        let out = &mut *(data as *mut Vec<Rect>);
        out.push(*rect);
        1
    }
    let mut rects = Vec::new();
    unsafe {
        EnumDisplayMonitors(0, std::ptr::null(), cb, (&mut rects as *mut Vec<Rect>) as isize);
    }
    rects
}

/// Returns `(year, month, day, hour, minute, second)` in local time.
pub fn local_timestamp() -> (u16, u16, u16, u16, u16, u16) {
    unsafe {
        let mut st: SystemTime = std::mem::zeroed();
        GetLocalTime(&mut st);
        (st.year, st.month, st.day, st.hour, st.minute, st.second)
    }
}

/// Matches Windows Snipping Tool's default folder: `Pictures\Screenshots`.
pub fn screenshots_dir() -> PathBuf {
    let mut pictures: Option<PathBuf> = None;
    unsafe {
        let mut ptr: *mut u16 = std::ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_PICTURES, 0, 0, &mut ptr) == 0 && !ptr.is_null() {
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            pictures = Some(PathBuf::from(String::from_utf16_lossy(slice)));
            CoTaskMemFree(ptr as *mut c_void);
        }
    }
    let base = pictures.unwrap_or_else(|| {
        std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Pictures"))
            .unwrap_or_else(|| PathBuf::from("."))
    });
    base.join("Screenshots")
}

pub fn open_screenshots_folder() {
    let dir = screenshots_dir();
    let _ = std::fs::create_dir_all(&dir);
    let op = to_wide("open");
    let path = to_wide(&dir.to_string_lossy());
    unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VAL: &str = "Shutter";

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide(RUN_KEY);
    let val = to_wide(RUN_VAL);
    unsafe {
        let mut hkey: Hkey = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let ok = RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        ) == 0;
        RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart(enabled: bool) {
    let subkey = to_wide(RUN_KEY);
    let val = to_wide(RUN_VAL);
    unsafe {
        let mut hkey: Hkey = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) != 0 {
            return;
        }
        if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.to_string_lossy());
                let wide = to_wide(&cmd);
                let byte_len = (wide.len() * 2) as u32;
                RegSetValueExW(hkey, val.as_ptr(), 0, REG_SZ, wide.as_ptr() as *const u8, byte_len);
            }
        } else {
            RegDeleteValueW(hkey, val.as_ptr());
        }
        RegCloseKey(hkey);
    }
}

const KBD_KEY: &str = "Control Panel\\Keyboard";
const PRTSC_SNIP_VAL: &str = "PrintScreenKeyForSnippingEnabled";

/// Returns true if Windows' built-in "Use the Print screen key to open screen capture" is disabled (0).
pub fn is_windows_snipping_prtsc_disabled() -> bool {
    let subkey = to_wide(KBD_KEY);
    let val = to_wide(PRTSC_SNIP_VAL);
    unsafe {
        let mut hkey: Hkey = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut ty: u32 = 0;
        let mut data: u32 = 1;
        let mut len: u32 = 4;
        let ok = RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            &mut data as *mut u32 as *mut u8,
            &mut len,
        ) == 0;
        RegCloseKey(hkey);
        ok && data == 0
    }
}

/// Sets Windows' "Use the Print screen key to open screen capture" setting (`disabled = true` sets 0,
/// `disabled = false` restores 1). Completely reversible from the tray menu.
pub fn set_windows_snipping_prtsc_disabled(disabled: bool) {
    let subkey = to_wide(KBD_KEY);
    let val = to_wide(PRTSC_SNIP_VAL);
    let dword: u32 = if disabled { 0 } else { 1 };
    unsafe {
        let mut hkey: Hkey = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) != 0 {
            return;
        }
        RegSetValueExW(
            hkey,
            val.as_ptr(),
            0,
            REG_DWORD,
            &dword as *const u32 as *const u8,
            4,
        );
        RegCloseKey(hkey);
    }
}
