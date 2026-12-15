use eframe::egui::{
    self, pos2, vec2, Color32, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, Rounding, Sense, Stroke,
};

use crate::anim;
use crate::dxgi_capture::DxgiCaptureResult;
use crate::platform;
use crate::theme;
use crate::vignette_gl;

pub enum DesktopBg<'a> {
    Gpu(&'a DxgiCaptureResult),
    Cpu(&'a egui::TextureHandle),
}

pub enum Act {
    Commit(Rect),
    Cancel,
    ToggleStats,
}

pub struct OverlayState {
    pub opened_at: f64,
    pub drag_start: Option<Pos2>,
    pub drag_current: Option<Pos2>,
    pub click_ripple: Option<(Pos2, f64)>,
    pub monitors: Vec<platform::Rect>,
    pub initial_cursor: (i32, i32),
    pub vx: i32,
    pub vy: i32,
    pub img_w: u32,
    pub img_h: u32,
    pub capture_ms: f32,
}

impl OverlayState {
    pub fn selection_rect(&self, lock_square: bool) -> Option<Rect> {
        let a = self.drag_start?;
        let mut b = self.drag_current?;
        if lock_square {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let side = dx.abs().max(dy.abs());
            b = pos2(
                a.x + if dx >= 0.0 { side } else { -side },
                a.y + if dy >= 0.0 { side } else { -side },
            );
        }
        let r = Rect::from_two_pos(a, b);
        if r.width() >= 2.0 && r.height() >= 2.0 {
            Some(r)
        } else {
            None
        }
    }
}

pub fn draw(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    bg: DesktopBg<'_>,
    st: &mut OverlayState,
    show_stats: bool,
    now: f64,
    acts: &mut Vec<Act>,
) {
    let screen = ctx.screen_rect();
    let (_rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());

    // Hide the OS cursor so our custom animated mint-green pointer is the only cursor.
    ctx.set_cursor_icon(CursorIcon::None);

    // Keyboard shortcuts & modifiers
    let shift_held = ctx.input(|i| {
        if i.key_pressed(egui::Key::Escape) {
            acts.push(Act::Cancel);
        }
        if i.key_pressed(egui::Key::F3) {
            acts.push(Act::ToggleStats);
        }
        i.modifiers.shift
    });

    // Right-click cancels immediately (even mid-drag)
    if resp.secondary_clicked() || ctx.input(|i| i.pointer.secondary_pressed()) {
        acts.push(Act::Cancel);
    }

    // Pointer drag handling
    let pointer = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
    let primary_down = ctx.input(|i| i.pointer.primary_down());
    let primary_pressed = ctx.input(|i| i.pointer.primary_pressed());
    let primary_released = ctx.input(|i| i.pointer.primary_released());

    if primary_pressed {
        if let Some(p) = pointer {
            st.drag_start = Some(p);
            st.drag_current = Some(p);
            st.click_ripple = Some((p, now));
        }
    } else if primary_down && st.drag_start.is_some() {
        if let Some(p) = pointer {
            st.drag_current = Some(p);
        }
    } else if primary_released && st.drag_start.is_some() {
        if let Some(p) = pointer {
            st.drag_current = Some(p);
        }
        if let Some(sel) = st.selection_rect(shift_held) {
            let sel = sel.intersect(screen);
            if sel.width() >= 4.0 && sel.height() >= 4.0 {
                acts.push(Act::Commit(sel));
            }
        }
        st.drag_start = None;
        st.drag_current = None;
    }

    // Smooth open fade-in (0.16s cubic-out)
    let dur = (0.16 * anim::anim_k() as f64).max(1e-4);
    let open_t = ((now - st.opened_at) / dur).clamp(0.0, 1.0) as f32;
    let dim_k = anim::cubic_out(open_t);

    // Keep cursor & drag locked at full native refresh rate; when pointer is completely still,
    // tick the slow ambient wave at 60 Hz to cut idle-overlay GPU usage on high-refresh displays.
    let elapsed_s = (now - st.opened_at).max(0.0) as f32;
    let pointer_moved = ctx.input(|i| i.pointer.delta().length_sq() > 0.0);
    if anim::anim_k() > 0.0 {
        if open_t < 1.0 || st.drag_start.is_some() || st.click_ripple.is_some() || pointer_moved {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    let is_dragging = st.drag_start.is_some();
    let drag_spring = anim::spring(ctx, Id::new("sh_drag_spr"), is_dragging, 16.0);
    let veil_col = theme::veil((0.46 + 0.04 * drag_spring) * dim_k);

    let p = ui.painter();

    // 1. Frozen multi-monitor desktop background (zero-copy GPU shared textures or CPU fallback)
    match bg {
        DesktopBg::Gpu(frame) => {
            for mon in &frame.monitors {
                let mon_rect = map_monitor(mon.rect, st, screen);
                vignette_gl::paint_shared_desktop(p, mon_rect, frame.d3d_device, frame.generation, mon.dx_tex);
            }
        }
        DesktopBg::Cpu(tex) => {
            p.image(
                tex.id(),
                screen,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }

    // 2. Dim veil with clean 4-rect cutout around the active selection
    let active_sel = st.selection_rect(shift_held).map(|r| r.intersect(screen));
    if let Some(sel) = active_sel {
        if sel.min.y > screen.min.y {
            p.rect_filled(Rect::from_min_max(screen.min, pos2(screen.max.x, sel.min.y)), 0.0, veil_col);
        }
        if sel.max.y < screen.max.y {
            p.rect_filled(Rect::from_min_max(pos2(screen.min.x, sel.max.y), screen.max), 0.0, veil_col);
        }
        if sel.min.x > screen.min.x {
            p.rect_filled(Rect::from_min_max(pos2(screen.min.x, sel.min.y), pos2(sel.min.x, sel.max.y)), 0.0, veil_col);
        }
        if sel.max.x < screen.max.x {
            p.rect_filled(Rect::from_min_max(pos2(sel.max.x, sel.min.y), pos2(screen.max.x, sel.max.y)), 0.0, veil_col);
        }
    } else {
        p.rect_filled(screen, 0.0, veil_col);
    }

    // 3. Animated glowy light-green abstract wave vignette on EVERY monitor
    // Smoothly weakens & tightens into a subtle rim while dragging (never distracting)
    let vig_alpha = dim_k * (1.0 - 0.56 * drag_spring);
    let vig_band = 1.0 - 0.60 * drag_spring;
    if vig_alpha > 0.005 {
        for mon in all_monitors_logical(st, screen) {
            vignette_gl::paint(p, mon, elapsed_s, vig_alpha, vig_band);
        }
    }

    // 4. Glowing mint-green dotted selection border & matching fluid-green dimensions pill
    if let Some(sel) = active_sel {
        draw_glowing_dotted_rect(p, sel, elapsed_s);

        let (pw, ph) = selection_pixel_size(sel, screen, st.img_w, st.img_h);
        let mon = monitor_containing_point(st, screen, sel.center());
        draw_size_badge(ctx, p, sel, mon, pw, ph, elapsed_s, drag_spring);
    }

    // 5. Expanding click ripple when drag starts
    if let Some((rpos, t0)) = st.click_ripple {
        let rdur = (0.28 * anim::anim_k() as f64).max(1e-4);
        let rt = ((now - t0) / rdur) as f32;
        if rt < 1.0 {
            let e = anim::cubic_out(rt);
            let rad = 5.0 + 24.0 * e;
            let a = ((1.0 - e) * 185.0) as u8;
            p.circle_stroke(rpos, rad, Stroke::new(2.0_f32 * (1.0 - 0.5 * e), theme::accent_glow(a)));
        } else {
            st.click_ripple = None;
        }
    }

    // 6. Sleek fluid-green rounded pill at top of the active monitor (fades out once dragging)
    let hint_vis = anim::ease(ctx, Id::new("sh_hint_vis"), !is_dragging, 0.16) * dim_k;
    if hint_vis > 0.01 {
        let mon = active_monitor_logical(st, screen);
        draw_hint_pill(p, mon, hint_vis, elapsed_s);
    }

    // 7. Optional F3 performance & RAM HUD
    if show_stats {
        let mon = active_monitor_logical(st, screen);
        draw_stats_hud(ctx, p, mon, st);
    }

    // 8. Custom SDF white cursor with crisp rounded green outline, smooth glow & velocity tilt
    // Fall back to `st.initial_cursor` before the first mouse move so the OS arrow never lingers!
    let cursor_pos = pointer.unwrap_or_else(|| initial_cursor_logical(st, screen));
    draw_animated_cursor(ctx, p, cursor_pos, drag_spring, dim_k);
}

pub fn selection_pixel_bounds(sel: Rect, screen: Rect, img_w: u32, img_h: u32) -> (u32, u32, u32, u32) {
    let sw = screen.width().max(1.0);
    let sh = screen.height().max(1.0);
    let u0 = ((sel.min.x - screen.min.x) / sw).clamp(0.0, 1.0);
    let v0 = ((sel.min.y - screen.min.y) / sh).clamp(0.0, 1.0);
    let u1 = ((sel.max.x - screen.min.x) / sw).clamp(0.0, 1.0);
    let v1 = ((sel.max.y - screen.min.y) / sh).clamp(0.0, 1.0);
    let x0 = (u0 * img_w as f32).round() as u32;
    let y0 = (v0 * img_h as f32).round() as u32;
    let x1 = (u1 * img_w as f32).round() as u32;
    let y1 = (v1 * img_h as f32).round() as u32;
    (x0, y0, x1, y1)
}

fn selection_pixel_size(sel: Rect, screen: Rect, img_w: u32, img_h: u32) -> (u32, u32) {
    let (x0, y0, x1, y1) = selection_pixel_bounds(sel, screen, img_w, img_h);
    (x1.saturating_sub(x0), y1.saturating_sub(y0))
}

fn draw_glowing_dotted_edge(p: &egui::Painter, a: Pos2, b: Pos2, phase: f32) {
    let delta = b - a;
    let len = delta.length();
    if len < 1.0 {
        return;
    }
    let dir = delta / len;
    let dash = 5.0_f32;
    let gap = 4.0_f32;
    let step = dash + gap;

    let glow_wide = Stroke::new(5.5_f32, theme::accent_glow(36));
    let glow_mid = Stroke::new(3.0_f32, theme::accent_glow(92));
    let core = Stroke::new(1.5_f32, Color32::from_rgb(132, 255, 184));

    let mut dist = -(phase.rem_euclid(step));
    while dist < len {
        let s0 = dist.max(0.0);
        let s1 = (dist + dash).min(len);
        if s1 > s0 {
            let p0 = a + dir * s0;
            let p1 = a + dir * s1;
            p.line_segment([p0, p1], glow_wide);
            p.line_segment([p0, p1], glow_mid);
            p.line_segment([p0, p1], core);
        }
        dist += step;
    }
}

/// Crisp Snipping-Tool-style dotted selection rectangle in luminous glowing mint-green.
fn draw_glowing_dotted_rect(p: &egui::Painter, r: Rect, elapsed_s: f32) {
    let phase = elapsed_s * 16.0;
    let tl = pos2(r.min.x.round() + 0.5, r.min.y.round() + 0.5);
    let tr = pos2(r.max.x.round() + 0.5, r.min.y.round() + 0.5);
    let br = pos2(r.max.x.round() + 0.5, r.max.y.round() + 0.5);
    let bl = pos2(r.min.x.round() + 0.5, r.max.y.round() + 0.5);

    draw_glowing_dotted_edge(p, tl, tr, phase);
    draw_glowing_dotted_edge(p, tr, br, phase);
    draw_glowing_dotted_edge(p, br, bl, phase);
    draw_glowing_dotted_edge(p, bl, tl, phase);
}

fn draw_size_badge(
    ctx: &egui::Context,
    p: &egui::Painter,
    sel: Rect,
    mon: Rect,
    pw: u32,
    ph: u32,
    elapsed_s: f32,
    alpha: f32,
) {
    let label = format!("{pw} × {ph}");
    let font = FontId::new(12.5, FontFamily::Name("sb".into()));
    let txt_col = Color32::WHITE.gamma_multiply(alpha);
    let galley = p.layout_no_wrap(label, font, txt_col);
    let pad = vec2(15.0, 6.0);
    let size = galley.size() + pad * 2.0;

    let mut target_x = sel.min.x;
    let mut target_y = sel.min.y - size.y - 12.0;
    if target_y < mon.min.y + 12.0 {
        target_y = sel.max.y + 12.0;
    }
    if target_y + size.y > mon.max.y - 12.0 {
        target_y = sel.min.y + 12.0;
    }
    target_x = target_x.clamp(mon.min.x + 12.0, (mon.max.x - size.x - 12.0).max(mon.min.x + 12.0));

    let gx = anim::glide(ctx, Id::new("sh_badge_x"), target_x, false);
    let gy = anim::glide(ctx, Id::new("sh_badge_y"), target_y, false);
    let gw = anim::glide(ctx, Id::new("sh_badge_w"), size.x, false);
    let badge = Rect::from_min_size(pos2(gx, gy), vec2(gw, size.y));

    // Same fluid animated green pill + smooth subtle glow as the top "Drag to capture" pill
    vignette_gl::paint_fluid_pill(p, badge, elapsed_s, alpha);

    let text_pos = pos2(
        badge.center().x - galley.size().x * 0.5,
        badge.center().y - galley.size().y * 0.5,
    );
    p.galley(text_pos, galley, txt_col);
}

fn map_monitor(m: platform::Rect, st: &OverlayState, screen: Rect) -> Rect {
    let iw = st.img_w.max(1) as f32;
    let ih = st.img_h.max(1) as f32;
    let x0 = screen.min.x + ((m.left - st.vx) as f32 / iw) * screen.width();
    let y0 = screen.min.y + ((m.top - st.vy) as f32 / ih) * screen.height();
    let x1 = screen.min.x + ((m.right - st.vx) as f32 / iw) * screen.width();
    let y1 = screen.min.y + ((m.bottom - st.vy) as f32 / ih) * screen.height();
    Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
}

fn all_monitors_logical(st: &OverlayState, screen: Rect) -> Vec<Rect> {
    if st.monitors.is_empty() {
        return vec![screen];
    }
    st.monitors.iter().copied().map(|m| map_monitor(m, st, screen)).collect()
}

fn monitor_containing_point(st: &OverlayState, screen: Rect, pt: Pos2) -> Rect {
    for m in all_monitors_logical(st, screen) {
        if m.contains(pt) {
            return m;
        }
    }
    screen
}

fn active_monitor_logical(st: &OverlayState, screen: Rect) -> Rect {
    let (cx, cy) = st.initial_cursor;
    let chosen = st
        .monitors
        .iter()
        .copied()
        .find(|m| cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom)
        .or_else(|| st.monitors.first().copied());
    match chosen {
        Some(m) => map_monitor(m, st, screen),
        None => screen,
    }
}

/// True capsule pill with subtle fluid animated green background and crisp 2-line white text.
fn draw_hint_pill(p: &egui::Painter, mon: Rect, alpha: f32, elapsed_s: f32) {
    let main_col = Color32::WHITE.gamma_multiply(alpha);
    let sub_col = Color32::from_rgba_unmultiplied(245, 255, 250, (215.0 * alpha) as u8);

    let main_font = FontId::new(14.0, FontFamily::Name("sb".into()));
    let sub_font = FontId::new(10.5, FontFamily::Proportional);

    let g_main = p.layout_no_wrap("Drag to capture".into(), main_font, main_col);
    let g_sub = p.layout_no_wrap("Esc to cancel".into(), sub_font, sub_col);

    let line_gap = 1.5;
    let text_w = g_main.size().x.max(g_sub.size().x);
    let text_h = g_main.size().y + line_gap + g_sub.size().y;

    let pad_x = 24.0;
    let pad_y = 9.0;
    let size = vec2(text_w + pad_x * 2.0, text_h + pad_y * 2.0);
    let rise = (1.0 - alpha) * 8.0;
    let center = pos2(mon.center().x, mon.min.y + 42.0 - rise);
    let rect = Rect::from_center_size(center, size);

    // Fluid animated green pill shader with smooth exponential outer glow (zero echo ring)
    vignette_gl::paint_fluid_pill(p, rect, elapsed_s, alpha);

    // Centered 2-line white text
    let main_w = g_main.size().x;
    let main_h = g_main.size().y;
    let sub_w = g_sub.size().x;
    let top_y = rect.center().y - text_h * 0.5;
    p.galley(pos2(rect.center().x - main_w * 0.5, top_y), g_main, main_col);
    p.galley(
        pos2(rect.center().x - sub_w * 0.5, top_y + main_h + line_gap),
        g_sub,
        sub_col,
    );
}

fn draw_stats_hud(ctx: &egui::Context, p: &egui::Painter, mon: Rect, st: &OverlayState) {
    let dt_ms = ctx.input(|i| i.stable_dt) * 1000.0;
    let ram = platform::working_set_mb();
    let text = format!(
        "Capture: {:.1} ms  |  Frame: {:.1} ms  |  Desktop: {}×{}  |  RAM: {:.1} MB",
        st.capture_ms, dt_ms, st.img_w, st.img_h, ram
    );
    let font = FontId::proportional(11.5);
    let galley = p.layout_no_wrap(text, font, theme::txt_dim());
    let pad = vec2(10.0, 6.0);
    let size = galley.size() + pad * 2.0;
    let rect = Rect::from_min_size(pos2(mon.min.x + 16.0, mon.min.y + 16.0), size);
    p.rect_filled(rect, Rounding::same(8.0), theme::pill_bg());
    p.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0_f32, theme::pill_border()));
    p.galley(rect.min + pad, galley, theme::txt_dim());
}

fn initial_cursor_logical(st: &OverlayState, screen: Rect) -> Pos2 {
    let (cx, cy) = st.initial_cursor;
    let iw = st.img_w.max(1) as f32;
    let ih = st.img_h.max(1) as f32;
    let x = screen.min.x + ((cx - st.vx) as f32 / iw) * screen.width();
    let y = screen.min.y + ((cy - st.vy) as f32 / ih) * screen.height();
    pos2(x, y)
}

/// SDF pure-white vector pointer with crisp rounded thin mint-green outline, smooth single-pass
/// drop-shadow glow (zero vertex lumps), and satisfying horizontal velocity tilt pivoted at `(0, 0)`.
fn draw_animated_cursor(
    ctx: &egui::Context,
    p: &egui::Painter,
    pos: Pos2,
    drag_k: f32,
    alpha: f32,
) {
    // Compute horizontal velocity tilt (left/right flick smoothly tilts the cursor, springs back at rest)
    let prev_id = Id::new("sh_cur_prev_x");
    let prev_x: f32 = ctx.data(|d| d.get_temp(prev_id)).unwrap_or(pos.x);
    ctx.data_mut(|d| d.insert_temp(prev_id, pos.x));

    let dt = ctx.input(|i| i.stable_dt).clamp(0.001, 0.05);
    let vx = (pos.x - prev_x) / dt;
    let target_tilt = (vx * 0.00028).clamp(-0.38, 0.38);
    let tilt = anim::glide(ctx, Id::new("sh_cur_tilt"), target_tilt, false);

    let scale = 1.32 * (1.0 - 0.08 * drag_k);
    vignette_gl::paint_cursor(p, pos, tilt, scale, alpha);
}
