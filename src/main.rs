#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod bench;
mod capture;
mod clipboard;
mod dxgi_capture;
mod overlay;
mod platform;
mod saver;
mod theme;
mod tray_hook;
mod vignette_gl;

use eframe::egui;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use capture::CapturedDesktop;
use dxgi_capture::DxgiCaptureResult;
use overlay::{Act, DesktopBg, OverlayState};
use tray_hook::AppEvent;

const WINDOW_TITLE: &str = "ShutterOverlay";

enum ActiveSource {
    Gpu(DxgiCaptureResult),
    Cpu {
        desktop: CapturedDesktop,
        tex: egui::TextureHandle,
    },
}

enum Mode {
    Hidden,
    /// Overlay is already invisible (alpha=0, click-through); wait 1 clean frame with zero
    /// `request_repaint()` calls before calling `SW_HIDE` so `eframe` sleeps at 0.00% CPU.
    PendingHide,
    Active {
        source: ActiveSource,
        state: OverlayState,
        revealed: bool,
    },
}

struct ShutterApp {
    rx: Receiver<AppEvent>,
    hwnd: platform::Hwnd,
    mode: Mode,
    show_stats: bool,
    initialized_hide: bool,
    release_idle_secs: Option<u64>,
    idle_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl ShutterApp {
    fn new(cc: &eframe::CreationContext<'_>, force_bitblt: bool, release_idle_secs: Option<u64>) -> Self {
        setup_fonts_and_style(&cc.egui_ctx);
        if let Some(gl) = &cc.gl {
            vignette_gl::precompile(gl);
            if !force_bitblt && vignette_gl::supports_dx_interop() {
                if let Some((dev, gen, texes)) = dxgi_capture::warmup_and_get_handles() {
                    vignette_gl::warmup_interop(gl, dev, gen, &texes);
                }
            }
        }

        let (tx, rx) = mpsc::channel();
        tray_hook::spawn(tx, cc.egui_ctx.clone());

        let hwnd = platform::find_window_by_title(WINDOW_TITLE);
        if hwnd != 0 {
            platform::configure_overlay_window(hwnd);
            tray_hook::set_overlay_hwnd(hwnd);
            platform::hide_to_tray(hwnd);
            platform::trim_working_set();
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(1500));
                if !tray_hook::is_overlay_active() {
                    platform::trim_working_set();
                }
            });
        }

        let idle_gen = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let app = Self {
            rx,
            hwnd,
            mode: Mode::Hidden,
            show_stats: false,
            initialized_hide: hwnd != 0,
            release_idle_secs,
            idle_gen,
        };
        app.schedule_idle_release();
        app
    }

    fn schedule_idle_release(&self) {
        let Some(secs) = self.release_idle_secs else {
            return;
        };
        let gen = self.idle_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let gen_ref = self.idle_gen.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(secs));
            if gen_ref.load(std::sync::atomic::Ordering::SeqCst) == gen && !tray_hook::is_overlay_active() {
                dxgi_capture::release_resources();
                platform::trim_working_set();
            }
        });
    }

    fn ensure_hwnd(&mut self) {
        if self.hwnd == 0 {
            let h = platform::find_window_by_title(WINDOW_TITLE);
            if h != 0 {
                self.hwnd = h;
                platform::configure_overlay_window(h);
                tray_hook::set_overlay_hwnd(h);
            }
        }
    }

    fn hide_immediately(&mut self) {
        self.mode = Mode::PendingHide;
        vignette_gl::unlock_interop();
        platform::set_window_alpha(self.hwnd, 0);
        tray_hook::set_overlay_active(false);
        platform::trim_working_set();
        self.schedule_idle_release();
    }

    fn upload_desktop_texture(ctx: &egui::Context, desktop: &CapturedDesktop) -> egui::TextureHandle {
        let max_side = ctx.input(|i| i.max_texture_side).max(2048);
        let (w, h) = (desktop.width as usize, desktop.height as usize);
        let img = if w <= max_side && h <= max_side {
            egui::ColorImage::from_rgba_unmultiplied([w, h], &desktop.rgba)
        } else {
            // Downsample preview texture only if virtual desktop exceeds GPU max texture dimension;
            // full-res `desktop.rgba` is still used for pixel-exact cropping.
            let scale = (max_side as f32 / w.max(h) as f32).min(1.0);
            let nw = ((w as f32 * scale) as usize).max(1);
            let nh = ((h as f32 * scale) as usize).max(1);
            let mut down = vec![0u8; nw * nh * 4];
            for y in 0..nh {
                let sy = (y * h) / nh;
                for x in 0..nw {
                    let sx = (x * w) / nw;
                    let si = (sy * w + sx) * 4;
                    let di = (y * nw + x) * 4;
                    down[di..di + 4].copy_from_slice(&desktop.rgba[si..si + 4]);
                }
            }
            egui::ColorImage::from_rgba_unmultiplied([nw, nh], &down)
        };
        ctx.load_texture("sh_desktop", img, egui::TextureOptions::LINEAR)
    }
}

impl eframe::App for ShutterApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = theme::chrome();
        [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = ctx.input(|i| i.time);
        self.ensure_hwnd();

        // Hide immediately on first frame so Shutter starts silently in the system tray.
        if !self.initialized_hide && self.hwnd != 0 {
            self.initialized_hide = true;
            platform::hide_to_tray(self.hwnd);
            platform::trim_working_set();
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(1500));
                if !tray_hook::is_overlay_active() {
                    platform::trim_working_set();
                }
            });
            self.schedule_idle_release();
            return;
        }

        // Drain events from the global hotkey / tray thread
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AppEvent::CapturedGpu { frame, cursor } => {
                    self.idle_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    bench::record_upload(0.0);
                    let monitors = frame.monitors.iter().map(|m| m.rect).collect();
                    let state = OverlayState {
                        opened_at: now,
                        drag_start: None,
                        drag_current: None,
                        click_ripple: None,
                        monitors,
                        initial_cursor: cursor,
                        vx: frame.vx,
                        vy: frame.vy,
                        img_w: frame.width,
                        img_h: frame.height,
                        capture_ms: frame.capture_ms,
                    };
                    self.mode = Mode::Active {
                        source: ActiveSource::Gpu(frame),
                        state,
                        revealed: false,
                    };
                    ctx.request_repaint();
                }
                AppEvent::CapturedCpu {
                    desktop,
                    monitors,
                    cursor,
                } => {
                    let t_up = std::time::Instant::now();
                    let tex = Self::upload_desktop_texture(ctx, &desktop);
                    bench::record_upload(t_up.elapsed().as_secs_f32() * 1000.0);
                    let state = OverlayState {
                        opened_at: now,
                        drag_start: None,
                        drag_current: None,
                        click_ripple: None,
                        monitors,
                        initial_cursor: cursor,
                        vx: desktop.vx,
                        vy: desktop.vy,
                        img_w: desktop.width,
                        img_h: desktop.height,
                        capture_ms: desktop.capture_ms,
                    };
                    self.mode = Mode::Active {
                        source: ActiveSource::Cpu { desktop, tex },
                        state,
                        revealed: false,
                    };
                    ctx.request_repaint();
                }
                AppEvent::Cancel => {
                    if matches!(self.mode, Mode::Active { .. }) {
                        self.hide_immediately();
                    }
                }
                AppEvent::Quit => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
        }

        match &mut self.mode {
            Mode::Hidden => {
                // Early return: zero drawing, zero repaints, 0.00% CPU at idle.
                return;
            }
            Mode::PendingHide => {
                // Clean zero-repaint frame: now `SW_HIDE` lets eframe enter ControlFlow::Wait (0% CPU).
                self.mode = Mode::Hidden;
                platform::hide_to_tray(self.hwnd);
                platform::trim_working_set();
                return;
            }
            Mode::Active {
                source,
                state,
                revealed,
                ..
            } => {
                if *revealed {
                    bench::record_frame(ctx.input(|i| i.stable_dt) * 1000.0, state.drag_start.is_some());
                } else {
                    state.opened_at = now;
                }

                let mut acts = Vec::new();
                let bg = match source {
                    ActiveSource::Gpu(frame) => DesktopBg::Gpu(frame),
                    ActiveSource::Cpu { tex, .. } => DesktopBg::Cpu(tex),
                };
                let hwnd = self.hwnd;
                let need_reveal = !*revealed;
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| {
                        overlay::draw(ctx, ui, bg, state, self.show_stats, now, &mut acts);
                        if need_reveal {
                            vignette_gl::schedule_reveal_after_paint(ui.painter(), ctx.screen_rect(), hwnd);
                        }
                    });

                if need_reveal {
                    *revealed = true;
                }

                for act in acts {
                    match act {
                        Act::ToggleStats => {
                            self.show_stats = !self.show_stats;
                        }
                        Act::Cancel => {
                            self.hide_immediately();
                            break;
                        }
                        Act::Commit(sel_rect) => {
                            let t_rel = std::time::Instant::now();
                            let screen = ctx.screen_rect();
                            if let Mode::Active { source, state, .. } = &self.mode {
                                let (x0, y0, x1, y1) =
                                    overlay::selection_pixel_bounds(sel_rect, screen, state.img_w, state.img_h);
                                match source {
                                    ActiveSource::Gpu(_) => {
                                        // Release GL interop lock before D3D11 staging readback
                                        vignette_gl::unlock_interop();
                                        let t_crop = std::time::Instant::now();
                                        if let Some((cw, ch, cropped_bgra)) = dxgi_capture::readback_crop_bgra(
                                            state.vx + x0 as i32,
                                            state.vy + y0 as i32,
                                            state.vx + x1 as i32,
                                            state.vy + y1 as i32,
                                        ) {
                                            let crop_ms = t_crop.elapsed().as_secs_f32() * 1000.0;
                                            let t_clip = std::time::Instant::now();
                                            clipboard::copy_bgra_to_clipboard(cw, ch, &cropped_bgra);
                                            let clip_ms = t_clip.elapsed().as_secs_f32() * 1000.0;
                                            bench::record_commit(
                                                crop_ms,
                                                clip_ms,
                                                t_rel.elapsed().as_secs_f32() * 1000.0,
                                            );
                                            saver::save_bgra_async(cw, ch, cropped_bgra);
                                        }
                                    }
                                    ActiveSource::Cpu { desktop, .. } => {
                                        let t_crop = std::time::Instant::now();
                                        if let Some((cw, ch, cropped)) = capture::crop_rgba(
                                            &desktop.rgba,
                                            desktop.width,
                                            desktop.height,
                                            x0,
                                            y0,
                                            x1,
                                            y1,
                                        ) {
                                            let crop_ms = t_crop.elapsed().as_secs_f32() * 1000.0;
                                            let t_clip = std::time::Instant::now();
                                            clipboard::copy_rgba_to_clipboard(cw, ch, &cropped);
                                            let clip_ms = t_clip.elapsed().as_secs_f32() * 1000.0;
                                            bench::record_commit(
                                                crop_ms,
                                                clip_ms,
                                                t_rel.elapsed().as_secs_f32() * 1000.0,
                                            );
                                            saver::save_async(cw, ch, cropped);
                                        }
                                    }
                                }
                            }
                            self.hide_immediately();
                            break;
                        }
                    }
                }
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        bench::flush_report();
        tray_hook::request_shutdown();
    }
}

fn setup_fonts_and_style(ctx: &egui::Context) {
    // Load system Segoe UI at startup (0 bytes in binary, EGUI_GUIDE §1.3 & §11.2)
    let mut fonts = egui::FontDefinitions::default();
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe".into(), egui::FontData::from_owned(bytes));
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            fam.insert(0, "segoe".into());
        }
    }
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\seguisb.ttf") {
        fonts
            .font_data
            .insert("segoe_sb".into(), egui::FontData::from_owned(bytes));
        fonts
            .families
            .insert(egui::FontFamily::Name("sb".into()), vec!["segoe_sb".into()]);
    } else {
        let fallback = fonts
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        fonts
            .families
            .insert(egui::FontFamily::Name("sb".into()), fallback);
    }
    ctx.set_fonts(fonts);

    // Own dark theme ourselves (EGUI_GUIDE §11.1)
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.options_mut(|o| {
        o.zoom_with_keyboard = false;
    });

    let mut st = (*ctx.style()).clone();
    st.animation_time = 0.14 * anim::anim_k();
    ctx.all_styles_mut(|s| *s = st.clone());
}

fn main() -> eframe::Result<()> {
    // 1. Single-instance mutex: impossible to ever stack multiple Shutter instances.
    let _instance_mutex = match platform::ensure_single_instance() {
        Some(h) => h,
        None => return Ok(()),
    };

    // CLI flags:
    //   --bench <label>          enable 3-phase manual benchmark logger -> bench_<label>.log
    //   --bitblt                 force GDI BitBlt fallback path (skip DXGI Desktop Duplication)
    //   --release-idle <secs>    release DXGI/interop VRAM after <secs> of idle (recreates on next PrtSc)
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--bench") {
        let label = args.get(pos + 1).cloned().unwrap_or_else(|| "manual".into());
        bench::init(&label);
    }
    let force_bitblt = args.iter().any(|a| a == "--bitblt");
    tray_hook::set_force_bitblt(force_bitblt);
    let release_idle_secs = args
        .iter()
        .position(|a| a == "--release-idle")
        .and_then(|pos| args.get(pos + 1))
        .and_then(|s| s.parse::<u64>().ok());

    // 2. Per-Monitor V2 DPI awareness for exact multi-monitor physical pixel coordinates.
    platform::enable_per_monitor_dpi();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(WINDOW_TITLE)
        .with_inner_size([320.0, 200.0])
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top();

    if let Ok(icon) = image::load_from_memory(include_bytes!("../assets/icon128.png")) {
        let icon = icon.into_rgba8();
        viewport = viewport.with_icon(egui::IconData {
            width: icon.width(),
            height: icon.height(),
            rgba: icon.into_raw(),
        });
    }

    let options = eframe::NativeOptions {
        viewport,
        multisampling: 0,
        ..Default::default()
    };

    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(ShutterApp::new(cc, force_bitblt, release_idle_secs)))),
    )
}
