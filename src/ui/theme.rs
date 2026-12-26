use std::fs;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Response,
    RichText, Sense, Stroke, TextStyle, Vec2, Visuals,
};

use crate::ui::icons::{paint_icon, Icon};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub fonts_ready: bool,
    pub canvas: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub elevated: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub inset: Color32,
    pub border_subtle: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub specular: Color32,

    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_dim: Color32,
    pub accent_border: Color32,
    pub accent_ink: Color32,

    pub emerald: Color32,
    pub emerald_dim: Color32,
    pub emerald_border: Color32,

    pub crimson: Color32,
    pub crimson_dim: Color32,
    pub crimson_border: Color32,

    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub text_disabled: Color32,
    pub scrim: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            fonts_ready: false,
            canvas: Color32::from_rgb(10, 12, 16), // #0A0C10 matte carbon
            sidebar: Color32::from_rgb(14, 17, 23), // #0E1117 cab bezel
            surface: Color32::from_rgb(20, 24, 33), // #141821 primary card
            surface_alt: Color32::from_rgb(15, 19, 26), // #0F131A recessed row
            elevated: Color32::from_rgb(27, 33, 46), // #1B212E button / control
            hover: Color32::from_rgb(35, 43, 59),  // #232B3B hover lift
            selected: Color32::from_rgb(30, 38, 53), // #1E2635 selected state
            inset: Color32::from_rgb(8, 10, 14),   // #080A0E input / track
            border_subtle: Color32::from_rgb(30, 36, 50), // #1E2432
            border: Color32::from_rgb(41, 49, 66), // #293142
            border_strong: Color32::from_rgb(60, 72, 96), // #3C4860
            specular: Color32::from_rgba_premultiplied(255, 255, 255, 14),

            // Locked Highway Amber signal
            accent: Color32::from_rgb(245, 158, 11), // #F59E0B
            accent_hover: Color32::from_rgb(251, 191, 36), // #FBBF24
            accent_dim: Color32::from_rgb(36, 27, 14), // clean warm dark tint
            accent_border: Color32::from_rgb(138, 92, 18), // luminous amber hairline
            accent_ink: Color32::from_rgb(11, 13, 18), // >10:1 on amber

            emerald: Color32::from_rgb(16, 185, 129), // #10B981
            emerald_dim: Color32::from_rgb(13, 35, 31),
            emerald_border: Color32::from_rgb(22, 110, 82),

            crimson: Color32::from_rgb(244, 63, 94), // #F43F5E
            crimson_dim: Color32::from_rgb(44, 17, 25),
            crimson_border: Color32::from_rgb(153, 38, 60),

            text_primary: Color32::from_rgb(241, 245, 249), // #F1F5F9
            text_secondary: Color32::from_rgb(180, 194, 212), // #B4C2D4
            text_muted: Color32::from_rgb(124, 141, 166),   // #7C8DA6 (>= 5.0:1 on surface)
            text_disabled: Color32::from_rgb(68, 79, 98),
            scrim: Color32::from_rgba_unmultiplied(4, 6, 10, 178),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            fonts_ready: false,
            canvas: Color32::from_rgb(241, 244, 248), // #F1F4F8 dispatch paper
            sidebar: Color32::from_rgb(232, 237, 244), // #E8EDF4
            surface: Color32::from_rgb(255, 255, 255), // #FFFFFF
            surface_alt: Color32::from_rgb(247, 249, 252), // #F7F9FC
            elevated: Color32::from_rgb(236, 241, 247), // #ECF1F7
            hover: Color32::from_rgb(224, 232, 242),  // #E0E8F2
            selected: Color32::from_rgb(254, 243, 199), // warm amber highlight
            inset: Color32::from_rgb(234, 239, 246),  // #EAEFF6
            border_subtle: Color32::from_rgb(222, 229, 239),
            border: Color32::from_rgb(203, 213, 226),
            border_strong: Color32::from_rgb(148, 163, 184),
            specular: Color32::from_rgba_premultiplied(255, 255, 255, 200),

            accent: Color32::from_rgb(154, 77, 0), // #9A4D00 (>= 5.2:1 on white & accent_dim)
            accent_hover: Color32::from_rgb(124, 60, 0), // #7C3C00
            accent_dim: Color32::from_rgb(254, 243, 199),
            accent_border: Color32::from_rgb(180, 83, 9),
            accent_ink: Color32::from_rgb(255, 255, 255),

            emerald: Color32::from_rgb(4, 108, 78), // #046C4E (>= 5.4:1 on emerald_dim)
            emerald_dim: Color32::from_rgb(209, 250, 229),
            emerald_border: Color32::from_rgb(16, 150, 105),

            crimson: Color32::from_rgb(190, 18, 60), // #BE123C (>= 5.2:1 on crimson_dim)
            crimson_dim: Color32::from_rgb(255, 228, 230),
            crimson_border: Color32::from_rgb(225, 29, 72),

            text_primary: Color32::from_rgb(15, 23, 42), // #0F172A
            text_secondary: Color32::from_rgb(51, 65, 85), // #334155
            text_muted: Color32::from_rgb(91, 107, 130), // #5B6B82
            text_disabled: Color32::from_rgb(156, 168, 184),
            scrim: Color32::from_rgba_unmultiplied(15, 23, 42, 120),
        }
    }
    pub fn display_family(&self) -> FontFamily {
        if self.fonts_ready {
            FontFamily::Name("display".into())
        } else {
            FontFamily::Proportional
        }
    }

    pub fn semibold_family(&self) -> FontFamily {
        if self.fonts_ready {
            FontFamily::Name("semibold".into())
        } else {
            FontFamily::Proportional
        }
    }

    pub fn mono_bold_family(&self) -> FontFamily {
        if self.fonts_ready {
            FontFamily::Name("mono_bold".into())
        } else {
            FontFamily::Monospace
        }
    }

    pub fn display(&self, text: impl Into<String>, size: f32, color: Color32) -> RichText {
        let rt = RichText::new(text)
            .font(FontId::new(size, self.display_family()))
            .color(color);
        if self.fonts_ready {
            rt
        } else {
            rt.strong()
        }
    }

    pub fn semibold(&self, text: impl Into<String>, size: f32, color: Color32) -> RichText {
        let rt = RichText::new(text)
            .font(FontId::new(size, self.semibold_family()))
            .color(color);
        if self.fonts_ready {
            rt
        } else {
            rt.strong()
        }
    }

    pub fn mono_bold(&self, text: impl Into<String>, size: f32, color: Color32) -> RichText {
        let rt = RichText::new(text)
            .font(FontId::new(size, self.mono_bold_family()))
            .color(color);
        if self.fonts_ready {
            rt
        } else {
            rt.strong()
        }
    }
}

pub fn palette(ctx: &egui::Context) -> Palette {
    let mut p = if ctx.style().visuals.dark_mode {
        Palette::dark()
    } else {
        Palette::light()
    };
    p.fonts_ready = ctx.data(|d| {
        d.get_temp::<bool>(egui::Id::new("hp_fonts_ready"))
            .unwrap_or(false)
    });
    p
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let mut load_font = |key: &str, candidates: &[String]| -> bool {
        for p in candidates {
            if let Ok(bytes) = fs::read(p) {
                fonts
                    .font_data
                    .insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
                return true;
            }
        }
        false
    };

    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    let win_font = |name: &str| format!("{windir}\\Fonts\\{name}");

    let has_ui = load_font(
        "win_ui",
        &[
            win_font("segoeui.ttf"),
            win_font("SegUIVar.ttf"),
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".to_string(),
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationSans-Regular.ttf".to_string(),
        ],
    );
    let has_sb = load_font(
        "win_sb",
        &[
            win_font("seguisb.ttf"),
            win_font("segoeuib.ttf"),
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf".to_string(),
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationSans-Bold.ttf".to_string(),
        ],
    );
    let has_disp = load_font(
        "win_display",
        &[
            win_font("bahnschrift.ttf"),
            win_font("segoeuib.ttf"),
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationSans-Bold.ttf".to_string(),
        ],
    );
    let has_mono = load_font(
        "win_mono",
        &[
            win_font("CascadiaMono.ttf"),
            win_font("consola.ttf"),
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationMono-Regular.ttf".to_string(),
        ],
    );
    let has_mono_b = load_font(
        "win_mono_bold",
        &[
            win_font("consolab.ttf"),
            win_font("CascadiaMono.ttf"),
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf".to_string(),
            "/usr/share/fonts/liberation/LiberationMono-Bold.ttf".to_string(),
        ],
    );

    let mut cjk_names = Vec::new();
    let cjk_candidates = [
        ("cjk_msyh", win_font("msyh.ttc")),
        ("cjk_yugoth", win_font("YuGothR.ttc")),
        ("cjk_malgun", win_font("malgun.ttf")),
        ("cjk_simsun", win_font("simsun.ttc")),
        (
            "cjk_noto",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".to_string(),
        ),
    ];
    for (name, path) in cjk_candidates {
        if let Ok(bytes) = fs::read(&path) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            cjk_names.push(name.to_owned());
        }
    }

    if has_ui {
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, "win_ui".to_owned());
        }
    }
    if has_mono {
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
            fam.insert(0, "win_mono".to_owned());
        }
    }

    let base_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let base_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let mut sb_chain = Vec::new();
    if has_sb {
        sb_chain.push("win_sb".to_owned());
    }
    sb_chain.extend(base_prop.iter().cloned());
    sb_chain.extend(cjk_names.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), sb_chain);

    let mut disp_chain = Vec::new();
    if has_disp {
        disp_chain.push("win_display".to_owned());
    }
    if has_sb {
        disp_chain.push("win_sb".to_owned());
    }
    disp_chain.extend(base_prop.iter().cloned());
    disp_chain.extend(cjk_names.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("display".into()), disp_chain);

    let mut mb_chain = Vec::new();
    if has_mono_b {
        mb_chain.push("win_mono_bold".to_owned());
    }
    mb_chain.extend(base_mono.iter().cloned());
    mb_chain.extend(cjk_names.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("mono_bold".into()), mb_chain);

    for name in &cjk_names {
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            fam.push(name.clone());
        }
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
            fam.push(name.clone());
        }
    }

    ctx.set_fonts(fonts);
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("hp_fonts_ready"), true));
}

pub fn apply_theme(ctx: &egui::Context, light_mode: bool) {
    let mut p = if light_mode {
        Palette::light()
    } else {
        Palette::dark()
    };
    p.fonts_ready = ctx.data(|d| {
        d.get_temp::<bool>(egui::Id::new("hp_fonts_ready"))
            .unwrap_or(false)
    });

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = Margin::same(18);
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.bar_inner_margin = 4.0;
    style.spacing.scroll.floating = true;

    style
        .text_styles
        .insert(TextStyle::Heading, FontId::new(23.0, p.display_family()));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::new(12.5, p.semibold_family()));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.5));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));

    let mut visuals = if light_mode {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    visuals.panel_fill = p.canvas;
    visuals.window_fill = p.sidebar;
    visuals.extreme_bg_color = p.inset;
    visuals.faint_bg_color = p.surface_alt;
    visuals.window_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.override_text_color = Some(p.text_primary);

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_secondary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.elevated;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = p.hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = p.selected;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = p.accent_dim;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);

    style.visuals = visuals;
    ctx.set_style(style);
}

pub fn primary_button<'a>(ctx: &egui::Context, label: &'a str) -> egui::Button<'a> {
    let p = palette(ctx);
    egui::Button::new(p.semibold(label, 12.5, p.accent_ink))
        .fill(p.accent)
        .stroke(Stroke::new(1.0_f32, p.accent_hover))
        .corner_radius(CornerRadius::same(8))
}

pub fn secondary_button<'a>(ctx: &egui::Context, label: &'a str) -> egui::Button<'a> {
    let p = palette(ctx);
    egui::Button::new(p.semibold(label, 12.5, p.text_primary))
        .fill(p.elevated)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(8))
}

pub fn emerald_button<'a>(ctx: &egui::Context, label: &'a str) -> egui::Button<'a> {
    let p = palette(ctx);
    egui::Button::new(p.semibold(label, 12.5, p.emerald))
        .fill(p.emerald_dim)
        .stroke(Stroke::new(1.0_f32, p.emerald_border))
        .corner_radius(CornerRadius::same(8))
}

pub fn danger_button<'a>(ctx: &egui::Context, label: &'a str) -> egui::Button<'a> {
    let p = palette(ctx);
    egui::Button::new(p.semibold(label, 12.5, p.crimson))
        .fill(p.crimson_dim)
        .stroke(Stroke::new(1.0_f32, p.crimson_border))
        .corner_radius(CornerRadius::same(8))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActionVariant {
    Primary,
    Secondary,
    Emerald,
}

pub fn icon_action_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    variant: ActionVariant,
    enabled: bool,
) -> Response {
    let p = palette(ui.ctx());
    let (bg, bg_hover, border, border_hover, fg) = match variant {
        ActionVariant::Primary => (
            p.accent,
            p.accent_hover,
            p.accent,
            p.accent_hover,
            p.accent_ink,
        ),
        ActionVariant::Secondary => (
            p.elevated,
            p.hover,
            p.border,
            p.border_strong,
            p.text_primary,
        ),
        ActionVariant::Emerald => (
            p.emerald_dim,
            p.emerald_dim,
            p.emerald_border,
            p.emerald,
            p.emerald,
        ),
    };

    let font_id = FontId::new(12.5, p.semibold_family());
    let galley = ui.painter().layout_no_wrap(label.to_string(), font_id, fg);
    let pad_x = 11.0;
    let icon_sz = 14.0;
    let gap = 6.0;
    let width = pad_x * 2.0 + icon_sz + gap + galley.size().x;
    let height = 31.0;

    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(width, height),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));

    if ui.is_rect_visible(rect) {
        let hovered = enabled && resp.hovered();
        let fill = if !enabled {
            p.surface_alt
        } else if hovered {
            bg_hover
        } else {
            bg
        };
        let stroke_col = if !enabled {
            p.border_subtle
        } else if hovered {
            border_hover
        } else {
            border
        };
        let text_col = if !enabled { p.text_disabled } else { fg };

        ui.painter().rect_filled(rect, 8.0, fill);
        if enabled && variant == ActionVariant::Secondary {
            ui.painter().line_segment(
                [
                    egui::pos2(rect.left() + 8.0, rect.top() + 1.0),
                    egui::pos2(rect.right() - 8.0, rect.top() + 1.0),
                ],
                Stroke::new(1.0_f32, p.specular),
            );
        }
        ui.painter().rect_stroke(
            rect,
            8.0,
            Stroke::new(1.0_f32, stroke_col),
            egui::StrokeKind::Inside,
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                9.5,
                Stroke::new(2.0_f32, p.accent),
                egui::StrokeKind::Outside,
            );
        }

        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + pad_x + icon_sz * 0.5, rect.center().y),
            Vec2::splat(icon_sz),
        );
        paint_icon(ui.painter(), icon_rect, icon, text_col);

        let text_pos = egui::pos2(
            rect.left() + pad_x + icon_sz + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        let final_galley = ui.painter().layout_no_wrap(
            label.to_string(),
            FontId::new(12.5, p.semibold_family()),
            text_col,
        );
        ui.painter().galley(text_pos, final_galley, text_col);
    }

    resp
}

pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str)],
    full_width: bool,
) -> bool {
    let p = palette(ui.ctx());
    let mut changed = false;
    let height = 30.0;
    let count = options.len().max(1);
    let measured: Vec<f32> = options
        .iter()
        .map(|(_, lbl)| {
            let g = ui.painter().layout_no_wrap(
                (*lbl).to_string(),
                FontId::new(12.0, p.semibold_family()),
                p.text_primary,
            );
            (g.size().x + 24.0).max(46.0)
        })
        .collect();
    let total_width = if full_width {
        ui.available_width().max(120.0)
    } else {
        measured.iter().sum::<f32>() + 6.0
    };

    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_width, height), Sense::hover());
    ui.painter().rect_filled(track_rect, 8.0, p.inset);
    ui.painter().rect_stroke(
        track_rect,
        8.0,
        Stroke::new(1.0_f32, p.border_subtle),
        egui::StrokeKind::Inside,
    );

    let inner = track_rect.shrink(3.0);
    let mut cursor_x = inner.left();

    for (idx, (val, lbl)) in options.iter().enumerate() {
        let seg_w = if full_width {
            inner.width() / count as f32
        } else {
            measured[idx]
        };
        let seg_rect = egui::Rect::from_min_size(
            egui::pos2(cursor_x, inner.top()),
            Vec2::new(seg_w, inner.height()),
        );
        cursor_x += seg_w;
        let resp = ui.interact(seg_rect, ui.id().with(("seg", idx, *lbl)), Sense::click());
        let active = *current == *val;
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, *lbl)
        });

        if active {
            ui.painter().rect_filled(seg_rect, 6.0, p.elevated);
            ui.painter().rect_stroke(
                seg_rect,
                6.0,
                Stroke::new(1.0_f32, p.accent_border),
                egui::StrokeKind::Inside,
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(seg_rect, 6.0, p.surface);
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                seg_rect.expand(1.0),
                7.0,
                Stroke::new(2.0_f32, p.accent),
                egui::StrokeKind::Outside,
            );
        }

        let fg = if active {
            p.accent
        } else if resp.hovered() {
            p.text_primary
        } else {
            p.text_muted
        };
        let galley = ui.painter().layout_no_wrap(
            (*lbl).to_string(),
            FontId::new(12.0, p.semibold_family()),
            fg,
        );
        ui.painter()
            .galley(seg_rect.center() - galley.size() * 0.5, galley, fg);

        if resp.clicked() && !active {
            *current = *val;
            changed = true;
        }
    }

    changed
}

pub fn quiet_badge(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = palette(ui.ctx());
    pill_badge(ui, text, p.text_secondary, p.inset, p.border_subtle)
}

pub fn pill_badge(
    ui: &mut egui::Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) -> egui::Response {
    let p = palette(ui.ctx());
    let font_id = FontId::new(10.5, p.semibold_family());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font_id, fg);
    let size = Vec2::new(galley.size().x + 14.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 6.0, bg);
        ui.painter().rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        ui.painter()
            .galley(rect.center() - galley.size() * 0.5, galley, fg);
    }
    resp
}

pub fn clickable_badge(
    ui: &mut egui::Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) -> Response {
    let p = palette(ui.ctx());
    let font_id = FontId::new(10.5, p.semibold_family());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font_id, fg);
    let size = Vec2::new(galley.size().x + 14.0, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 6.0, bg);
        let stroke_w = if resp.hovered() { 1.4_f32 } else { 1.0_f32 };
        ui.painter().rect_stroke(
            rect,
            6.0,
            Stroke::new(stroke_w, if resp.hovered() { fg } else { border }),
            egui::StrokeKind::Inside,
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                7.5,
                Stroke::new(2.0_f32, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        ui.painter()
            .galley(rect.center() - galley.size() * 0.5, galley, fg);
    }
    resp
}

pub fn kpi_tile(ui: &mut egui::Ui, value: &str, label: &str, value_color: Color32) {
    let p = palette(ui.ctx());
    egui::Frame::NONE
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(p.display(value, 22.0, value_color));
            ui.label(RichText::new(label).size(11.5).color(p.text_muted));
        });
}

pub fn card_frame(ctx: &egui::Context) -> egui::Frame {
    let p = palette(ctx);
    egui::Frame::NONE
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(Margin::same(14))
}

pub fn toggle_switch(ui: &mut egui::Ui, id: egui::Id, on: bool) -> Response {
    let p = palette(ui.ctx());
    let desired_size = Vec2::new(38.0, 21.0);
    let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, ""));
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(id, on);
        let bg = if on { p.emerald } else { p.elevated };
        let border = if on {
            p.emerald
        } else if response.hovered() {
            p.border_strong
        } else {
            p.border
        };
        let radius = rect.height() * 0.5;
        ui.painter().rect_filled(rect, radius, bg);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                radius + 1.5,
                Stroke::new(2.0_f32, p.accent),
                egui::StrokeKind::Outside,
            );
        }
        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let center = egui::pos2(circle_x, rect.center().y);
        let thumb_color = if on {
            Color32::from_rgb(255, 255, 255)
        } else if p.dark {
            Color32::from_rgb(203, 213, 225)
        } else {
            Color32::from_rgb(100, 116, 139)
        };
        ui.painter()
            .circle_filled(center, radius - 3.0, thumb_color);
    }
    response
}

pub fn modal_backdrop(ctx: &egui::Context) {
    let p = palette(ctx);
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new("modal_backdrop_scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let _ = ui.allocate_response(screen.size(), Sense::click());
            ui.painter().rect_filled(screen, 0.0, p.scrim);
        });
}
