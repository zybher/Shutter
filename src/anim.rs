use eframe::egui;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// 0 = Full, 1 = Subtle, 2 = Off
pub static ANIM: AtomicU8 = AtomicU8::new(0);

/// Every animation duration is multiplied by this. 0 = jump straight to end.
pub fn anim_k() -> f32 {
    match ANIM.load(Relaxed) {
        0 => 1.0,
        1 => 0.55,
        _ => 0.0,
    }
}

pub fn cubic_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease(ctx: &egui::Context, id: egui::Id, on: bool, dur: f32) -> f32 {
    ctx.animate_bool_with_time_and_easing(id, on, dur * anim_k(), egui::emath::easing::cubic_out)
}

/// Critically damped spring (no overshoot, keeps velocity on reversal — EGUI_GUIDE §5.3).
pub fn spring(ctx: &egui::Context, id: egui::Id, on: bool, omega: f32) -> f32 {
    let target = if on { 1.0 } else { 0.0 };
    let k = anim_k();
    if k == 0.0 {
        ctx.data_mut(|d| d.insert_temp(id, (target, 0.0f32)));
        return target;
    }
    let w = omega / k;
    let (mut x, mut v): (f32, f32) = ctx.data(|d| d.get_temp(id)).unwrap_or((target, 0.0));
    let dt = ctx.input(|i| i.stable_dt).min(0.05);
    let h = dt / 4.0;
    for _ in 0..4 {
        v += (w * w * (target - x) - 2.0 * w * v) * h;
        x += v * h;
    }
    if (target - x).abs() < 1e-3 && v.abs() < 1e-2 {
        x = target;
        v = 0.0;
    } else {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, (x, v)));
    x.clamp(0.0, 1.0)
}

const RATE: f32 = 22.0;

/// Exponential follow, frame-rate independent (EGUI_GUIDE §5.4).
/// Snaps in place when reappearing after being hidden so widgets never fly in from stale positions.
pub fn glide(ctx: &egui::Context, id: egui::Id, target: f32, snap: bool) -> f32 {
    let ak = anim_k();
    let pass = ctx.cumulative_pass_nr();
    let cur: Option<(f32, u64)> = ctx.data(|d| d.get_temp(id));
    let v = match cur {
        Some((c, last)) if !snap && ak > 0.0 && pass.saturating_sub(last) <= 1 => {
            let dt = ctx.input(|i| i.stable_dt).min(0.05);
            c + (target - c) * (1.0 - (-dt * RATE / ak).exp())
        }
        _ => target,
    };
    let v = if (v - target).abs() < 0.1 { target } else { v };
    ctx.data_mut(|d| d.insert_temp(id, (v, pass)));
    if v != target {
        ctx.request_repaint();
    }
    v
}
