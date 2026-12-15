//! Opt-in benchmark & telemetry logger (`--bench <label>` / `--bench-auto <label>`).
//! Zero overhead when disabled (single `AtomicBool` check).
//! Uses the exact same Windows PDH `\GPU Engine` / `\GPU Process Memory` counters as Purgeon,
//! `GetProcessTimes` for CPU%, `K32GetProcessMemoryInfo` for RAM, and `Instant` for stage latencies.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::platform;

static ENABLED: AtomicBool = AtomicBool::new(false);
static ACTIVE_OVERLAY: AtomicBool = AtomicBool::new(false);

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_overlay_active(active: bool) {
    ACTIVE_OVERLAY.store(active, Ordering::Relaxed);
}

#[derive(Default)]
struct BenchData {
    label: String,
    log_path: PathBuf,
    // Per-capture stage timings (ms)
    bitblt_ms: Vec<f32>,
    swizzle_ms: Vec<f32>,
    capture_total_ms: Vec<f32>,
    upload_ms: Vec<f32>,
    hotkey_to_reveal_ms: Vec<f32>,
    crop_ms: Vec<f32>,
    clipboard_ms: Vec<f32>,
    release_to_clipboard_ms: Vec<f32>,
    png_save_ms: Vec<f32>,
    // Frame timings during active overlay
    frame_ms: Vec<f32>,
    // Telemetry samples
    active_cpu_samples: Vec<f32>,
    active_gpu_samples: Vec<f32>,
    active_ram_samples: Vec<f32>,
    active_vram_ded_samples: Vec<f32>,
    idle_cpu_samples: Vec<f32>,
    idle_gpu_samples: Vec<f32>,
    idle_ram_samples: Vec<f32>,
    // In-flight capture timestamp
    last_trigger_at: Option<Instant>,
    // Raw event lines
    events: Vec<String>,
}

static STATE: OnceLock<Mutex<BenchData>> = OnceLock::new();

fn state() -> &'static Mutex<BenchData> {
    STATE.get_or_init(|| Mutex::new(BenchData::default()))
}

// ---------------------------------------------------------------- Win32 PDH + CPU% FFI

#[repr(C)]
struct PdhItem {
    name: *const u16,
    status: u32,
    value: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FileTime {
    low: u32,
    high: u32,
}

impl FileTime {
    fn as_u64(self) -> u64 {
        ((self.high as u64) << 32) | (self.low as u64)
    }
}

const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_FMT_DOUBLE: u32 = 0x200;
const PDH_FMT_LARGE: u32 = 0x400;
const PDH_FMT_NOCAP100: u32 = 0x8000;

#[link(name = "pdh")]
extern "system" {
    fn PdhOpenQueryW(src: *const u16, user: usize, q: *mut isize) -> u32;
    fn PdhAddEnglishCounterW(q: isize, path: *const u16, user: usize, c: *mut isize) -> u32;
    fn PdhCollectQueryData(q: isize) -> u32;
    fn PdhGetFormattedCounterArrayW(c: isize, fmt: u32, size: *mut u32, count: *mut u32, items: *mut PdhItem) -> u32;
    fn PdhCloseQuery(q: isize) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetCurrentProcessId() -> u32;
    fn GetProcessTimes(p: isize, c: *mut FileTime, e: *mut FileTime, k: *mut FileTime, u: *mut FileTime) -> i32;
    fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
}

struct PdhGpu {
    q: isize,
    eng: isize,
    ded: isize,
    buf: Vec<u8>,
}

impl PdhGpu {
    fn new(pid: u32) -> Option<Self> {
        unsafe {
            let mut q = 0isize;
            if PdhOpenQueryW(std::ptr::null(), 0, &mut q) != 0 {
                return None;
            }
            let eng_path = platform::to_wide(&format!(r"\GPU Engine(pid_{pid}_*)\Utilization Percentage"));
            let ded_path = platform::to_wide(&format!(r"\GPU Process Memory(pid_{pid}_*)\Dedicated Usage"));
            let mut eng = 0isize;
            let mut ded = 0isize;
            let _ = PdhAddEnglishCounterW(q, eng_path.as_ptr(), 0, &mut eng);
            let _ = PdhAddEnglishCounterW(q, ded_path.as_ptr(), 0, &mut ded);
            PdhCollectQueryData(q);
            Some(Self {
                q,
                eng,
                ded,
                buf: Vec::new(),
            })
        }
    }

    fn read_values(&mut self, c: isize, large: bool) -> Vec<f64> {
        if c == 0 {
            return Vec::new();
        }
        let fmt = if large { PDH_FMT_LARGE } else { PDH_FMT_DOUBLE | PDH_FMT_NOCAP100 };
        for _ in 0..4 {
            let (mut size, mut count) = (self.buf.len() as u32, 0u32);
            let r = unsafe {
                PdhGetFormattedCounterArrayW(c, fmt, &mut size, &mut count, self.buf.as_mut_ptr() as *mut PdhItem)
            };
            if r == PDH_MORE_DATA || (r == 0 && self.buf.is_empty() && count > 0) {
                self.buf.resize(size as usize + 2048, 0);
                continue;
            }
            if r != 0 {
                return Vec::new();
            }
            let items = unsafe { std::slice::from_raw_parts(self.buf.as_ptr() as *const PdhItem, count as usize) };
            return items
                .iter()
                .filter(|it| it.status <= 1)
                .map(|it| if large { it.value.to_bits() as i64 as f64 } else { it.value })
                .collect();
        }
        Vec::new()
    }

    fn sample(&mut self) -> (f32, f32) {
        unsafe { PdhCollectQueryData(self.q) };
        let max_eng = self
            .read_values(self.eng, false)
            .into_iter()
            .fold(0.0f64, f64::max)
            .min(100.0) as f32;
        let sum_ded_mb = self.read_values(self.ded, true).into_iter().sum::<f64>() as f32 / (1024.0 * 1024.0);
        (max_eng, sum_ded_mb)
    }
}

impl Drop for PdhGpu {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.q) };
    }
}

fn read_cpu_ticks() -> (u64, u64) {
    unsafe {
        let (mut c, mut e, mut pk, mut pu) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        let (mut si, mut sk, mut su) = (FileTime::default(), FileTime::default(), FileTime::default());
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut pk, &mut pu);
        GetSystemTimes(&mut si, &mut sk, &mut su);
        (pk.as_u64() + pu.as_u64(), sk.as_u64() + su.as_u64())
    }
}

// ---------------------------------------------------------------- public API

pub fn init(label: &str) {
    ENABLED.store(true, Ordering::Relaxed);
    let log_path = PathBuf::from(format!("bench_{label}.log"));
    {
        let mut d = state().lock().unwrap();
        d.label = label.to_string();
        d.log_path = log_path;
    }

    // Spawn 200ms telemetry sampler thread (only in --bench mode)
    std::thread::Builder::new()
        .name("shutter-bench-sampler".into())
        .spawn(|| {
            let pid = unsafe { GetCurrentProcessId() };
            let mut gpu = PdhGpu::new(pid);
            let (mut prev_proc, mut prev_sys) = read_cpu_ticks();
            loop {
                std::thread::sleep(Duration::from_millis(200));
                if !ENABLED.load(Ordering::Relaxed) {
                    break;
                }
                let (cur_proc, cur_sys) = read_cpu_ticks();
                let dp = cur_proc.saturating_sub(prev_proc) as f64;
                let ds = cur_sys.saturating_sub(prev_sys).max(1) as f64;
                prev_proc = cur_proc;
                prev_sys = cur_sys;
                let cpu_pct = (dp / ds * 100.0) as f32;
                let (gpu_pct, vram_ded_mb) = gpu.as_mut().map(|g| g.sample()).unwrap_or((0.0, 0.0));
                let ram_mb = platform::working_set_mb();
                let is_active = ACTIVE_OVERLAY.load(Ordering::Relaxed);

                let mut d = state().lock().unwrap();
                if is_active {
                    d.active_cpu_samples.push(cpu_pct);
                    d.active_gpu_samples.push(gpu_pct);
                    d.active_ram_samples.push(ram_mb);
                    d.active_vram_ded_samples.push(vram_ded_mb);
                } else {
                    d.idle_cpu_samples.push(cpu_pct);
                    d.idle_gpu_samples.push(gpu_pct);
                    d.idle_ram_samples.push(ram_mb);
                }
            }
        })
        .expect("spawn bench sampler");
}

pub fn mark_trigger() {
    if !is_enabled() {
        return;
    }
    state().lock().unwrap().last_trigger_at = Some(Instant::now());
}

pub fn record_capture(bitblt_ms: f32, swizzle_ms: f32, total_ms: f32) {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.bitblt_ms.push(bitblt_ms);
    d.swizzle_ms.push(swizzle_ms);
    d.capture_total_ms.push(total_ms);
}

pub fn record_upload(upload_ms: f32) {
    if !is_enabled() {
        return;
    }
    state().lock().unwrap().upload_ms.push(upload_ms);
}

pub fn mark_revealed() {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    if let Some(t0) = d.last_trigger_at.take() {
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        d.hotkey_to_reveal_ms.push(ms);
        d.events.push(format!("reveal: {ms:.2} ms"));
    }
}

pub fn record_frame(dt_ms: f32) {
    if !is_enabled() {
        return;
    }
    state().lock().unwrap().frame_ms.push(dt_ms);
}

pub fn record_commit(crop_ms: f32, clip_ms: f32, total_ms: f32) {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.crop_ms.push(crop_ms);
    d.clipboard_ms.push(clip_ms);
    d.release_to_clipboard_ms.push(total_ms);
    d.events.push(format!(
        "commit: crop={crop_ms:.2}ms clip={clip_ms:.2}ms total={total_ms:.2}ms"
    ));
}

pub fn record_png_save(ms: f32) {
    if !is_enabled() {
        return;
    }
    state().lock().unwrap().png_save_ms.push(ms);
}

fn stats(v: &[f32]) -> (f32, f32, f32, f32) {
    if v.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean = s.iter().sum::<f32>() / s.len() as f32;
    let p50 = s[s.len() / 2];
    let p95 = s[((s.len() as f32 * 0.95) as usize).min(s.len() - 1)];
    let max = *s.last().unwrap();
    (mean, p50, p95, max)
}

pub fn flush_report() {
    if !is_enabled() {
        return;
    }
    ENABLED.store(false, Ordering::Relaxed);
    let d = state().lock().unwrap();
    let mut out = String::new();
    out.push_str(&format!("=== SHUTTER BENCHMARK: {} ===\n", d.label));

    let fmt_row = |name: &str, v: &[f32], unit: &str| -> String {
        let (mean, p50, p95, max) = stats(v);
        format!(
            "{name:<28} n={:<4} mean={mean:6.2}{unit}  p50={p50:6.2}{unit}  p95={p95:6.2}{unit}  max={max:6.2}{unit}\n",
            v.len()
        )
    };

    out.push_str(&fmt_row("bitblt_ms", &d.bitblt_ms, "ms"));
    out.push_str(&fmt_row("swizzle_ms", &d.swizzle_ms, "ms"));
    out.push_str(&fmt_row("capture_total_ms", &d.capture_total_ms, "ms"));
    out.push_str(&fmt_row("tex_upload_ms", &d.upload_ms, "ms"));
    out.push_str(&fmt_row("hotkey_to_reveal_ms", &d.hotkey_to_reveal_ms, "ms"));
    out.push_str(&fmt_row("crop_ms", &d.crop_ms, "ms"));
    out.push_str(&fmt_row("clipboard_ms", &d.clipboard_ms, "ms"));
    out.push_str(&fmt_row("release_to_clipboard_ms", &d.release_to_clipboard_ms, "ms"));
    out.push_str(&fmt_row("png_save_ms", &d.png_save_ms, "ms"));
    out.push_str(&fmt_row("active_frame_ms", &d.frame_ms, "ms"));
    out.push_str(&fmt_row("active_cpu_pct", &d.active_cpu_samples, "%"));
    out.push_str(&fmt_row("active_gpu_pct", &d.active_gpu_samples, "%"));
    out.push_str(&fmt_row("active_ram_ws_mb", &d.active_ram_samples, "MB"));
    out.push_str(&fmt_row("active_vram_ded_mb", &d.active_vram_ded_samples, "MB"));
    out.push_str(&fmt_row("idle_cpu_pct", &d.idle_cpu_samples, "%"));
    out.push_str(&fmt_row("idle_gpu_pct", &d.idle_gpu_samples, "%"));
    out.push_str(&fmt_row("idle_ram_ws_mb", &d.idle_ram_samples, "MB"));

    if let Ok(mut f) = OpenOptions::new().create(true).write(true).truncate(true).open(&d.log_path) {
        let _ = f.write_all(out.as_bytes());
    }
}

#[link(name = "user32")]
extern "system" {
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn mouse_event(flags: u32, dx: u32, dy: u32, data: u32, extra: usize);
}

const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;

fn save_overlay_snapshot(path: &str) {
    if let Some(cap) = crate::capture::capture_virtual_screen_raw() {
        let _ = std::fs::create_dir_all("bench_shots");
        if let Some(img) = image::RgbaImage::from_raw(cap.width, cap.height, cap.rgba) {
            let _ = img.save(path);
        }
    }
}

/// Drives 5 real end-to-end capture -> drag -> commit cycles + idle settle using real OS mouse input.
pub fn spawn_auto_driver(label: String, take_shots: bool) {
    std::thread::Builder::new()
        .name("shutter-bench-driver".into())
        .spawn(move || {
            // Wait for startup hide + working-set trim
            std::thread::sleep(Duration::from_millis(2400));

            let mons = platform::monitor_rects();
            let primary = mons.first().copied().unwrap_or(platform::Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            });
            let cx = (primary.left + primary.right) / 2;
            let cy = (primary.top + primary.bottom) / 2;

            for cycle in 0..5 {
                unsafe { SetCursorPos(cx - 260, cy - 160) };
                std::thread::sleep(Duration::from_millis(80));

                crate::tray_hook::trigger_from_bench();

                // Wait until overlay is active & revealed
                let wait_t0 = Instant::now();
                while !ACTIVE_OVERLAY.load(Ordering::Relaxed) && wait_t0.elapsed() < Duration::from_secs(2) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                std::thread::sleep(Duration::from_millis(280));

                // Move cursor slightly to test velocity tilt + capture open overlay shot on cycle 0
                for step in 0..8 {
                    let x = cx - 260 + step * 18;
                    let y = cy - 160 + step * 4;
                    unsafe { SetCursorPos(x, y) };
                    std::thread::sleep(Duration::from_millis(16));
                }
                if take_shots && cycle == 0 {
                    save_overlay_snapshot(&format!("bench_shots/{label}_open.png"));
                }

                // Real mouse-down drag across a 520x320 region over ~600ms
                unsafe { mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0) };
                for step in 1..=36 {
                    let f = step as f32 / 36.0;
                    let x = (cx - 120) + (f * 520.0) as i32;
                    let y = (cy - 130) + (f * 320.0) as i32;
                    unsafe { SetCursorPos(x, y) };
                    if take_shots && cycle == 0 && step == 30 {
                        std::thread::sleep(Duration::from_millis(30));
                        save_overlay_snapshot(&format!("bench_shots/{label}_drag.png"));
                    }
                    std::thread::sleep(Duration::from_millis(16));
                }
                unsafe { mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0) };

                // Brief gap between spam captures
                std::thread::sleep(Duration::from_millis(450));
            }

            // Collect 2.5s of post-stress idle telemetry
            std::thread::sleep(Duration::from_millis(2500));
            flush_report();
            crate::tray_hook::quit_from_bench();
        })
        .expect("spawn bench auto driver");
}
