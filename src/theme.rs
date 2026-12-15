use eframe::egui::Color32;

pub fn chrome() -> Color32 {
    Color32::from_rgb(10, 14, 13)
}

pub fn pill_bg() -> Color32 {
    Color32::from_rgba_unmultiplied(14, 20, 18, 232)
}

pub fn pill_border() -> Color32 {
    Color32::from_rgba_unmultiplied(130, 255, 185, 48)
}

pub fn txt_dim() -> Color32 {
    Color32::from_rgb(156, 178, 166)
}

pub fn accent_glow(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(96, 242, 160, alpha)
}

pub fn veil(alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(5, 9, 8, a)
}
