use std::fs;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Response,
    Sense, Stroke, TextStyle, Vec2, Visuals,
};

pub const BG_ASPHALT: Color32 = Color32::from_rgb(11, 14, 20); // #0B0E14
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(17, 22, 32); // #111620
pub const BG_CAB: Color32 = Color32::from_rgb(22, 28, 40); // #161C28
pub const BG_CARD: Color32 = Color32::from_rgb(28, 36, 52); // #1C2434
pub const BG_SELECTED: Color32 = Color32::from_rgb(30, 39, 56); // #1E2738
pub const BG_INPUT: Color32 = Color32::from_rgb(9, 12, 17);
pub const BORDER: Color32 = Color32::from_rgb(35, 45, 63); // #232D3F
pub const BORDER_HOVER: Color32 = Color32::from_rgb(52, 67, 94); // #34435E

// Locked Primary Accent: Highway Amber
pub const AMBER: Color32 = Color32::from_rgb(245, 158, 11); // #F59E0B
pub const AMBER_DIM: Color32 = Color32::from_rgba_premultiplied(44, 30, 8, 255);

// Quiet Semantic Signals
pub const EMERALD: Color32 = Color32::from_rgb(16, 185, 129); // #10B981
pub const CRIMSON: Color32 = Color32::from_rgb(244, 63, 94); // #F43F5E
pub const CRIMSON_DIM: Color32 = Color32::from_rgba_premultiplied(52, 18, 24, 255);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249); // #F1F5F9
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(184, 197, 214); // #B8C5D6
pub const TEXT_MUTED: Color32 = Color32::from_rgb(110, 127, 150); // #6E7F96

fn install_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let prop_candidates = [
        "C:\\Windows\\Fonts\\SegUIVar.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
    ];
    for p in prop_candidates {
        if let Ok(bytes) = fs::read(p) {
            fonts
                .font_data
                .insert("win_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
                fam.insert(0, "win_ui".to_owned());
            }
            break;
        }
    }

    let mono_candidates = [
        "C:\\Windows\\Fonts\\CascadiaMono.ttf",
        "C:\\Windows\\Fonts\\consola.ttf",
    ];
    for p in mono_candidates {
        if let Ok(bytes) = fs::read(p) {
            fonts
                .font_data
                .insert("win_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
                fam.insert(0, "win_mono".to_owned());
            }
            break;
        }
    }

    let cjk_candidates = [
        ("cjk_msyh", "C:\\Windows\\Fonts\\msyh.ttc"),
        ("cjk_yugoth", "C:\\Windows\\Fonts\\YuGothR.ttc"),
        ("cjk_malgun", "C:\\Windows\\Fonts\\malgun.ttf"),
        ("cjk_simsun", "C:\\Windows\\Fonts\\simsun.ttc"),
    ];
    for (name, path) in cjk_candidates {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
                fam.push(name.to_owned());
            }
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
                fam.push(name.to_owned());
            }
        }
    }

    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context) {
    install_windows_fonts(ctx);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = Margin::same(18);

    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(22.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.5));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));

    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_ASPHALT;
    visuals.window_fill = BG_SIDEBAR;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_CARD;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.window_corner_radius = CornerRadius::same(12);

    visuals.widgets.noninteractive.bg_fill = BG_CAB;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_HOVER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(36, 46, 66);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = BG_SELECTED;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, AMBER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = AMBER_DIM;
    visuals.selection.stroke = Stroke::new(1.0_f32, AMBER);

    style.visuals = visuals;
    ctx.set_style(style);
}

pub fn primary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(
        egui::RichText::new(label)
            .color(Color32::from_rgb(12, 16, 22))
            .strong(),
    )
    .fill(AMBER)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(8))
}

pub fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).color(TEXT_PRIMARY))
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(8))
}

pub fn danger_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(label).color(CRIMSON).strong())
        .fill(CRIMSON_DIM)
        .stroke(Stroke::new(1.0_f32, CRIMSON))
        .corner_radius(CornerRadius::same(8))
}

pub fn quiet_badge(ui: &mut egui::Ui, text: &str) {
    pill_badge(ui, text, TEXT_SECONDARY, BG_INPUT, BORDER);
}

pub fn pill_badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32, border: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(10.5).color(fg).strong());
        });
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(BG_CAB)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

pub fn toggle_switch(ui: &mut egui::Ui, id: egui::Id, on: bool) -> Response {
    let desired_size = Vec2::new(36.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click());
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(id, on);
        let bg = if on {
            EMERALD
        } else {
            Color32::from_rgb(42, 52, 70)
        };
        let radius = rect.height() * 0.5;
        ui.painter().rect_filled(rect, radius, bg);
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = egui::pos2(circle_x, rect.center().y);
        ui.painter()
            .circle_filled(center, radius - 2.5, Color32::from_rgb(248, 250, 252));
    }
    response
}

pub fn modal_backdrop(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("modal_backdrop_scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let resp = ui.allocate_response(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 155));
            let _ = resp;
        });
}
