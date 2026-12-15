use eframe::egui;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;

use crate::capture::{self, CapturedDesktop};
use crate::dxgi_capture::{self, DxgiCaptureResult};
use crate::platform::{self, Hwnd, Point};
use crate::vignette_gl;

pub enum AppEvent {
    CapturedGpu {
        frame: DxgiCaptureResult,
        cursor: (i32, i32),
    },
    CapturedCpu {
        desktop: CapturedDesktop,
        monitors: Vec<platform::Rect>,
        cursor: (i32, i32),
    },
    Cancel,
    Quit,
}

const WH_KEYBOARD_LL: i32 = 13;
const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
const WM_SYSKEYDOWN: usize = 0x0104;
const WM_SYSKEYUP: usize = 0x0105;

const VK_ESCAPE: u32 = 0x1B;
const VK_SNAPSHOT: u32 = 0x2C;

const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_COMMAND: u32 = 0x0111;
const WM_USER: u32 = 0x0400;
const WM_TRAYICON: u32 = WM_USER + 1;
const WM_TRIGGER_CAPTURE: u32 = WM_USER + 2;

const WM_LBUTTONUP: isize = 0x0202;
const WM_RBUTTONUP: isize = 0x0205;

const NIM_ADD: u32 = 0x0000_0000;
const NIM_DELETE: u32 = 0x0000_0002;
const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;

const MF_STRING: u32 = 0x0000_0000;
const MF_CHECKED: u32 = 0x0000_0008;
const MF_SEPARATOR: u32 = 0x0000_0800;
const TPM_RIGHTBUTTON: u32 = 0x0002;
const TPM_BOTTOMALIGN: u32 = 0x0020;

const ID_CAPTURE: usize = 1001;
const ID_OPEN_FOLDER: usize = 1002;
const ID_AUTOSTART: usize = 1003;
const ID_DISABLE_SNIP_PRTSC: usize = 1004;
const ID_QUIT: usize = 1005;

const TRAY_UID: u32 = 1;

static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static FORCE_BITBLT: AtomicBool = AtomicBool::new(false);
static LAST_TRIGGER_MS: AtomicU64 = AtomicU64::new(0);

pub fn set_force_bitblt(force: bool) {
    FORCE_BITBLT.store(force, Ordering::Relaxed);
}
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

static EVENT_TX: OnceLock<Sender<AppEvent>> = OnceLock::new();
static CAPTURE_TX: OnceLock<Sender<u64>> = OnceLock::new();
static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();

pub fn set_overlay_hwnd(hwnd: Hwnd) {
    OVERLAY_HWND.store(hwnd, Ordering::Relaxed);
}

pub fn set_overlay_active(active: bool) {
    OVERLAY_ACTIVE.store(active, Ordering::Release);
    crate::bench::set_overlay_active(active);
}

pub fn is_overlay_active() -> bool {
    OVERLAY_ACTIVE.load(Ordering::Acquire)
}

pub fn request_shutdown() {
    let hwnd = TRAY_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_DESTROY, 0, 0);
        }
    }
}

#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
struct WndClassW {
    style: u32,
    lpfn_wnd_proc: unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    hbr_background: isize,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: Hwnd,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: isize,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: [u8; 16],
    h_balloon_icon: isize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetTickCount64() -> u64;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        instance: isize,
        param: *const c_void,
    ) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn LoadIconW(instance: isize, name: *const u16) -> isize;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(hmenu: isize, flags: u32, id: usize, item: *const u16) -> i32;
    fn TrackPopupMenu(hmenu: isize, flags: u32, x: i32, y: i32, reserved: i32, hwnd: Hwnd, rect: *const c_void) -> i32;
    fn DestroyMenu(hmenu: isize) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: unsafe extern "system" fn(i32, usize, isize) -> isize,
        hmod: isize,
        thread_id: u32,
    ) -> isize;
    fn UnhookWindowsHookEx(hhk: isize) -> i32;
    fn CallNextHookEx(hhk: isize, code: i32, w: usize, l: isize) -> isize;
}

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(message: u32, data: *mut NotifyIconDataW) -> i32;
}

fn wake_ui() {
    if let Some(ctx) = EGUI_CTX.get() {
        ctx.request_repaint();
    }
}

fn request_capture(delay_ms: u64) {
    if OVERLAY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let now_ms = unsafe { GetTickCount64() };
    let prev = LAST_TRIGGER_MS.load(Ordering::Acquire);
    if now_ms.saturating_sub(prev) < 250 {
        return;
    }
    LAST_TRIGGER_MS.store(now_ms, Ordering::Release);
    crate::bench::mark_trigger();
    if let Some(tx) = CAPTURE_TX.get() {
        let _ = tx.send(delay_ms);
    }
}

fn trigger_capture_now() {
    if OVERLAY_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::bench::mark_worker_start();
    let cursor = platform::cursor_pos();

    // Zero-copy DXGI Desktop Duplication + WGL_NV_DX_interop2 path (~0.5 ms, 0 MB CPU RAM)
    if !FORCE_BITBLT.load(Ordering::Relaxed) && vignette_gl::supports_dx_interop() {
        if let Some(frame) = dxgi_capture::capture_gpu() {
            let (vx, vy, vw, vh) = (frame.vx, frame.vy, frame.width as i32, frame.height as i32);
            let overlay = OVERLAY_HWND.load(Ordering::Relaxed);
            if overlay != 0 {
                let t_prep = std::time::Instant::now();
                platform::prepare_overlay_hidden(overlay, vx, vy, vw, vh);
                crate::bench::mark_prepare_done(t_prep.elapsed().as_secs_f32() * 1000.0);
            }
            if let Some(tx) = EVENT_TX.get() {
                let _ = tx.send(AppEvent::CapturedGpu { frame, cursor });
            }
            wake_ui();
            return;
        }
    }

    // Fallback: GDI BitBlt path
    let Some(desktop) = capture::capture_virtual_screen() else {
        OVERLAY_ACTIVE.store(false, Ordering::Release);
        return;
    };
    let monitors = platform::monitor_rects();
    let (vx, vy, vw, vh) = (desktop.vx, desktop.vy, desktop.width as i32, desktop.height as i32);

    let overlay = OVERLAY_HWND.load(Ordering::Relaxed);
    if overlay != 0 {
        let t_prep = std::time::Instant::now();
        platform::prepare_overlay_hidden(overlay, vx, vy, vw, vh);
        crate::bench::mark_prepare_done(t_prep.elapsed().as_secs_f32() * 1000.0);
    }
    if let Some(tx) = EVENT_TX.get() {
        let _ = tx.send(AppEvent::CapturedCpu {
            desktop,
            monitors,
            cursor,
        });
    }
    wake_ui();
}

unsafe extern "system" fn low_level_keyboard_proc(code: i32, w_param: usize, l_param: isize) -> isize {
    if code >= 0 {
        let kb = &*(l_param as *const KbdLlHookStruct);
        if kb.vk_code == VK_SNAPSHOT {
            match w_param {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    // Do NOT latch on WM_KEYUP: on Fn+P keyboards, releasing Fn before P
                    // emits P-up instead of PrtSc-up, which would jam a key-up latch.
                    // Time-based debounce + OVERLAY_ACTIVE handles auto-repeat cleanly.
                    request_capture(0);
                    return 1;
                }
                WM_KEYUP | WM_SYSKEYUP => {
                    return 1;
                }
                _ => {}
            }
        } else if kb.vk_code == VK_ESCAPE
            && (w_param == WM_KEYDOWN || w_param == WM_SYSKEYDOWN)
            && OVERLAY_ACTIVE.load(Ordering::Acquire)
        {
            if let Some(tx) = EVENT_TX.get() {
                let _ = tx.send(AppEvent::Cancel);
            }
            wake_ui();
            return 1;
        }
    }
    CallNextHookEx(0, code, w_param, l_param)
}

fn add_tray_icon(hwnd: Hwnd, hinst: isize) {
    unsafe {
        // winresource embeds the main icon at resource ID 1
        let mut hicon = LoadIconW(hinst, 1usize as *const u16);
        if hicon == 0 {
            // Fallback to IDI_APPLICATION (32512)
            hicon = LoadIconW(0, 32512usize as *const u16);
        }

        let mut nid: NotifyIconDataW = std::mem::zeroed();
        nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
        nid.hwnd = hwnd;
        nid.u_id = TRAY_UID;
        nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.u_callback_message = WM_TRAYICON;
        nid.h_icon = hicon;

        let tip = "Shutter — Press PrtSc (Fn+P) to capture";
        for (dst, src) in nid.sz_tip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        Shell_NotifyIconW(NIM_ADD, &mut nid);
    }
}

fn remove_tray_icon(hwnd: Hwnd) {
    unsafe {
        let mut nid: NotifyIconDataW = std::mem::zeroed();
        nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
        nid.hwnd = hwnd;
        nid.u_id = TRAY_UID;
        Shell_NotifyIconW(NIM_DELETE, &mut nid);
    }
}

fn show_tray_menu(hwnd: Hwnd) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        let capture_lbl = platform::to_wide("Capture Now (PrtSc)");
        let folder_lbl = platform::to_wide("Open Screenshots Folder");
        let autostart_lbl = platform::to_wide("Start with Windows");
        let snip_lbl = platform::to_wide("Disable Windows Snipping Tool PrtSc");
        let quit_lbl = platform::to_wide("Quit Shutter");

        let auto_flags = if platform::is_autostart_enabled() {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        let snip_flags = if platform::is_windows_snipping_prtsc_disabled() {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };

        AppendMenuW(menu, MF_STRING, ID_CAPTURE, capture_lbl.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_OPEN_FOLDER, folder_lbl.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, auto_flags, ID_AUTOSTART, autostart_lbl.as_ptr());
        AppendMenuW(menu, snip_flags, ID_DISABLE_SNIP_PRTSC, snip_lbl.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit_lbl.as_ptr());

        let (cx, cy) = platform::cursor_pos();
        SetForegroundWindow(hwnd);
        TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, cx, cy, 0, hwnd, std::ptr::null());
        DestroyMenu(menu);
    }
}

unsafe extern "system" fn tray_wnd_proc(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> isize {
    let tb_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb_msg != 0 && msg == tb_msg {
        let hinst = GetModuleHandleW(std::ptr::null());
        add_tray_icon(hwnd, hinst);
        return 0;
    }

    match msg {
        WM_TRIGGER_CAPTURE => {
            request_capture(0);
            0
        }
        WM_TRAYICON => {
            match l_param {
                WM_LBUTTONUP => {
                    request_capture(0);
                }
                WM_RBUTTONUP => {
                    show_tray_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            match w_param & 0xFFFF {
                ID_CAPTURE => {
                    // Brief pause so the tray menu finishes closing before we capture the desktop.
                    request_capture(80);
                }
                ID_OPEN_FOLDER => {
                    platform::open_screenshots_folder();
                }
                ID_AUTOSTART => {
                    let next = !platform::is_autostart_enabled();
                    platform::set_autostart(next);
                }
                ID_DISABLE_SNIP_PRTSC => {
                    let next = !platform::is_windows_snipping_prtsc_disabled();
                    platform::set_windows_snipping_prtsc_disabled(next);
                }
                ID_QUIT => {
                    crate::bench::flush_report();
                    remove_tray_icon(hwnd);
                    if let Some(tx) = EVENT_TX.get() {
                        let _ = tx.send(AppEvent::Quit);
                    }
                    let overlay = OVERLAY_HWND.load(Ordering::Relaxed);
                    if overlay != 0 {
                        PostMessageW(overlay, WM_CLOSE, 0, 0);
                    }
                    wake_ui();
                    PostQuitMessage(0);
                    // Guarantee process exits cleanly even if winit ignores WM_CLOSE while hidden
                    std::thread::spawn(|| {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        std::process::exit(0);
                    });
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

/// Spawns the dedicated Win32 thread hosting the global Print Screen hook and system tray icon,
/// plus a dedicated capture worker so the keyboard hook never blocks on BitBlt or window positioning.
pub fn spawn(tx: Sender<AppEvent>, ctx: egui::Context) {
    let _ = EVENT_TX.set(tx);
    let _ = EGUI_CTX.set(ctx);

    let (cap_tx, cap_rx) = mpsc::channel::<u64>();
    let _ = CAPTURE_TX.set(cap_tx);
    std::thread::Builder::new()
        .name("shutter-capture".into())
        .spawn(move || {
            while let Ok(delay_ms) = cap_rx.recv() {
                if delay_ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
                trigger_capture_now();
            }
        })
        .expect("spawn capture worker");

    std::thread::Builder::new()
        .name("shutter-tray-hook".into())
        .spawn(|| unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = platform::to_wide("ShutterTrayWindowClass");
            let tb_name = platform::to_wide("TaskbarCreated");
            TASKBAR_CREATED_MSG.store(RegisterWindowMessageW(tb_name.as_ptr()), Ordering::Relaxed);

            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: tray_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: 0,
                h_cursor: 0,
                hbr_background: 0,
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let title = platform::to_wide("ShutterTray");
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                hinst,
                std::ptr::null(),
            );
            TRAY_HWND.store(hwnd, Ordering::Relaxed);
            add_tray_icon(hwnd, hinst);

            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, low_level_keyboard_proc, hinst, 0);

            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if hook != 0 {
                UnhookWindowsHookEx(hook);
            }
            remove_tray_icon(hwnd);
        })
        .expect("spawn tray/hook thread");
}
