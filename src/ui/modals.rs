use std::collections::{HashMap, HashSet};

use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::downloads::{DownloadCandidate, DownloadKind};
use crate::ets2::engine::{open_external_url, Engine};
use crate::ets2::sii_crypto::decrypt_sii_bytes;
use crate::ets2::steam_api::extract_workshop_id_from_url;
use crate::types::{
    ApplyDiffResult, ConflictReport, ConvoyReadiness, GameId, ModInfo, ModSource, Modpack,
    ModpackItem, ShareExportResult, ShareImportPreview,
};
use crate::ui::load_order::render_mod_thumb;
use crate::ui::theme::{
    emerald_button, kpi_tile, modal_backdrop, palette, pill_badge, primary_button, quiet_badge,
    secondary_button, segmented_control,
};
use crate::ui::views::SourceFilterTab;

#[derive(Default)]
pub struct ShareModalState {
    pub open: bool,
    pub tab: ShareTab,
    pub include_links: bool,
    pub export_data: Option<ShareExportResult>,
    pub pack_name: String,
    pub hashing_progress: Option<(usize, usize)>,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum ShareTab {
    #[default]
    Code,
    Text,
    Json,
    ConvoyServer,
}

#[derive(Default)]
pub struct ArchiveBrowserState {
    pub open: bool,
    pub loaded_for: Option<String>,
    pub filter: String,
    pub selected_path: Option<String>,
    pub preview_text: Option<String>,
    pub preview_error: Option<String>,
}

#[derive(Default, Clone)]
pub struct ConflictDiffState {
    pub file_path: String,
    pub winner_name: String,
    pub overridden_name: String,
    pub lines: Vec<(char, String)>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct CompareMergeModalState {
    pub open: bool,
    pub other_pack_id: Option<String>,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum PasteMode {
    #[default]
    New,
    Replace,
    Reorder,
}

#[derive(Default)]
pub struct PasteModalState {
    pub open: bool,
    pub input: String,
    pub last_parsed_input: String,
    pub preview: Option<ShareImportPreview>,
    pub parse_error: Option<String>,
    pub mode: PasteMode,
    pub new_name: String,
    pub fetching_collection: bool,
    pub verifying_progress: Option<(usize, usize)>,
}

#[derive(Default)]
pub struct ApplyModalState {
    pub open: bool,
    pub profile_id: String,
    pub pack_id: String,
    pub game: GameId,
    pub pack_snapshot: Option<Modpack>,
    pub diff: Option<ApplyDiffResult>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct AddModsModalState {
    pub open: bool,
    pub query: String,
    pub source_filter: SourceFilterTab,
}

pub enum ModalAction {
    Notify(String, bool),
    ImportNewPack {
        name: String,
        items: Vec<ModpackItem>,
        game_version: Option<String>,
    },
    ReplaceActivePack(Vec<ModpackItem>),
    ReorderActivePack(Vec<String>),
    ApplyConfirmed {
        profile_id: String,
        pack_id: String,
    },
    AddModToPack(Box<ModInfo>),
    RemoveModFromPack(String),
    InstallLocalMods,
    FixSuggestedOrder,
    SaveModNote {
        package_id: String,
        note: String,
    },
    InstallDownload(usize),
    InstallAllDownloads,
    FetchWorkshopCollection(String),
    SwitchGame(GameId),
    CancelShareHashing,
    CancelPasteVerify,
    RecheckApplyStatus,
    MergeMissingBottom(Vec<ModpackItem>),
    PrependAsTopLayer(Vec<ModpackItem>),
}

pub fn render_share_modal(ctx: &egui::Context, state: &mut ShareModalState) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;

    egui::Window::new(format!("Share Load Order · {}", state.pack_name))
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                segmented_control(
                    ui,
                    &mut state.tab,
                    &[
                        (ShareTab::Code, "Share Code"),
                        (ShareTab::Text, "Discord / Reddit"),
                        (ShareTab::Json, ".haulpack.json"),
                        (ShareTab::ConvoyServer, "Convoy Server"),
                    ],
                    false,
                );

                if state.tab == ShareTab::Text {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut state.include_links, "Include Workshop URLs");
                    });
                }
            });

            if let Some((done, total)) = state.hashing_progress {
                egui::Frame::NONE
                    .fill(p.accent_dim)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(
                                format!(
                                    "Computing full SHA-256 Convoy fingerprints ({done}/{total})..."
                                ),
                                12.0,
                                p.accent,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                                        action = Some(ModalAction::CancelShareHashing);
                                    }
                                },
                            );
                        });
                    });
            }

            let mut display_text = match &state.export_data {
                None => "Generating...".to_string(),
                Some(d) => match state.tab {
                    ShareTab::Code => d.share_code.clone(),
                    ShareTab::Text => {
                        if state.include_links {
                            d.text_list_with_links.clone()
                        } else {
                            d.text_list.clone()
                        }
                    }
                    ShareTab::Json => d.json.clone(),
                    ShareTab::ConvoyServer => d.server_packages_sii.clone(),
                },
            };

            if state.tab == ShareTab::ConvoyServer {
                if let Some(ref d) = state.export_data {
                    if !d.server_packages_summary.is_empty() {
                        let is_warn = d.server_packages_summary.contains("WARNING");
                        pill_badge(
                            ui,
                            &d.server_packages_summary,
                            if is_warn { p.crimson } else { p.emerald },
                            if is_warn {
                                p.crimson_dim
                            } else {
                                p.emerald_dim
                            },
                            if is_warn {
                                p.crimson_border
                            } else {
                                p.emerald_border
                            },
                        );
                    }
                }
            }

            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut display_text)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(10),
                    );
                });

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(
                        "Top (#01) = highest priority. Friends can paste this into HaulPack.",
                    )
                    .size(11.5)
                    .color(p.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let has_export = state.export_data.is_some();
                    if ui
                        .add_enabled(has_export, primary_button(ctx, "Copy to Clipboard"))
                        .clicked()
                    {
                        match arboard::Clipboard::new() {
                            Ok(mut cb) => match cb.set_text(display_text.clone()) {
                                Ok(()) => {
                                    action = Some(ModalAction::Notify(
                                        "Copied load order to clipboard".into(),
                                        false,
                                    ));
                                }
                                Err(e) => {
                                    action = Some(ModalAction::Notify(
                                        format!("Clipboard copy failed: {e}"),
                                        true,
                                    ));
                                }
                            },
                            Err(e) => {
                                action = Some(ModalAction::Notify(
                                    format!("Clipboard unavailable: {e}"),
                                    true,
                                ));
                            }
                        }
                    }
                    if state.tab == ShareTab::ConvoyServer
                        && ui
                            .add_enabled(
                                has_export,
                                secondary_button(ctx, "Save server_packages.sii"),
                            )
                            .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("server_packages.sii")
                            .add_filter("SCS SII", &["sii"])
                            .save_file()
                        {
                            if let Err(e) = std::fs::write(&path, &display_text) {
                                action = Some(ModalAction::Notify(e.to_string(), true));
                            } else {
                                action = Some(ModalAction::Notify(
                                    "Saved server_packages.sii".into(),
                                    false,
                                ));
                            }
                        }
                    }
                    if state.tab == ShareTab::Json
                        && ui
                            .add_enabled(has_export, secondary_button(ctx, "Save .json"))
                            .clicked()
                    {
                        let slug: String = state
                            .pack_name
                            .to_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                            .collect();
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name(format!("{slug}.haulpack.json"))
                            .add_filter("HaulPack JSON", &["json"])
                            .save_file()
                        {
                            if let Err(e) = std::fs::write(&path, &display_text) {
                                action = Some(ModalAction::Notify(e.to_string(), true));
                            } else {
                                action =
                                    Some(ModalAction::Notify("Saved .haulpack.json".into(), false));
                            }
                        }
                    }
                });
            });
        });

    state.open = keep_open;
    action
}

pub fn render_paste_modal(
    ctx: &egui::Context,
    state: &mut PasteModalState,
    engine: &Engine,
    has_active_pack: bool,
    active_pack_name: Option<&str>,
) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *state = PasteModalState::default();
        return None;
    }
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;
    let mut close_now = false;

    if state.input != state.last_parsed_input {
        state.last_parsed_input = state.input.clone();
        if state.input.trim().is_empty() {
            state.preview = None;
            state.parse_error = None;
        } else {
            match engine.parse_share(&state.input) {
                Ok(prev) => {
                    if let Some(ref pn) = prev.pack_name {
                        state.new_name = crate::ets2::share_codec::sanitize_single_line(pn);
                    }
                    state.preview = Some(prev);
                    state.parse_error = None;
                }
                Err(e) => {
                    state.preview = None;
                    state.parse_error = Some(e);
                }
            }
        }
    }

    egui::Window::new("Paste or Import Load Order")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(700.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(
                        "Supports HAULPACK1:... codes, .haulpack.json, profile.sii, or Discord/Reddit lists.",
                    )
                    .size(11.5)
                    .color(p.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(secondary_button(ctx, "Load File")).clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Load Order", &["json", "txt", "sii"])
                            .pick_file()
                        {
                            match std::fs::read(&path) {
                                Ok(bytes) => {
                                    let is_sii = path
                                        .extension()
                                        .and_then(|e| e.to_str())
                                        .map(|e| e.eq_ignore_ascii_case("sii"))
                                        .unwrap_or(false)
                                        || bytes.starts_with(b"ScsC");
                                    if is_sii {
                                        match decrypt_sii_bytes(&bytes) {
                                            Ok(dec) => {
                                                state.input = dec.text;
                                                state.parse_error = None;
                                            }
                                            Err(e) => {
                                                state.parse_error =
                                                    Some(format!("Failed to read SII file: {e}"));
                                            }
                                        }
                                    } else {
                                        match String::from_utf8(bytes) {
                                            Ok(txt) => {
                                                state.input = txt;
                                                state.parse_error = None;
                                            }
                                            Err(e) => {
                                                state.parse_error = Some(format!(
                                                    "File is not valid UTF-8 text: {e}"
                                                ));
                                            }
                                        }
                                    }
                                }
                                Err(e) => {
                                    state.parse_error = Some(format!("Failed to read file: {e}"));
                                }
                            }
                        }
                    }
                    if ui.add(secondary_button(ctx, "Paste Clipboard")).clicked() {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            if let Ok(txt) = cb.get_text() {
                                state.input = txt;
                            }
                        }
                    }
                    if let Some(col_id) = extract_workshop_id_from_url(&state.input) {
                        let lbl = if state.fetching_collection {
                            "Fetching Collection..."
                        } else {
                            "Fetch Workshop Collection"
                        };
                        if ui
                            .add_enabled(!state.fetching_collection, emerald_button(ctx, lbl))
                            .clicked()
                        {
                            state.fetching_collection = true;
                            action = Some(ModalAction::FetchWorkshopCollection(col_id));
                        }
                    }
                });
            });

            egui::ScrollArea::vertical()
                .max_height(130.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut state.input)
                            .hint_text("Paste HAULPACK1:... share code, .haulpack.json, profile.sii active_mods, or numbered list...")
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(5),
                    );
                });

            if let Some(ref err) = state.parse_error {
                egui::Frame::NONE
                    .fill(p.crimson_dim)
                    .stroke(Stroke::new(1.0_f32, p.crimson_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(12.0).color(p.crimson));
                    });
            }

            if let Some((done, total)) = state.verifying_progress {
                egui::Frame::NONE
                    .fill(p.accent_dim)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(
                                format!(
                                    "Verifying local mod SHA-256 fingerprints ({done}/{total})..."
                                ),
                                12.0,
                                p.accent,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                                        action = Some(ModalAction::CancelPasteVerify);
                                    }
                                },
                            );
                        });
                    });
            }

            if let Some(ref prev) = state.preview {
                if prev.game_mismatch {
                    if let Some(expected_game) = prev.game {
                        egui::Frame::NONE
                            .fill(p.crimson_dim)
                            .stroke(Stroke::new(1.0_f32, p.crimson_border))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(9))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(p.semibold(
                                        format!(
                                            "Blocked: this share code is for {}. Switch to {} before importing.",
                                            expected_game.short_name(),
                                            expected_game.short_name()
                                        ),
                                        12.0,
                                        p.crimson,
                                    ));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .add(primary_button(
                                                    ctx,
                                                    &format!("Switch to {}", expected_game.short_name()),
                                                ))
                                                .clicked()
                                            {
                                                action = Some(ModalAction::SwitchGame(expected_game));
                                            }
                                        },
                                    );
                                });
                            });
                    }
                }
                let matched = prev.items.iter().filter(|i| i.status == "matched").count();
                let missing: Vec<_> = prev
                    .items
                    .iter()
                    .filter(|i| i.status == "missing")
                    .collect();
                let missing_required = missing
                    .iter()
                    .filter(|i| i.enabled && i.mp_optional != Some(true))
                    .count();
                let mismatch_count = prev
                    .items
                    .iter()
                    .filter(|i| i.enabled && (i.version_mismatch || i.fingerprint_mismatch))
                    .count();

                ui.horizontal_wrapped(|ui| {
                    pill_badge(
                        ui,
                        &prev.detected_format.to_uppercase(),
                        p.emerald,
                        p.emerald_dim,
                        p.emerald_border,
                    );
                    match prev.convoy_readiness {
                        ConvoyReadiness::Ready => {
                            pill_badge(
                                ui,
                                "Convoy Ready",
                                p.emerald,
                                p.emerald_dim,
                                p.emerald_border,
                            );
                        }
                        ConvoyReadiness::PartiallyVerified => {
                            let lbl = if prev.unverified_count > 0 {
                                format!("Partially Verified ({} unverified)", prev.unverified_count)
                            } else {
                                "Partially Verified".into()
                            };
                            pill_badge(ui, &lbl, p.accent, p.accent_dim, p.accent_border);
                        }
                        ConvoyReadiness::NotReady => {
                            pill_badge(
                                ui,
                                "Not Ready",
                                p.crimson,
                                p.crimson_dim,
                                p.crimson_border,
                            );
                        }
                    }
                    if prev.game_mismatch {
                        pill_badge(
                            ui,
                            "Wrong Game (ETS2/ATS)",
                            p.crimson,
                            p.crimson_dim,
                            p.crimson_border,
                        );
                    }
                    if prev.game_version_mismatch {
                        pill_badge(
                            ui,
                            "Game Version Mismatch",
                            p.crimson,
                            p.crimson_dim,
                            p.crimson_border,
                        );
                    }
                    ui.label(p.semibold(
                        format!("{matched} matched"),
                        12.0,
                        p.text_primary,
                    ));
                    if !missing.is_empty() {
                        ui.label(p.semibold(
                            format!("{} missing", missing.len()),
                            12.0,
                            p.accent,
                        ));
                    }
                    if mismatch_count > 0 {
                        ui.label(p.semibold(
                            format!("{mismatch_count} mismatch"),
                            12.0,
                            p.crimson,
                        ));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let missing_urls: Vec<&str> = missing
                            .iter()
                            .filter_map(|m| m.workshop_url.as_deref())
                            .collect();
                        if !missing_urls.is_empty() {
                            if ui
                                .add(emerald_button(ctx, "Open Missing in Workshop"))
                                .clicked()
                            {
                                let opened = missing_urls.len().min(10);
                                for u in missing_urls.iter().take(opened) {
                                    let _ = open_external_url(u);
                                }
                                if missing_urls.len() > 10 {
                                    let rem = missing_urls.len() - opened;
                                    action = Some(ModalAction::Notify(
                                        format!(
                                            "Opened first {opened} Workshop links ({rem} remaining; use Copy Missing Links for all)."
                                        ),
                                        false,
                                    ));
                                }
                            }
                            if ui.add(secondary_button(ctx, "Copy Missing Links")).clicked() {
                                match arboard::Clipboard::new() {
                                    Ok(mut cb) => match cb.set_text(missing_urls.join("\n")) {
                                        Ok(()) => {
                                            action = Some(ModalAction::Notify(
                                                format!(
                                                    "Copied {} Workshop link(s) to clipboard",
                                                    missing_urls.len()
                                                ),
                                                false,
                                            ));
                                        }
                                        Err(e) => {
                                            action = Some(ModalAction::Notify(
                                                format!("Clipboard copy failed: {e}"),
                                                true,
                                            ));
                                        }
                                    },
                                    Err(e) => {
                                        action = Some(ModalAction::Notify(
                                            format!("Clipboard unavailable: {e}"),
                                            true,
                                        ));
                                    }
                                }
                            }
                        }
                        if (missing_required > 0 || mismatch_count > 0 || prev.game_version_mismatch)
                            && ui
                                .add(secondary_button(ctx, "Copy Convoy Checklist"))
                                .clicked()
                        {
                            let mut lines = vec!["HaulPack Convoy Checklist:".to_string()];
                            if prev.game_version_mismatch {
                                lines.push(format!(
                                    "- [GAME] Pack expects game version {}",
                                    prev.game_version.as_deref().unwrap_or("?")
                                ));
                            }
                            for it in &prev.items {
                                if !it.enabled {
                                    continue;
                                }
                                if it.status == "missing" && it.mp_optional != Some(true) {
                                    let url = it.workshop_url.as_deref().unwrap_or("");
                                    lines.push(format!("- [MISSING] {} {url}", it.display_name));
                                } else if it.version_mismatch {
                                    let exp = it.expected_version.as_deref().unwrap_or("?");
                                    let act = it
                                        .matched_mod
                                        .as_ref()
                                        .map(|m| m.version.as_str())
                                        .unwrap_or("?");
                                    lines.push(format!(
                                        "- [VERSION] {}: have v{act}, need v{exp}",
                                        it.display_name
                                    ));
                                } else if it.fingerprint_mismatch {
                                    lines.push(format!(
                                        "- [HASH] {}: local file differs from host mod file",
                                        it.display_name
                                    ));
                                }
                            }
                            match arboard::Clipboard::new() {
                                Ok(mut cb) => match cb.set_text(lines.join("\n")) {
                                    Ok(()) => {
                                        action = Some(ModalAction::Notify(
                                            "Copied Convoy checklist to clipboard".into(),
                                            false,
                                        ));
                                    }
                                    Err(e) => {
                                        action = Some(ModalAction::Notify(
                                            format!("Clipboard copy failed: {e}"),
                                            true,
                                        ));
                                    }
                                },
                                Err(e) => {
                                    action = Some(ModalAction::Notify(
                                        format!("Clipboard unavailable: {e}"),
                                        true,
                                    ));
                                }
                            }
                        }
                    });
                });

                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (idx, item) in prev.items.iter().enumerate() {
                            egui::Frame::NONE
                                .fill(p.inset)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(Margin::symmetric(9, 5))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(p.mono_bold(
                                            format!("#{:02}", idx + 1),
                                            11.0,
                                            p.text_muted,
                                        ));
                                        if !item.enabled {
                                            quiet_badge(ui, "DISABLED");
                                        } else if item.status == "matched" {
                                            pill_badge(
                                                ui,
                                                "OK",
                                                p.emerald,
                                                p.emerald_dim,
                                                p.emerald_border,
                                            );
                                        } else if item.mp_optional == Some(true) {
                                            quiet_badge(ui, "OPTIONAL");
                                        } else {
                                            pill_badge(
                                                ui,
                                                "MISSING",
                                                p.accent,
                                                p.accent_dim,
                                                p.accent_border,
                                            );
                                        }
                                        if item.version_mismatch {
                                            let exp = item.expected_version.as_deref().unwrap_or("?");
                                            let act = item
                                                .matched_mod
                                                .as_ref()
                                                .map(|m| m.version.as_str())
                                                .unwrap_or("?");
                                            pill_badge(
                                                ui,
                                                &format!("v{act} != v{exp}"),
                                                p.crimson,
                                                p.crimson_dim,
                                                p.crimson_border,
                                            );
                                        }
                                        if item.fingerprint_mismatch {
                                            pill_badge(
                                                ui,
                                                "HASH DIFF",
                                                p.crimson,
                                                p.crimson_dim,
                                                p.crimson_border,
                                            );
                                        } else if item.unverified && item.enabled {
                                            quiet_badge(ui, "UNVERIFIED");
                                        }
                                        ui.label(
                                            RichText::new(&item.display_name)
                                                .size(12.5)
                                                .color(p.text_primary),
                                        );
                                        if item.status == "missing" {
                                            if let Some(ref url) = item.workshop_url {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if ui
                                                            .add(secondary_button(ctx, "Workshop"))
                                                            .clicked()
                                                        {
                                                            let _ = open_external_url(url);
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    });
                                });
                        }
                    });

                let replace_lbl = format!("Replace ({})", active_pack_name.unwrap_or("None"));
                if has_active_pack {
                    segmented_control(
                        ui,
                        &mut state.mode,
                        &[
                            (PasteMode::New, "Create New Pack"),
                            (PasteMode::Replace, replace_lbl.as_str()),
                            (PasteMode::Reorder, "Reorder Matching"),
                        ],
                        true,
                    );
                } else {
                    state.mode = PasteMode::New;
                }

                if state.mode == PasteMode::New {
                    ui.horizontal(|ui| {
                        ui.label(p.semibold("New Pack Name:", 12.0, p.text_secondary));
                        ui.add(
                            egui::TextEdit::singleline(&mut state.new_name)
                                .desired_width(320.0),
                        );
                    });
                }
            }

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_import = state
                    .preview
                    .as_ref()
                    .map(|pr| !pr.items.is_empty() && !pr.game_mismatch)
                    .unwrap_or(false);
                if ui
                    .add_enabled(can_import, primary_button(ctx, "Import Load Order"))
                    .clicked()
                {
                    if let Some(ref prev) = state.preview {
                        let items: Vec<ModpackItem> = prev
                            .items
                            .iter()
                            .enumerate()
                            .map(|(idx, i)| {
                                let slug: String = i
                                    .display_name
                                    .to_lowercase()
                                    .chars()
                                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                                    .collect();
                                let fallback_id = format!(
                                    "missing:{}_{}",
                                    slug.trim_matches('_').chars().take(40).collect::<String>(),
                                    idx
                                );
                                ModpackItem {
                                    package_id: i
                                        .matched_mod
                                        .as_ref()
                                        .map(|m| m.package_id.clone())
                                        .or_else(|| i.package_id.clone())
                                        .unwrap_or(fallback_id),
                                    display_name: i
                                        .matched_mod
                                        .as_ref()
                                        .map(|m| m.display_name.clone())
                                        .unwrap_or_else(|| i.display_name.clone()),
                                    enabled: i.enabled,
                                    source: i
                                        .matched_mod
                                        .as_ref()
                                        .map(|m| m.source.clone())
                                        .or_else(|| {
                                            if i.workshop_id.is_some() {
                                                Some(ModSource::Workshop)
                                            } else {
                                                Some(ModSource::Local)
                                            }
                                        }),
                                    workshop_id: i
                                        .matched_mod
                                        .as_ref()
                                        .and_then(|m| m.workshop_id.clone())
                                        .or_else(|| i.workshop_id.clone()),
                                    version: i.matched_mod.as_ref().map(|m| m.version.clone()),
                                    note: None,
                                }
                            })
                            .collect();

                        match state.mode {
                            PasteMode::New => {
                                let name = if state.new_name.trim().is_empty() {
                                    "Imported Modpack".to_string()
                                } else {
                                    state.new_name.trim().to_string()
                                };
                                action = Some(ModalAction::ImportNewPack {
                                    name,
                                    items,
                                    game_version: prev.game_version.clone(),
                                });
                            }
                            PasteMode::Replace => {
                                action = Some(ModalAction::ReplaceActivePack(items));
                            }
                            PasteMode::Reorder => {
                                let ids: Vec<String> = items
                                    .into_iter()
                                    .map(|i| i.package_id)
                                    .collect();
                                action = Some(ModalAction::ReorderActivePack(ids));
                            }
                        }
                        close_now = true;
                    }
                }
                if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                    close_now = true;
                }
            });
        });

    if close_now || !keep_open {
        *state = PasteModalState::default();
    }
    action
}

pub fn render_apply_modal(
    ctx: &egui::Context,
    state: &mut ApplyModalState,
    game_short_name: &str,
) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;
    let mut close_now = false;

    egui::Window::new(format!("Apply Load Order to {game_short_name} Profile"))
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .default_width(510.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if let Some(ref err) = state.error {
                egui::Frame::NONE
                    .fill(p.crimson_dim)
                    .stroke(Stroke::new(1.0_f32, p.crimson_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(12.0).color(p.crimson));
                    });
            }

            if let Some(ref diff) = state.diff {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Target Profile:").color(p.text_muted));
                    ui.label(p.semibold(&diff.profile_name, 14.0, p.text_primary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if diff.storage_type == "steam_cloud" {
                            "Steam Cloud"
                        } else {
                            "Local"
                        };
                        pill_badge(ui, lbl, p.emerald, p.emerald_dim, p.emerald_border);
                    });
                });

                if diff.storage_type == "steam_cloud" {
                    egui::Frame::NONE
                        .fill(p.emerald_dim)
                        .stroke(Stroke::new(1.0_f32, p.emerald_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Steam Cloud profile: Keep {game_short_name} closed while applying. Steam Cloud syncs your updated profile.sii on next launch."
                                ))
                                .size(11.5)
                                .color(p.emerald),
                            );
                        });
                }

                if diff.ets2_running {
                    egui::Frame::NONE
                        .fill(p.accent_dim)
                        .stroke(Stroke::new(1.0_f32, p.accent_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(p.semibold(
                                    format!(
                                        "{game_short_name} is running. Close the game before applying."
                                    ),
                                    12.0,
                                    p.accent,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(secondary_button(ctx, "Re-check Game Status"))
                                            .clicked()
                                        {
                                            action = Some(ModalAction::RecheckApplyStatus);
                                        }
                                    },
                                );
                            });
                        });
                }

                if !diff.missing_enabled.is_empty() {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.label(p.semibold(
                                format!(
                                    "Blocked: {} enabled mod(s) are missing locally. Disable or install them first:",
                                    diff.missing_enabled.len()
                                ),
                                12.0,
                                p.crimson,
                            ));
                            for m in diff.missing_enabled.iter().take(6) {
                                ui.label(
                                    RichText::new(format!("• {}", m.display_name))
                                        .size(11.5)
                                        .color(p.text_primary),
                                );
                            }
                        });
                }

                ui.add_space(4.0);
                ui.columns(3, |cols| {
                    kpi_tile(
                        &mut cols[0],
                        &format!("+{}", diff.added.len()),
                        "Added",
                        p.emerald,
                    );
                    kpi_tile(
                        &mut cols[1],
                        &format!("-{}", diff.removed.len()),
                        "Removed",
                        p.crimson,
                    );
                    kpi_tile(
                        &mut cols[2],
                        &format!("~{}", diff.reordered_count),
                        "Reordered",
                        p.accent,
                    );
                });

                if !diff.added.is_empty() || !diff.removed.is_empty() {
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(p.inset)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            egui::ScrollArea::vertical()
                                .max_height(120.0)
                                .show(ui, |ui| {
                                    for m in &diff.added {
                                        ui.label(
                                            RichText::new(format!("+ {}", m.display_name))
                                                .size(12.0)
                                                .color(p.emerald),
                                        );
                                    }
                                    for m in &diff.removed {
                                        ui.label(
                                            RichText::new(format!("- {}", m.display_name))
                                                .size(12.0)
                                                .color(p.crimson),
                                        );
                                    }
                                });
                        });
                }

                ui.label(
                    RichText::new(format!(
                        "HaulPack automatically saves a timestamped backup before writing {} active mods.",
                        diff.total_after
                    ))
                    .size(11.5)
                    .color(p.text_muted),
                );
            }

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_apply = state
                    .diff
                    .as_ref()
                    .map(|d| !d.ets2_running && d.missing_enabled.is_empty())
                    .unwrap_or(false);
                if ui
                    .add_enabled(can_apply, primary_button(ctx, "Backup & Apply to Profile"))
                    .clicked()
                {
                    action = Some(ModalAction::ApplyConfirmed {
                        profile_id: state.profile_id.clone(),
                        pack_id: state.pack_id.clone(),
                    });
                    close_now = true;
                }
                if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                    close_now = true;
                }
            });
        });

    if close_now {
        keep_open = false;
    }
    state.open = keep_open;
    action
}

fn compute_simple_line_diff(winner: &str, overridden: &str) -> Vec<(char, String)> {
    let a: Vec<&str> = overridden.lines().take(400).collect();
    let b: Vec<&str> = winner.lines().take(400).collect();
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((' ', a[i].to_string()));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(('-', a[i].to_string()));
            i += 1;
        } else {
            out.push(('+', b[j].to_string()));
            j += 1;
        }
    }
    while i < n {
        out.push(('-', a[i].to_string()));
        i += 1;
    }
    while j < m {
        out.push(('+', b[j].to_string()));
        j += 1;
    }
    out
}

pub fn render_conflict_modal(
    ctx: &egui::Context,
    open: &mut bool,
    report: Option<&ConflictReport>,
    mods_by_id: &HashMap<String, ModInfo>,
    engine: &Engine,
    active_pack: Option<&Modpack>,
    diff_state: &mut Option<ConflictDiffState>,
) -> Option<ModalAction> {
    if !*open {
        *diff_state = None;
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        *diff_state = None;
        return None;
    }
    let mut action = None;
    let mut keep_open = *open;
    let name_of = |id: &str| -> String {
        mods_by_id
            .get(id)
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| id.to_string())
    };

    egui::Window::new("Load Order Diagnostics & File Conflicts")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(720.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let Some(rep) = report else {
                ui.label("No conflict report available.");
                return;
            };

            if let Some(ds) = diff_state.clone() {
                egui::Frame::NONE
                    .fill(p.surface_alt)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(
                                format!("Diff: {}", ds.file_path),
                                12.5,
                                p.accent,
                            ));
                            ui.label(
                                RichText::new(format!(
                                    "(- {} / + {})",
                                    ds.overridden_name, ds.winner_name
                                ))
                                .size(11.0)
                                .color(p.text_muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(secondary_button(ctx, "Close Diff")).clicked() {
                                        *diff_state = None;
                                    }
                                },
                            );
                        });
                        if let Some(ref err) = ds.error {
                            ui.label(RichText::new(err).size(11.5).color(p.crimson));
                        } else {
                            egui::ScrollArea::vertical()
                                .id_salt("conflict_diff_scroll")
                                .max_height(180.0)
                                .show(ui, |ui| {
                                    for (sign, line) in &ds.lines {
                                        let col = match sign {
                                            '+' => p.emerald,
                                            '-' => p.crimson,
                                            _ => p.text_secondary,
                                        };
                                        ui.label(
                                            RichText::new(format!("{sign} {line}"))
                                                .monospace()
                                                .size(11.0)
                                                .color(col),
                                        );
                                    }
                                });
                        }
                    });
                ui.add_space(6.0);
            }

            egui::ScrollArea::vertical()
                .max_height(420.0)
                .show(ui, |ui| {
                    if let Some(pk) = active_pack {
                        let mut dlc_rows: Vec<(String, Vec<String>)> = Vec::new();
                        for it in &pk.items {
                            if !it.enabled {
                                continue;
                            }
                            if let Some(m) = mods_by_id.get(&it.package_id) {
                                if !m.dlc_dependencies.is_empty() {
                                    dlc_rows.push((
                                        m.display_name.clone(),
                                        m.dlc_dependencies.clone(),
                                    ));
                                }
                            }
                        }
                        if !dlc_rows.is_empty() {
                            ui.label(p.semibold(
                                format!("Required DLC Dependencies ({})", dlc_rows.len()),
                                13.0,
                                p.text_secondary,
                            ));
                            for (mod_name, dlcs) in dlc_rows {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(format!("• {mod_name}:"))
                                            .size(11.5)
                                            .color(p.text_primary),
                                    );
                                    for d in dlcs {
                                        quiet_badge(ui, &d);
                                    }
                                });
                            }
                            ui.add_space(6.0);
                        }
                    }

                    if !rep.map_order_warnings.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(
                                format!(
                                    "Map & Patch Order Warnings ({})",
                                    rep.map_order_warnings.len()
                                ),
                                13.0,
                                p.accent,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(primary_button(ctx, "Fix Suggested Order (Auto-Sort)"))
                                        .clicked()
                                    {
                                        action = Some(ModalAction::FixSuggestedOrder);
                                    }
                                },
                            );
                        });
                        for w in &rep.map_order_warnings {
                            egui::Frame::NONE
                                .fill(p.accent_dim)
                                .stroke(Stroke::new(1.0_f32, p.accent_border))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(Margin::same(9))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(RichText::new(&w.message).size(12.0).color(p.accent));
                                });
                        }
                        ui.add_space(6.0);
                    }

                    if !rep.dependency_hints.is_empty() {
                        ui.label(p.semibold(
                            format!("Dependency Hints ({})", rep.dependency_hints.len()),
                            13.0,
                            p.accent,
                        ));
                        for h in &rep.dependency_hints {
                            egui::Frame::NONE
                                .fill(p.accent_dim)
                                .stroke(Stroke::new(1.0_f32, p.accent_border))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(Margin::same(9))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(RichText::new(&h.message).size(12.0).color(p.accent));
                                });
                        }
                        ui.add_space(6.0);
                    }
                    if !rep.duplicates.is_empty() {
                        ui.label(p.semibold(
                            format!("Duplicate Mods ({})", rep.duplicates.len()),
                            13.0,
                            p.accent,
                        ));
                        for d in &rep.duplicates {
                            ui.label(format!(
                                "• {} ({})",
                                d.display_name,
                                d.package_ids.join(", ")
                            ));
                        }
                        ui.add_space(6.0);
                    }

                    if !rep.missing_package_ids.is_empty() {
                        ui.label(p.semibold(
                            format!("Missing Locally ({})", rep.missing_package_ids.len()),
                            13.0,
                            p.crimson,
                        ));
                        ui.label(
                            RichText::new(rep.missing_package_ids.join(", "))
                                .monospace()
                                .size(11.5)
                                .color(p.text_secondary),
                        );
                        ui.add_space(6.0);
                    }

                    let conflict_heading = if rep.total_file_conflicts > rep.file_conflicts.len() {
                        format!(
                            "Overlapping Game Files (showing {} of {})",
                            rep.file_conflicts.len(),
                            rep.total_file_conflicts
                        )
                    } else {
                        format!("Overlapping Game Files ({})", rep.file_conflicts.len())
                    };
                    ui.label(p.semibold(conflict_heading, 13.0, p.text_primary));
                    if rep.file_conflicts.is_empty() {
                        ui.label(
                            RichText::new(
                                "No overlapping game asset files detected among enabled mods.",
                            )
                            .color(p.text_muted),
                        );
                    } else {
                        for fc in &rep.file_conflicts {
                            egui::Frame::NONE
                                .fill(p.inset)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(Margin::same(9))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&fc.path)
                                                .monospace()
                                                .size(11.5)
                                                .color(p.text_primary),
                                        );
                                        if let Some(ov_id) = fc.overridden_package_ids.first() {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(secondary_button(ctx, "Compare Diff"))
                                                        .clicked()
                                                    {
                                                        let w_res = engine.read_mod_file_text(
                                                            &fc.winner_package_id,
                                                            &fc.path,
                                                        );
                                                        let o_res = engine.read_mod_file_text(
                                                            ov_id,
                                                            &fc.path,
                                                        );
                                                        match (w_res, o_res) {
                                                            (Ok(wt), Ok(ot)) => {
                                                                *diff_state =
                                                                    Some(ConflictDiffState {
                                                                        file_path: fc.path.clone(),
                                                                        winner_name: name_of(
                                                                            &fc.winner_package_id,
                                                                        ),
                                                                        overridden_name: name_of(
                                                                            ov_id,
                                                                        ),
                                                                        lines:
                                                                            compute_simple_line_diff(
                                                                                &wt, &ot,
                                                                            ),
                                                                        error: None,
                                                                    });
                                                            }
                                                            (Err(e), _) | (_, Err(e)) => {
                                                                *diff_state =
                                                                    Some(ConflictDiffState {
                                                                        file_path: fc.path.clone(),
                                                                        winner_name: name_of(
                                                                            &fc.winner_package_id,
                                                                        ),
                                                                        overridden_name: name_of(
                                                                            ov_id,
                                                                        ),
                                                                        lines: Vec::new(),
                                                                        error: Some(e),
                                                                    });
                                                            }
                                                        }
                                                    }
                                                },
                                            );
                                        }
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        pill_badge(
                                            ui,
                                            &format!("Winner: {}", name_of(&fc.winner_package_id)),
                                            p.emerald,
                                            p.emerald_dim,
                                            p.emerald_border,
                                        );
                                        let ov: Vec<String> = fc
                                            .overridden_package_ids
                                            .iter()
                                            .map(|id| name_of(id))
                                            .collect();
                                        ui.label(
                                            RichText::new(format!("Overrides: {}", ov.join(", ")))
                                                .size(11.5)
                                                .color(p.text_muted),
                                        );
                                    });
                                });
                        }
                    }
                });
        });

    *open = keep_open;
    if !*open {
        *diff_state = None;
    }
    action
}

pub fn render_add_mods_modal(
    ctx: &egui::Context,
    state: &mut AddModsModalState,
    mods: &[ModInfo],
    active_pack: Option<&Modpack>,
    textures: &HashMap<String, Option<egui::TextureHandle>>,
) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;
    let active_ids: HashSet<&str> = active_pack
        .map(|pk| pk.items.iter().map(|i| i.package_id.as_str()).collect())
        .unwrap_or_default();

    egui::Window::new("Add Mods to Pack")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.query)
                        .hint_text("Search Workshop & local mods...")
                        .desired_width(240.0),
                );
                segmented_control(
                    ui,
                    &mut state.source_filter,
                    &[
                        (SourceFilterTab::All, "All"),
                        (SourceFilterTab::Workshop, "Workshop"),
                        (SourceFilterTab::Local, "Local"),
                    ],
                    false,
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(secondary_button(ctx, "Install .scs / .zip"))
                        .clicked()
                    {
                        action = Some(ModalAction::InstallLocalMods);
                    }
                });
            });

            let q = state.query.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .max_height(380.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for m in mods {
                        match state.source_filter {
                            SourceFilterTab::All => {}
                            SourceFilterTab::Workshop => {
                                if m.source != ModSource::Workshop {
                                    continue;
                                }
                            }
                            SourceFilterTab::Local => {
                                if m.source != ModSource::Local {
                                    continue;
                                }
                            }
                        }
                        if !q.is_empty()
                            && !m.display_name.to_lowercase().contains(&q)
                            && !m.author.to_lowercase().contains(&q)
                            && !m.package_id.to_lowercase().contains(&q)
                        {
                            continue;
                        }

                        let in_pack = active_ids.contains(m.package_id.as_str());
                        egui::Frame::NONE
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    render_mod_thumb(ui, textures.get(&m.package_id), 36.0);
                                    ui.vertical(|ui| {
                                        ui.label(p.semibold(&m.display_name, 13.0, p.text_primary));
                                        let src_lbl = if m.source == ModSource::Workshop {
                                            "Workshop"
                                        } else {
                                            "Local"
                                        };
                                        ui.label(
                                            RichText::new(format!("{} · {}", m.author, src_lbl))
                                                .size(11.5)
                                                .color(p.text_muted),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if in_pack {
                                                if ui.add(emerald_button(ctx, "Added")).clicked() {
                                                    action = Some(ModalAction::RemoveModFromPack(
                                                        m.package_id.clone(),
                                                    ));
                                                }
                                            } else if ui.add(primary_button(ctx, "+ Add")).clicked()
                                            {
                                                action = Some(ModalAction::AddModToPack(Box::new(
                                                    m.clone(),
                                                )));
                                            }
                                        },
                                    );
                                });
                            });
                    }
                });
        });

    state.open = keep_open;
    action
}

#[allow(clippy::too_many_arguments)]
pub fn render_mod_details_modal(
    ctx: &egui::Context,
    inspect_mod_id: &mut Option<String>,
    mods_by_id: &HashMap<String, ModInfo>,
    conflicts: Option<&ConflictReport>,
    textures: &HashMap<String, Option<egui::TextureHandle>>,
    engine: &Engine,
    in_active_pack: bool,
    note_draft: &mut String,
    archive_browser: &mut ArchiveBrowserState,
) -> Option<ModalAction> {
    let pkg_id = inspect_mod_id.clone()?;
    let Some(m) = mods_by_id.get(&pkg_id) else {
        *inspect_mod_id = None;
        *archive_browser = ArchiveBrowserState::default();
        return None;
    };
    if archive_browser.loaded_for.as_deref() != Some(pkg_id.as_str()) {
        *archive_browser = ArchiveBrowserState {
            loaded_for: Some(pkg_id.clone()),
            ..Default::default()
        };
    }

    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *inspect_mod_id = None;
        *archive_browser = ArchiveBrowserState::default();
        return None;
    }

    let mut action = None;
    let mut keep_open = true;

    egui::Window::new(format!("Mod Details · {}", m.display_name))
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(600.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                render_mod_thumb(ui, textures.get(&m.package_id), 64.0);
                ui.vertical(|ui| {
                    ui.label(p.semibold(&m.display_name, 16.0, p.text_primary));
                    ui.label(
                        RichText::new(format!("by {}", m.author))
                            .size(12.5)
                            .color(p.text_muted),
                    );
                    ui.horizontal_wrapped(|ui| {
                        quiet_badge(
                            ui,
                            if m.source == ModSource::Workshop {
                                "Workshop"
                            } else {
                                "Local"
                            },
                        );
                        let ver = m.version.trim().trim_start_matches(['v', 'V']);
                        if !ver.is_empty() {
                            quiet_badge(ui, &format!("v{ver}"));
                        }
                        quiet_badge(
                            ui,
                            &format!("{:.1} MB", m.size_bytes as f64 / (1024.0 * 1024.0)),
                        );
                        for c in &m.categories {
                            quiet_badge(ui, c);
                        }
                    });
                });
            });

            ui.add_space(6.0);
            if !m.dlc_dependencies.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Required DLCs:")
                            .size(11.5)
                            .color(p.text_muted),
                    );
                    for dlc in &m.dlc_dependencies {
                        pill_badge(
                            ui,
                            dlc,
                            p.accent,
                            p.accent_dim,
                            p.accent_border,
                        );
                    }
                });
            }
            if !m.compatible_versions.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Compatible versions: {}",
                        m.compatible_versions.join(", ")
                    ))
                    .size(12.0)
                    .color(p.text_muted),
                );
            }
            ui.label(
                RichText::new(format!("Package ID: {}", m.package_id))
                    .monospace()
                    .size(11.0)
                    .color(p.text_muted),
            );
            if let Some(ts) = m.workshop_updated_at {
                if let Some(dt) = chrono::DateTime::<chrono::Utc>::from_timestamp(ts as i64, 0) {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Workshop Updated: {}",
                                dt.format("%Y-%m-%d")
                            ))
                            .size(11.5)
                            .color(p.text_muted),
                        );
                        if m.has_pending_workshop_update() {
                            pill_badge(
                                ui,
                                "Update available on Steam",
                                p.accent,
                                p.accent_dim,
                                p.accent_border,
                            );
                        }
                    });
                }
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some(ref url) = m.workshop_url {
                    if ui.add(primary_button(ctx, "Open Workshop")).clicked() {
                        if let Err(e) = open_external_url(url) {
                            action = Some(ModalAction::Notify(e, true));
                        }
                    }
                }
                if ui.add(secondary_button(ctx, "Reveal in Explorer")).clicked() {
                    if let Err(e) = engine.reveal_path(&m.file_path) {
                        action = Some(ModalAction::Notify(e, true));
                    }
                }
            });

            if !m.description.trim().is_empty() {
                ui.separator();
                ui.label(p.semibold("Description", 12.5, p.text_secondary));
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(&m.description).size(12.0).color(p.text_primary));
                    });
            }

            if in_active_pack {
                ui.separator();
                ui.label(p.semibold(
                    "Personal Note (Active Pack)",
                    12.5,
                    p.text_secondary,
                ));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(note_draft)
                            .hint_text("e.g. Keep above ProMods, optional for Convoy...")
                            .desired_width(440.0),
                    );
                    if ui.add(primary_button(ctx, "Save Note")).clicked() {
                        action = Some(ModalAction::SaveModNote {
                            package_id: m.package_id.clone(),
                            note: note_draft.clone(),
                        });
                    }
                });
            }

            if let Some(rep) = conflicts {
                let wins = rep
                    .file_conflicts
                    .iter()
                    .filter(|fc| fc.winner_package_id == m.package_id)
                    .count();
                let overridden = rep
                    .file_conflicts
                    .iter()
                    .filter(|fc| fc.overridden_package_ids.contains(&m.package_id))
                    .count();
                if wins > 0 || overridden > 0 {
                    ui.separator();
                    ui.label(
                        RichText::new(format!(
                            "Conflicts in active pack: wins {wins} file(s), overridden on {overridden} file(s)"
                        ))
                        .size(12.0)
                        .color(p.accent),
                    );
                }
            }

            ui.separator();
            let mod_files = engine.list_mod_files(&m.package_id);
            egui::CollapsingHeader::new(format!("Browse Archive Files ({})", mod_files.len()))
                .default_open(archive_browser.open)
                .show(ui, |ui| {
                    archive_browser.open = true;
                    ui.add(
                        egui::TextEdit::singleline(&mut archive_browser.filter)
                            .hint_text("Filter archive files...")
                            .desired_width(f32::INFINITY),
                    );
                    let fq = archive_browser.filter.trim().to_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt("mod_archive_files_list")
                        .max_height(130.0)
                        .show(ui, |ui| {
                            let mut shown = 0usize;
                            for fpath in mod_files {
                                if !fq.is_empty() && !fpath.to_lowercase().contains(&fq) {
                                    continue;
                                }
                                let is_sel =
                                    archive_browser.selected_path.as_deref() == Some(fpath.as_str());
                                if ui
                                    .selectable_label(
                                        is_sel,
                                        RichText::new(fpath).monospace().size(11.0),
                                    )
                                    .clicked()
                                {
                                    archive_browser.selected_path = Some(fpath.clone());
                                    match engine.read_mod_file_text(&m.package_id, fpath) {
                                        Ok(txt) => {
                                            archive_browser.preview_text = Some(txt);
                                            archive_browser.preview_error = None;
                                        }
                                        Err(e) => {
                                            archive_browser.preview_text = None;
                                            archive_browser.preview_error = Some(e);
                                        }
                                    }
                                }
                                shown += 1;
                                if shown >= 300 {
                                    ui.label(
                                        RichText::new("Showing first 300 matching files...")
                                            .size(11.0)
                                            .color(p.text_muted),
                                    );
                                    break;
                                }
                            }
                        });
                    if let Some(ref err) = archive_browser.preview_error {
                        ui.label(RichText::new(err).size(11.5).color(p.crimson));
                    } else if let Some(ref txt) = archive_browser.preview_text {
                        egui::Frame::NONE
                            .fill(p.inset)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("mod_archive_file_preview")
                                    .max_height(150.0)
                                    .show(ui, |ui| {
                                        let mut preview = txt.clone();
                                        ui.add(
                                            egui::TextEdit::multiline(&mut preview)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .desired_rows(7),
                                        );
                                    });
                            });
                    }
                });
        });

    if !keep_open {
        *inspect_mod_id = None;
        *archive_browser = ArchiveBrowserState::default();
    }
    action
}

pub fn render_compare_merge_modal(
    ctx: &egui::Context,
    state: &mut CompareMergeModalState,
    active_pack: &Modpack,
    all_packs: &[Modpack],
) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }

    let others: Vec<&Modpack> = all_packs
        .iter()
        .filter(|pk| pk.id != active_pack.id && pk.game == active_pack.game)
        .collect();
    if state
        .other_pack_id
        .as_deref()
        .map(|id| !others.iter().any(|o| o.id == id))
        .unwrap_or(true)
    {
        state.other_pack_id = others.first().map(|o| o.id.clone());
    }

    let mut action = None;
    let mut keep_open = state.open;
    let mut close_now = false;

    egui::Window::new(format!("Compare & Merge · {}", active_pack.name))
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if others.is_empty() {
                ui.label(
                    RichText::new("Create another modpack for this game to compare or merge.")
                        .size(12.5)
                        .color(p.text_muted),
                );
                return;
            }
            let selected_label = state
                .other_pack_id
                .as_deref()
                .and_then(|id| others.iter().find(|o| o.id == id))
                .map(|o| o.name.as_str())
                .unwrap_or("Select pack");
            ui.horizontal(|ui| {
                ui.label(p.semibold("Compare with:", 12.5, p.text_secondary));
                egui::ComboBox::from_id_salt("compare_pack_combo")
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        for o in &others {
                            ui.selectable_value(
                                &mut state.other_pack_id,
                                Some(o.id.clone()),
                                &o.name,
                            );
                        }
                    });
            });

            let Some(other) = state
                .other_pack_id
                .as_deref()
                .and_then(|id| others.iter().find(|o| o.id == id))
                .copied()
            else {
                return;
            };

            let active_set: HashSet<&str> = active_pack
                .items
                .iter()
                .map(|i| i.package_id.as_str())
                .collect();
            let other_set: HashSet<&str> =
                other.items.iter().map(|i| i.package_id.as_str()).collect();
            let only_in_other: Vec<ModpackItem> = other
                .items
                .iter()
                .filter(|i| !active_set.contains(i.package_id.as_str()))
                .cloned()
                .collect();
            let only_in_active: Vec<&ModpackItem> = active_pack
                .items
                .iter()
                .filter(|i| !other_set.contains(i.package_id.as_str()))
                .collect();

            let shared_active: Vec<&str> = active_pack
                .items
                .iter()
                .map(|i| i.package_id.as_str())
                .filter(|id| other_set.contains(id))
                .collect();
            let shared_other: Vec<&str> = other
                .items
                .iter()
                .map(|i| i.package_id.as_str())
                .filter(|id| active_set.contains(id))
                .collect();
            let order_diffs =
                crate::ets2::engine::compute_lis_reordered_count(&shared_active, &shared_other);

            ui.add_space(4.0);
            ui.columns(3, |cols| {
                kpi_tile(
                    &mut cols[0],
                    &format!("+{}", only_in_other.len()),
                    "Only in Selected",
                    p.emerald,
                );
                kpi_tile(
                    &mut cols[1],
                    &format!("-{}", only_in_active.len()),
                    "Only in Active",
                    p.crimson,
                );
                kpi_tile(
                    &mut cols[2],
                    &format!("~{order_diffs}"),
                    "Order Diffs",
                    p.accent,
                );
            });

            if !only_in_other.is_empty() || !only_in_active.is_empty() {
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for it in &only_in_other {
                            ui.label(
                                RichText::new(format!("+ {}", it.display_name))
                                    .size(12.0)
                                    .color(p.emerald),
                            );
                        }
                        for it in &only_in_active {
                            ui.label(
                                RichText::new(format!("- {}", it.display_name))
                                    .size(12.0)
                                    .color(p.crimson),
                            );
                        }
                    });
            }

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_merge = !only_in_other.is_empty();
                if ui
                    .add_enabled(
                        can_merge,
                        primary_button(ctx, "Merge Missing Mods (Append to Bottom)"),
                    )
                    .clicked()
                {
                    action = Some(ModalAction::MergeMissingBottom(only_in_other.clone()));
                    close_now = true;
                }
                if ui
                    .add_enabled(can_merge, secondary_button(ctx, "Prepend as Top Layer"))
                    .clicked()
                {
                    action = Some(ModalAction::PrependAsTopLayer(only_in_other));
                    close_now = true;
                }
            });
        });

    state.open = keep_open && !close_now;
    action
}

pub fn render_downloads_modal(
    ctx: &egui::Context,
    open: &mut bool,
    downloads: &[DownloadCandidate],
    scanning: bool,
) -> Option<ModalAction> {
    if !*open {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        return None;
    }
    let mut action = None;
    let mut keep_open = *open;

    egui::Window::new("Downloads Ready to Install")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(600.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Detected ETS2/ATS mod archives in your Downloads folder.")
                        .size(12.0)
                        .color(p.text_muted),
                );
                if !scanning && !downloads.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(primary_button(ctx, "Install All")).clicked() {
                            action = Some(ModalAction::InstallAllDownloads);
                        }
                    });
                }
            });

            if scanning {
                ui.label(p.semibold("Scanning Downloads...", 12.5, p.accent));
                return;
            }

            if downloads.is_empty() {
                ui.label(
                    RichText::new("No .scs or ETS2 .zip files found in Downloads.")
                        .color(p.text_muted),
                );
                return;
            }

            egui::ScrollArea::vertical()
                .max_height(340.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for (idx, d) in downloads.iter().enumerate() {
                        egui::Frame::NONE
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(p.semibold(&d.file_name, 13.0, p.text_primary));
                                        ui.horizontal(|ui| {
                                            quiet_badge(
                                                ui,
                                                &format!(
                                                    "{:.1} MB",
                                                    d.size_bytes as f64 / (1024.0 * 1024.0)
                                                ),
                                            );
                                            if let DownloadKind::ZipWithScs(ref inner) = d.kind {
                                                quiet_badge(
                                                    ui,
                                                    &format!("Unpacks {} .scs", inner.len()),
                                                );
                                            } else if let DownloadKind::ArchiveWithScs(ref inner) =
                                                d.kind
                                            {
                                                quiet_badge(
                                                    ui,
                                                    &format!(
                                                        "Unpacks {} .scs (.7z/.rar)",
                                                        inner.len()
                                                    ),
                                                );
                                            }
                                            if !d.existing_package_ids.is_empty() {
                                                pill_badge(
                                                    ui,
                                                    "Update in-place",
                                                    p.emerald,
                                                    p.emerald_dim,
                                                    p.emerald_border,
                                                );
                                            } else {
                                                pill_badge(
                                                    ui,
                                                    "New",
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                );
                                            }
                                        });
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let lbl = if !d.existing_package_ids.is_empty() {
                                                "Update"
                                            } else {
                                                "Install"
                                            };
                                            if ui.add(primary_button(ctx, lbl)).clicked() {
                                                action = Some(ModalAction::InstallDownload(idx));
                                            }
                                        },
                                    );
                                });
                            });
                    }
                });
        });

    *open = keep_open;
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ConvoyReadiness, ShareParsedItem};
    use tempfile::tempdir;

    #[test]
    fn cross_game_paste_modal_blocks_import_and_offers_switch_button() {
        let dir = tempdir().unwrap();
        let engine = Engine::new_empty_in(dir.path().to_path_buf());
        let mut state = PasteModalState {
            open: true,
            input: "HAULPACK1:stub".into(),
            last_parsed_input: "HAULPACK1:stub".into(),
            preview: Some(ShareImportPreview {
                detected_format: "haulpack".into(),
                pack_name: Some("ATS Pack".into()),
                game: Some(GameId::Ats),
                game_mismatch: true,
                game_version: Some("1.54".into()),
                game_version_mismatch: false,
                convoy_readiness: ConvoyReadiness::NotReady,
                unverified_count: 0,
                items: vec![ShareParsedItem {
                    raw: "ats_mod".into(),
                    display_name: "ATS Mod".into(),
                    package_id: Some("ats_mod".into()),
                    enabled: true,
                    workshop_id: None,
                    workshop_url: None,
                    status: "matched".into(),
                    matched_mod: None,
                    expected_version: Some("1.0".into()),
                    expected_fingerprint: None,
                    mp_optional: Some(false),
                    version_mismatch: false,
                    fingerprint_mismatch: false,
                    unverified: false,
                }],
            }),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };

        fn find_text_center(shape: &egui::epaint::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == needle => {
                    Some(t.visual_bounding_rect().center())
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| find_text_center(s, needle)),
                _ => None,
            }
        }

        // Render four warm-up frames so anchored Window layout fully settles
        let mut switch_center = None;
        let mut import_center = None;
        for frame_i in 0..4 {
            raw.time = Some(frame_i as f64 * 0.1);
            raw.events.clear();
            let out = ctx.run(raw.clone(), |ctx| {
                let _ = render_paste_modal(ctx, &mut state, &engine, false, None);
            });
            switch_center = None;
            import_center = None;
            for cs in &out.shapes {
                if let Some(p) = find_text_center(&cs.shape, "Switch to ATS") {
                    switch_center = Some(p);
                }
                if let Some(p) = find_text_center(&cs.shape, "Import Load Order") {
                    import_center = Some(p);
                }
            }
        }
        let import_pt = import_center.expect("Import Load Order button should be rendered");
        let switch_pt = switch_center.expect("Switch to ATS button should be rendered");

        // Clicking disabled Import Load Order must NOT produce an Import action
        let mut click_import_action = None;
        raw.time = Some(0.5);
        raw.events = vec![
            egui::Event::PointerMoved(import_pt),
            egui::Event::PointerButton {
                pos: import_pt,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: import_pt,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(raw.clone(), |ctx| {
            click_import_action = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        assert!(
            click_import_action.is_none(),
            "Disabled Import button must not fire when game_mismatch is true"
        );

        // Clicking Switch to ATS must emit ModalAction::SwitchGame(GameId::Ats)
        let mut click_switch_action = None;
        raw.time = Some(0.7);
        raw.events = vec![
            egui::Event::PointerMoved(switch_pt),
            egui::Event::PointerButton {
                pos: switch_pt,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: switch_pt,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(raw.clone(), |ctx| {
            click_switch_action = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        assert!(
            matches!(
                click_switch_action,
                Some(ModalAction::SwitchGame(GameId::Ats))
            ),
            "Expected SwitchGame(Ats) when clicking Switch to ATS button at {switch_pt:?}"
        );
    }
}
