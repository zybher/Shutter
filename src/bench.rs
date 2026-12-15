//! Opt-in benchmark & telemetry logger (`--bench <label>`).
//! Zero overhead when disabled (single `AtomicBool` check).
//! Separates telemetry into 3 strict phases:
//!   - `active`: while the capture overlay is open
//!   - `cooldown`: 0..10s after the last capture closed (PNG save, hide, PDH tail)
//!   - `true_idle`: >= 10s after the last capture closed (real all-day idle footprint)
//! Also logs every frame > 20 ms with exact cause context and breaks down hotkey -> reveal stages.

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
    let was = ACTIVE_OVERLAY.swap(active, Ordering::Relaxed);
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    if !active && was {
        d.last_closed_at = Some(Instant::now());
        d.prev_frame_instant = None;
    } else if active && !was {
        d.capture_idx += 1;
        d.frame_in_capture = 0;
        d.prev_frame_instant = None;
    }
}

#[derive(Clone, Copy)]
pub enum CaptureBackend {
    Dxgi,
    BitBlt,
}

#[derive(Default)]
struct PhaseSamples {
    cpu_pct: Vec<f32>,
    gpu_pct: Vec<f32>,
    ram_ws_mb: Vec<f32>,
    vram_ded_mb: Vec<f32>,
    vram_shared_mb: Vec<f32>,
}

#[derive(Default)]
struct TriggerTrace {
    t_trigger: Option<Instant>,
    t_worker_start: Option<Instant>,
    t_capture_done: Option<Instant>,
    prepare_ms: Option<f32>,
    t_prepare_done: Option<Instant>,
    t_ui_recv: Option<Instant>,
}

#[derive(Default)]
struct BenchData {
    label: String,
    log_path: PathBuf,
    started_at: Option<Instant>,
    last_closed_at: Option<Instant>,
    capture_idx: u32,
    frame_in_capture: u32,
    prev_frame_instant: Option<Instant>,
    // Capture backend & stage timings (ms)
    capture_dxgi_ms: Vec<f32>,
    capture_bitblt_ms: Vec<f32>,
    swizzle_ms: Vec<f32>,
    upload_ms: Vec<f32>,
    // Hotkey -> reveal breakdown (ms)
    hook_to_worker_ms: Vec<f32>,
    worker_capture_ms: Vec<f32>,
    prepare_win_ms: Vec<f32>,
    win_to_ui_ms: Vec<f32>,
    ui_to_reveal_ms: Vec<f32>,
    hotkey_to_reveal_ms: Vec<f32>,
    // Commit timings (ms)
    crop_ms: Vec<f32>,
    clipboard_ms: Vec<f32>,
    release_to_clipboard_ms: Vec<f32>,
    png_save_ms: Vec<f32>,
    // Frame timings (actual wall-clock between revealed frames, plus egui stable_dt excluding frame#0)
    frame_wall_ms: Vec<f32>,
    frame_egui_dt_ms: Vec<f32>,
    hitches: Vec<String>,
    reveal_rows: Vec<String>,
    // 3-phase telemetry
    active: PhaseSamples,
    cooldown: PhaseSamples,
    true_idle: PhaseSamples,
    trace: TriggerTrace,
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
    shared: isize,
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
            let sh_path = platform::to_wide(&format!(r"\GPU Process Memory(pid_{pid}_*)\Shared Usage"));
            let (mut eng, mut ded, mut shared) = (0isize, 0isize, 0isize);
            let _ = PdhAddEnglishCounterW(q, eng_path.as_ptr(), 0, &mut eng);
            let _ = PdhAddEnglishCounterW(q, ded_path.as_ptr(), 0, &mut ded);
            let _ = PdhAddEnglishCounterW(q, sh_path.as_ptr(), 0, &mut shared);
            PdhCollectQueryData(q);
            Some(Self {
                q,
                eng,
                ded,
                shared,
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

    fn sample(&mut self) -> (f32, f32, f32) {
        unsafe { PdhCollectQueryData(self.q) };
        let max_eng = self
            .read_values(self.eng, false)
            .into_iter()
            .fold(0.0f64, f64::max)
            .min(100.0) as f32;
        let ded_mb = self.read_values(self.ded, true).into_iter().sum::<f64>() as f32 / (1024.0 * 1024.0);
        let sh_mb = self.read_values(self.shared, true).into_iter().sum::<f64>() as f32 / (1024.0 * 1024.0);
        (max_eng, ded_mb, sh_mb)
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
    let now = Instant::now();
    {
        let mut d = state().lock().unwrap();
        d.label = label.to_string();
        d.log_path = PathBuf::from(format!("bench_{label}.log"));
        d.started_at = Some(now);
        d.last_closed_at = Some(now); // startup cooldown before first capture
    }

    std::thread::Builder::new()
        .name("shutter-bench-sampler".into())
        .spawn(|| {
            let pid = unsafe { GetCurrentProcessId() };
            let mut gpu = PdhGpu::new(pid);
            let (mut prev_proc, mut prev_sys) = read_cpu_ticks();
            loop {
                std::thread::sleep(Duration::from_millis(250));
                if !ENABLED.load(Ordering::Relaxed) {
                    break;
                }
                let (cur_proc, cur_sys) = read_cpu_ticks();
                let dp = cur_proc.saturating_sub(prev_proc) as f64;
                let ds = cur_sys.saturating_sub(prev_sys).max(1) as f64;
                prev_proc = cur_proc;
                prev_sys = cur_sys;
                let cpu_pct = (dp / ds * 100.0) as f32;
                let (gpu_pct, vram_ded_mb, vram_sh_mb) = gpu.as_mut().map(|g| g.sample()).unwrap_or((0.0, 0.0, 0.0));
                let ram_mb = platform::working_set_mb();
                let is_active = ACTIVE_OVERLAY.load(Ordering::Relaxed);

                let mut d = state().lock().unwrap();
                let bucket = if is_active {
                    &mut d.active
                } else {
                    let since_close = d
                        .last_closed_at
                        .map(|t| t.elapsed().as_secs_f32())
                        .unwrap_or(0.0);
                    if since_close >= 10.0 {
                        &mut d.true_idle
                    } else {
                        &mut d.cooldown
                    }
                };
                bucket.cpu_pct.push(cpu_pct);
                bucket.gpu_pct.push(gpu_pct);
                bucket.ram_ws_mb.push(ram_mb);
                bucket.vram_ded_mb.push(vram_ded_mb);
                bucket.vram_shared_mb.push(vram_sh_mb);
            }
        })
        .expect("spawn bench sampler");
}

pub fn mark_trigger() {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.trace = TriggerTrace {
        t_trigger: Some(Instant::now()),
        ..Default::default()
    };
}

pub fn mark_worker_start() {
    if !is_enabled() {
        return;
    }
    state().lock().unwrap().trace.t_worker_start = Some(Instant::now());
}

pub fn record_capture(backend: CaptureBackend, capture_ms: f32, swizzle_ms: f32) {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.trace.t_capture_done = Some(Instant::now());
    match backend {
        CaptureBackend::Dxgi => d.capture_dxgi_ms.push(capture_ms),
        CaptureBackend::BitBlt => d.capture_bitblt_ms.push(capture_ms),
    }
    d.swizzle_ms.push(swizzle_ms);
}

pub fn mark_prepare_done(prepare_ms: f32) {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.trace.prepare_ms = Some(prepare_ms);
    d.trace.t_prepare_done = Some(Instant::now());
}

pub fn record_upload(upload_ms: f32) {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.trace.t_ui_recv = Some(Instant::now());
    d.upload_ms.push(upload_ms);
}

pub fn mark_revealed() {
    if !is_enabled() {
        return;
    }
    let now = Instant::now();
    let mut d = state().lock().unwrap();
    let tr = std::mem::take(&mut d.trace);
    if let Some(t0) = tr.t_trigger {
        let total = now.duration_since(t0).as_secs_f32() * 1000.0;
        d.hotkey_to_reveal_ms.push(total);
        let s1 = tr.t_worker_start.map(|t| t.duration_since(t0).as_secs_f32() * 1000.0).unwrap_or(0.0);
        let s2 = match (tr.t_worker_start, tr.t_capture_done) {
            (Some(a), Some(b)) => b.saturating_duration_since(a).as_secs_f32() * 1000.0,
            _ => 0.0,
        };
        let s3 = tr.prepare_ms.unwrap_or(0.0);
        let s4 = match (tr.t_prepare_done, tr.t_ui_recv) {
            (Some(a), Some(b)) => b.saturating_duration_since(a).as_secs_f32() * 1000.0,
            _ => 0.0,
        };
        let s5 = tr.t_ui_recv.map(|t| now.saturating_duration_since(t).as_secs_f32() * 1000.0).unwrap_or(0.0);

        d.hook_to_worker_ms.push(s1);
        d.worker_capture_ms.push(s2);
        d.prepare_win_ms.push(s3);
        d.win_to_ui_ms.push(s4);
        d.ui_to_reveal_ms.push(s5);
        let idx = d.hotkey_to_reveal_ms.len();
        d.reveal_rows.push(format!(
            "  cap#{idx:<2} hook={s1:5.2}ms  cap={s2:5.2}ms  prep={s3:5.2}ms  wait_ui={s4:5.2}ms  ui_rev={s5:5.2}ms  TOTAL={total:6.2}ms"
        ));
    }
}

pub fn record_frame(egui_dt_ms: f32, is_dragging: bool) {
    if !is_enabled() {
        return;
    }
    let now = Instant::now();
    let mut d = state().lock().unwrap();
    let fi = d.frame_in_capture;
    let cap_idx = d.capture_idx;
    d.frame_in_capture += 1;
    let wall_ms = d
        .prev_frame_instant
        .map(|p| now.duration_since(p).as_secs_f32() * 1000.0);
    d.prev_frame_instant = Some(now);

    // Exclude frame#0 stale egui_dt from sleep; only record genuine active frame intervals
    if let Some(w) = wall_ms {
        d.frame_wall_ms.push(w);
        d.frame_egui_dt_ms.push(egui_dt_ms);
        if w > 20.0 {
            let t_s = d.started_at.map(|s| now.duration_since(s).as_secs_f32()).unwrap_or(0.0);
            let ctx_tag = if fi <= 2 {
                "wake/first-frame"
            } else if is_dragging {
                "dragging"
            } else {
                "idle-overlay (60Hz cap)"
            };
            d.hitches.push(format!(
                "  t={t_s:6.2}s  cap#{cap_idx:<2} frame#{fi:<4} wall={w:6.2}ms  egui_dt={egui_dt_ms:6.2}ms  [{ctx_tag}]"
            ));
        }
    }
}

pub fn record_commit(crop_ms: f32, clip_ms: f32, total_ms: f32) {
    if !is_enabled() {
        return;
    }
    let mut d = state().lock().unwrap();
    d.crop_ms.push(crop_ms);
    d.clipboard_ms.push(clip_ms);
    d.release_to_clipboard_ms.push(total_ms);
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

fn fmt_row(name: &str, v: &[f32], unit: &str) -> String {
    let (mean, p50, p95, max) = stats(v);
    format!(
        "{name:<28} n={:<4} mean={mean:6.2}{unit}  p50={p50:6.2}{unit}  p95={p95:6.2}{unit}  max={max:6.2}{unit}\n",
        v.len()
    )
}

fn fmt_phase(title: &str, p: &PhaseSamples) -> String {
    let mut s = format!("\n--- {title} ---\n");
    s.push_str(&fmt_row("cpu_pct", &p.cpu_pct, "%"));
    s.push_str(&fmt_row("gpu_pct", &p.gpu_pct, "%"));
    s.push_str(&fmt_row("ram_ws_mb", &p.ram_ws_mb, "MB"));
    s.push_str(&fmt_row("vram_ded_mb", &p.vram_ded_mb, "MB"));
    s.push_str(&fmt_row("vram_shared_mb", &p.vram_shared_mb, "MB"));
    s
}

pub fn flush_report() {
    if !is_enabled() {
        return;
    }
    ENABLED.store(false, Ordering::Relaxed);
    let d = state().lock().unwrap();
    let mut out = String::new();
    out.push_str(&format!("=== SHUTTER BENCHMARK (MANUAL): {} ===\n\n", d.label));

    out.push_str("--- Capture & Hotkey -> Reveal Breakdown ---\n");
    out.push_str(&fmt_row("capture_dxgi_ms", &d.capture_dxgi_ms, "ms"));
    out.push_str(&fmt_row("capture_bitblt_ms", &d.capture_bitblt_ms, "ms"));
    out.push_str(&fmt_row("swizzle_ms", &d.swizzle_ms, "ms"));
    out.push_str(&fmt_row("tex_upload_ms", &d.upload_ms, "ms"));
    out.push_str(&fmt_row("  stage1_hook_to_worker_ms", &d.hook_to_worker_ms, "ms"));
    out.push_str(&fmt_row("  stage2_worker_capture_ms", &d.worker_capture_ms, "ms"));
    out.push_str(&fmt_row("  stage3_prepare_win_ms", &d.prepare_win_ms, "ms"));
    out.push_str(&fmt_row("  stage4_win_to_ui_ms", &d.win_to_ui_ms, "ms"));
    out.push_str(&fmt_row("  stage5_ui_to_reveal_ms", &d.ui_to_reveal_ms, "ms"));
    out.push_str(&fmt_row("hotkey_to_reveal_ms", &d.hotkey_to_reveal_ms, "ms"));

    out.push_str("\n--- Commit & Save ---\n");
    out.push_str(&fmt_row("crop_ms", &d.crop_ms, "ms"));
    out.push_str(&fmt_row("clipboard_ms", &d.clipboard_ms, "ms"));
    out.push_str(&fmt_row("release_to_clipboard_ms", &d.release_to_clipboard_ms, "ms"));
    out.push_str(&fmt_row("png_save_ms", &d.png_save_ms, "ms"));

    out.push_str("\n--- Active Frame Pacing ---\n");
    out.push_str(&fmt_row("active_frame_wall_ms", &d.frame_wall_ms, "ms"));
    out.push_str(&fmt_row("active_frame_egui_dt_ms", &d.frame_egui_dt_ms, "ms"));

    out.push_str(&fmt_phase("Phase: ACTIVE (overlay open)", &d.active));
    out.push_str(&fmt_phase("Phase: COOLDOWN (0..10s after close)", &d.cooldown));
    out.push_str(&fmt_phase("Phase: TRUE IDLE (>=10s untouched)", &d.true_idle));

    out.push_str(&format!("\n--- Per-Capture Reveal Trace ({} captures) ---\n", d.reveal_rows.len()));
    for r in &d.reveal_rows {
        out.push_str(r);
        out.push('\n');
    }

    out.push_str(&format!("\n--- Frames > 20ms ({} total) ---\n", d.hitches.len()));
    for h in d.hitches.iter().take(40) {
        out.push_str(h);
        out.push('\n');
    }

    if let Ok(mut f) = OpenOptions::new().create(true).write(true).truncate(true).open(&d.log_path) {
        let _ = f.write_all(out.as_bytes());
    }
}
