use std::collections::{HashMap, HashSet};

use eframe::egui::{self, CornerRadius, Margin, Stroke};

use crate::ets2::downloads::{DownloadCandidate, DownloadKind};
use crate::ets2::engine::{open_external_url, Engine};
use crate::ets2::steam_api::extract_workshop_id_from_url;
use crate::types::{
    ApplyDiffResult, ConflictReport, ConvoyReadiness, GameId, ModInfo, ModSource, Modpack,
    ModpackItem, ShareExportResult, ShareImportPreview,
};
use crate::ui::load_order::render_mod_thumb;
use crate::ui::theme::{
    danger_button, modal_backdrop, pill_badge, primary_button as amber_button, quiet_badge,
    secondary_button as subtle_button, secondary_button as teal_button, AMBER, AMBER_DIM, BG_CAB,
    BG_CARD as TEAL_DIM, BG_INPUT, BORDER, CRIMSON, CRIMSON_DIM, EMERALD as TEAL, TEXT_MUTED,
    TEXT_PRIMARY,
};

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
    pub source_filter: Option<ModSource>,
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
}

pub fn render_share_modal(ctx: &egui::Context, state: &mut ShareModalState) -> Option<ModalAction> {
    if !state.open {
        return None;
    }
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }
    let _ = quiet_badge;
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;

    egui::Window::new(format!("Copy Load Order — {}", state.pack_name))
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(640.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(state.tab == ShareTab::Code, "Share Code (Compact)")
                    .clicked()
                {
                    state.tab = ShareTab::Code;
                }
                if ui
                    .selectable_label(state.tab == ShareTab::Text, "Discord / Reddit List")
                    .clicked()
                {
                    state.tab = ShareTab::Text;
                }
                if ui
                    .selectable_label(state.tab == ShareTab::Json, ".haulpack.json")
                    .clicked()
                {
                    state.tab = ShareTab::Json;
                }

                if state.tab == ShareTab::Text {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut state.include_links, "Include Workshop URLs");
                    });
                }
            });

            if let Some((done, total)) = state.hashing_progress {
                egui::Frame::NONE
                    .fill(AMBER_DIM)
                    .stroke(Stroke::new(1.0_f32, AMBER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Computing full SHA-256 Convoy fingerprints ({done}/{total})..."
                                ))
                                .size(12.0)
                                .color(AMBER)
                                .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(subtle_button("Cancel")).clicked() {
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
                },
            };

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
                    egui::RichText::new(
                        "Top (#01) = highest priority. Friends can paste this into HaulPack.",
                    )
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let has_export = state.export_data.is_some();
                    if ui
                        .add_enabled(has_export, amber_button("Copy to Clipboard"))
                        .clicked()
                    {
                        match arboard::Clipboard::new() {
                            Ok(mut cb) => match cb.set_text(display_text.clone()) {
                                Ok(()) => {
                                    action = Some(ModalAction::Notify(
                                        "Copied load order to clipboard!".into(),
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
                    if state.tab == ShareTab::Json
                        && ui
                            .add_enabled(has_export, subtle_button("Save .json"))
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
                        state.new_name = pn.clone();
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
                    egui::RichText::new(
                        "Supports HAULPACK1:... codes, .haulpack.json, profile.sii, or Discord/Reddit lists.",
                    )
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(subtle_button("Load File")).clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Load Order", &["json", "txt", "sii"])
                            .pick_file()
                        {
                            if let Ok(txt) = std::fs::read_to_string(path) {
                                state.input = txt;
                            }
                        }
                    }
                    if ui.add(subtle_button("Paste Clipboard")).clicked() {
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
                            .add_enabled(!state.fetching_collection, teal_button(lbl))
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
                    .fill(CRIMSON_DIM)
                    .stroke(Stroke::new(1.0_f32, CRIMSON))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(err).size(12.0).color(CRIMSON));
                    });
            }

            if let Some((done, total)) = state.verifying_progress {
                egui::Frame::NONE
                    .fill(AMBER_DIM)
                    .stroke(Stroke::new(1.0_f32, AMBER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Verifying local mod SHA-256 fingerprints ({done}/{total})..."
                                ))
                                .size(12.0)
                                .color(AMBER)
                                .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(subtle_button("Cancel")).clicked() {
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
                            .fill(CRIMSON_DIM)
                            .stroke(Stroke::new(1.0_f32, CRIMSON))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Blocked: this share code is for {}. Switch to {} before importing.",
                                            expected_game.short_name(),
                                            expected_game.short_name()
                                        ))
                                        .size(12.0)
                                        .color(CRIMSON)
                                        .strong(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .add(amber_button(&format!(
                                                    "Switch to {}",
                                                    expected_game.short_name()
                                                )))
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

                ui.horizontal(|ui| {
                    pill_badge(
                        ui,
                        &prev.detected_format.to_uppercase(),
                        TEAL,
                        TEAL_DIM,
                        TEAL,
                    );
                    match prev.convoy_readiness {
                        ConvoyReadiness::Ready => {
                            pill_badge(ui, "Convoy Ready", TEAL, TEAL_DIM, TEAL);
                        }
                        ConvoyReadiness::PartiallyVerified => {
                            let lbl = if prev.unverified_count > 0 {
                                format!("Partially Verified ({} unverified)", prev.unverified_count)
                            } else {
                                "Partially Verified".into()
                            };
                            pill_badge(ui, &lbl, AMBER, AMBER_DIM, AMBER);
                        }
                        ConvoyReadiness::NotReady => {
                            pill_badge(ui, "Not Ready", CRIMSON, CRIMSON_DIM, CRIMSON);
                        }
                    }
                    if prev.game_mismatch {
                        pill_badge(ui, "Wrong Game (ETS2/ATS)", CRIMSON, CRIMSON_DIM, CRIMSON);
                    }
                    if prev.game_version_mismatch {
                        pill_badge(ui, "Game Version Mismatch", CRIMSON, CRIMSON_DIM, CRIMSON);
                    }
                    ui.label(
                        egui::RichText::new(format!("{matched} matched"))
                            .color(TEXT_PRIMARY)
                            .strong(),
                    );
                    if !missing.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("{} missing", missing.len()))
                                .color(AMBER)
                                .strong(),
                        );
                    }
                    if mismatch_count > 0 {
                        ui.label(
                            egui::RichText::new(format!("{mismatch_count} mismatch"))
                                .color(CRIMSON)
                                .strong(),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let missing_urls: Vec<&str> = missing
                            .iter()
                            .filter_map(|m| m.workshop_url.as_deref())
                            .collect();
                        if !missing_urls.is_empty() {
                            if ui.add(teal_button("Open Missing in Workshop")).clicked() {
                                for u in missing_urls.iter().take(10) {
                                    let _ = open_external_url(u);
                                }
                            }
                            if ui.add(subtle_button("Copy Missing Links")).clicked() {
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    if cb.set_text(missing_urls.join("\n")).is_ok() {
                                        action = Some(ModalAction::Notify(
                                            format!(
                                                "Copied {} Workshop link(s) to clipboard",
                                                missing_urls.len()
                                            ),
                                            false,
                                        ));
                                    }
                                }
                            }
                        }
                        if (missing_required > 0 || mismatch_count > 0 || prev.game_version_mismatch)
                            && ui.add(subtle_button("Copy Convoy Checklist")).clicked()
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
                            if let Ok(mut cb) = arboard::Clipboard::new() {
                                if cb.set_text(lines.join("\n")).is_ok() {
                                    action = Some(ModalAction::Notify(
                                        "Copied Convoy checklist to clipboard".into(),
                                        false,
                                    ));
                                }
                            }
                        }
                    });
                });

                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for (idx, item) in prev.items.iter().enumerate() {
                            egui::Frame::NONE
                                .fill(BG_INPUT)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!("#{:02}", idx + 1))
                                                .monospace()
                                                .size(11.5)
                                                .color(TEXT_MUTED),
                                        );
                                        if !item.enabled {
                                            quiet_badge(ui, "DISABLED");
                                        } else if item.status == "matched" {
                                            pill_badge(ui, "OK", TEAL, TEAL_DIM, TEAL);
                                        } else if item.mp_optional == Some(true) {
                                            quiet_badge(ui, "OPTIONAL");
                                        } else {
                                            pill_badge(ui, "MISSING", AMBER, AMBER_DIM, AMBER);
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
                                                CRIMSON,
                                                CRIMSON_DIM,
                                                CRIMSON,
                                            );
                                        }
                                        if item.fingerprint_mismatch {
                                            pill_badge(ui, "HASH DIFF", CRIMSON, CRIMSON_DIM, CRIMSON);
                                        } else if item.unverified && item.enabled {
                                            quiet_badge(ui, "UNVERIFIED");
                                        }
                                        ui.label(
                                            egui::RichText::new(&item.display_name)
                                                .size(12.5)
                                                .color(TEXT_PRIMARY),
                                        );
                                        if item.status == "missing" {
                                            if let Some(ref url) = item.workshop_url {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if ui.add(subtle_button("Workshop")).clicked() {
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

                ui.horizontal(|ui| {
                    ui.selectable_value(&mut state.mode, PasteMode::New, "Create New Modpack");
                    ui.add_enabled_ui(has_active_pack, |ui| {
                        ui.selectable_value(
                            &mut state.mode,
                            PasteMode::Replace,
                            format!(
                                "Replace Active ({})",
                                active_pack_name.unwrap_or("None")
                            ),
                        );
                        ui.selectable_value(
                            &mut state.mode,
                            PasteMode::Reorder,
                            "Reorder Matching Only",
                        );
                    });
                });

                if state.mode == PasteMode::New {
                    ui.horizontal(|ui| {
                        ui.label("New Pack Name:");
                        ui.add(
                            egui::TextEdit::singleline(&mut state.new_name)
                                .desired_width(300.0),
                        );
                    });
                }
            }

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_import = state
                    .preview
                    .as_ref()
                    .map(|p| !p.items.is_empty() && !p.game_mismatch)
                    .unwrap_or(false);
                if ui
                    .add_enabled(can_import, amber_button("Import Load Order"))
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
                if ui.add(subtle_button("Cancel")).clicked() {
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
        .default_width(500.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if let Some(ref err) = state.error {
                egui::Frame::NONE
                    .fill(CRIMSON_DIM)
                    .stroke(Stroke::new(1.0_f32, CRIMSON))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(err).size(12.0).color(CRIMSON));
                    });
            }

            if let Some(ref diff) = state.diff {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Target Profile:").color(TEXT_MUTED));
                    ui.label(egui::RichText::new(&diff.profile_name).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if diff.storage_type == "steam_cloud" {
                            "Steam Cloud"
                        } else {
                            "Local"
                        };
                        pill_badge(ui, lbl, TEAL, TEAL_DIM, TEAL);
                    });
                });

                if diff.storage_type == "steam_cloud" {
                    egui::Frame::NONE
                        .fill(TEAL_DIM)
                        .stroke(Stroke::new(1.0_f32, TEAL))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Steam Cloud profile: Keep {game_short_name} closed while applying. Steam Cloud will sync your updated profile.sii on next launch."
                                ))
                                .size(11.5)
                                .color(TEAL),
                            );
                        });
                }

                if diff.ets2_running {
                    egui::Frame::NONE
                        .fill(AMBER_DIM)
                        .stroke(Stroke::new(1.0_f32, AMBER))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{game_short_name} is currently running! Close the game before applying."
                                    ))
                                    .size(12.0)
                                    .color(AMBER)
                                    .strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.add(subtle_button("Re-check Game Status")).clicked() {
                                            action = Some(ModalAction::RecheckApplyStatus);
                                        }
                                    },
                                );
                            });
                        });
                }

                if !diff.missing_enabled.is_empty() {
                    egui::Frame::NONE
                        .fill(CRIMSON_DIM)
                        .stroke(Stroke::new(1.0_f32, CRIMSON))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Blocked: {} enabled mod(s) are missing locally. Disable or install them first:",
                                    diff.missing_enabled.len()
                                ))
                                .size(12.0)
                                .color(CRIMSON)
                                .strong(),
                            );
                            for m in diff.missing_enabled.iter().take(6) {
                                ui.label(
                                    egui::RichText::new(format!("• {}", m.display_name))
                                        .size(11.5)
                                        .color(TEXT_PRIMARY),
                                );
                            }
                        });
                }

                ui.columns(3, |cols| {
                    cols[0].vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(format!("+{}", diff.added.len()))
                                .size(20.0)
                                .color(TEAL)
                                .strong(),
                        );
                        ui.label(egui::RichText::new("Added").size(11.5).color(TEXT_MUTED));
                    });
                    cols[1].vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(format!("-{}", diff.removed.len()))
                                .size(20.0)
                                .color(CRIMSON)
                                .strong(),
                        );
                        ui.label(egui::RichText::new("Removed").size(11.5).color(TEXT_MUTED));
                    });
                    cols[2].vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(format!("~{}", diff.reordered_count))
                                .size(20.0)
                                .color(AMBER)
                                .strong(),
                        );
                        ui.label(egui::RichText::new("Reordered").size(11.5).color(TEXT_MUTED));
                    });
                });

                if !diff.added.is_empty() || !diff.removed.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(120.0)
                        .show(ui, |ui| {
                            for m in &diff.added {
                                ui.label(
                                    egui::RichText::new(format!("+ {}", m.display_name))
                                        .size(12.0)
                                        .color(TEAL),
                                );
                            }
                            for m in &diff.removed {
                                ui.label(
                                    egui::RichText::new(format!("- {}", m.display_name))
                                        .size(12.0)
                                        .color(CRIMSON),
                                );
                            }
                        });
                }

                ui.label(
                    egui::RichText::new(format!(
                        "HaulPack automatically creates a timestamped backup before writing {} active mods.",
                        diff.total_after
                    ))
                    .size(11.5)
                    .color(TEXT_MUTED),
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
                    .add_enabled(can_apply, amber_button("Backup & Apply to Profile"))
                    .clicked()
                {
                    action = Some(ModalAction::ApplyConfirmed {
                        profile_id: state.profile_id.clone(),
                        pack_id: state.pack_id.clone(),
                    });
                    close_now = true;
                }
                if ui.add(subtle_button("Cancel")).clicked() {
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

pub fn render_conflict_modal(
    ctx: &egui::Context,
    open: &mut bool,
    report: Option<&ConflictReport>,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Option<ModalAction> {
    if !*open {
        return None;
    }
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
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
        .default_width(660.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let Some(rep) = report else {
                ui.label("No conflict report available.");
                return;
            };

            egui::ScrollArea::vertical()
                .max_height(400.0)
                .show(ui, |ui| {
                    if !rep.map_order_warnings.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Map & Patch Order Warnings ({})",
                                    rep.map_order_warnings.len()
                                ))
                                .color(AMBER)
                                .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(amber_button("Fix Suggested Order (Auto-Sort)"))
                                        .clicked()
                                    {
                                        action = Some(ModalAction::FixSuggestedOrder);
                                    }
                                },
                            );
                        });
                        for w in &rep.map_order_warnings {
                            egui::Frame::NONE
                                .fill(AMBER_DIM)
                                .stroke(Stroke::new(1.0_f32, AMBER))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&w.message).size(12.0).color(AMBER),
                                    );
                                });
                        }
                        ui.add_space(6.0);
                    }

                    if !rep.dependency_hints.is_empty() {
                        ui.label(
                            egui::RichText::new(format!(
                                "Dependency Hints ({})",
                                rep.dependency_hints.len()
                            ))
                            .color(AMBER)
                            .strong(),
                        );
                        for h in &rep.dependency_hints {
                            egui::Frame::NONE
                                .fill(AMBER_DIM)
                                .stroke(Stroke::new(1.0_f32, AMBER))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&h.message).size(12.0).color(AMBER),
                                    );
                                });
                        }
                        ui.add_space(6.0);
                    }
                    if !rep.duplicates.is_empty() {
                        ui.label(
                            egui::RichText::new(format!(
                                "Duplicate Mods ({})",
                                rep.duplicates.len()
                            ))
                            .color(AMBER)
                            .strong(),
                        );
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
                        ui.label(
                            egui::RichText::new(format!(
                                "Missing Locally ({})",
                                rep.missing_package_ids.len()
                            ))
                            .color(CRIMSON)
                            .strong(),
                        );
                        ui.label(
                            egui::RichText::new(rep.missing_package_ids.join(", "))
                                .monospace()
                                .size(11.5),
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
                    ui.label(
                        egui::RichText::new(conflict_heading)
                            .color(TEXT_PRIMARY)
                            .strong(),
                    );
                    if rep.file_conflicts.is_empty() {
                        ui.label(
                            egui::RichText::new(
                                "No overlapping game asset files detected among enabled mods.",
                            )
                            .color(TEXT_MUTED),
                        );
                    } else {
                        for fc in &rep.file_conflicts {
                            egui::Frame::NONE
                                .fill(BG_INPUT)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&fc.path)
                                            .monospace()
                                            .size(11.5)
                                            .color(TEXT_PRIMARY),
                                    );
                                    ui.horizontal_wrapped(|ui| {
                                        pill_badge(
                                            ui,
                                            &format!("Winner: {}", name_of(&fc.winner_package_id)),
                                            TEAL,
                                            TEAL_DIM,
                                            TEAL,
                                        );
                                        let ov: Vec<String> = fc
                                            .overridden_package_ids
                                            .iter()
                                            .map(|id| name_of(id))
                                            .collect();
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "Overrides: {}",
                                                ov.join(", ")
                                            ))
                                            .size(11.5)
                                            .color(TEXT_MUTED),
                                        );
                                    });
                                });
                        }
                    }
                });
        });

    *open = keep_open;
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
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        return None;
    }
    let mut action: Option<ModalAction> = None;
    let mut keep_open = state.open;
    let active_ids: HashSet<&str> = active_pack
        .map(|p| p.items.iter().map(|i| i.package_id.as_str()).collect())
        .unwrap_or_default();

    egui::Window::new("Add Mods to Pack")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(600.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.query)
                        .hint_text("Search Workshop & local mods...")
                        .desired_width(260.0),
                );
                ui.selectable_value(&mut state.source_filter, None, "All");
                ui.selectable_value(
                    &mut state.source_filter,
                    Some(ModSource::Workshop),
                    "Workshop",
                );
                ui.selectable_value(&mut state.source_filter, Some(ModSource::Local), "Local");

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(subtle_button("Install .scs / .zip")).clicked() {
                        action = Some(ModalAction::InstallLocalMods);
                    }
                });
            });

            let q = state.query.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .max_height(380.0)
                .show(ui, |ui| {
                    for m in mods {
                        if let Some(ref sf) = state.source_filter {
                            if &m.source != sf {
                                continue;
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
                            .fill(BG_CAB)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    render_mod_thumb(ui, textures.get(&m.package_id), 34.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            egui::RichText::new(&m.display_name)
                                                .size(13.0)
                                                .color(TEXT_PRIMARY)
                                                .strong(),
                                        );
                                        let src_lbl = if m.source == ModSource::Workshop {
                                            "Workshop"
                                        } else {
                                            "Local"
                                        };
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · {}",
                                                m.author, src_lbl
                                            ))
                                            .size(11.5)
                                            .color(TEXT_MUTED),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if in_pack {
                                                if ui.add(teal_button("Added")).clicked() {
                                                    action = Some(ModalAction::RemoveModFromPack(
                                                        m.package_id.clone(),
                                                    ));
                                                }
                                            } else if ui.add(amber_button("+ Add")).clicked() {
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
    let _ = danger_button;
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
) -> Option<ModalAction> {
    let pkg_id = inspect_mod_id.clone()?;
    let Some(m) = mods_by_id.get(&pkg_id) else {
        *inspect_mod_id = None;
        return None;
    };

    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *inspect_mod_id = None;
        return None;
    }

    let mut action = None;
    let mut keep_open = true;

    egui::Window::new(format!("Mod Details — {}", m.display_name))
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
                    ui.label(
                        egui::RichText::new(&m.display_name)
                            .size(16.0)
                            .color(TEXT_PRIMARY)
                            .strong(),
                    );
                    ui.label(
                        egui::RichText::new(format!("by {}", m.author))
                            .size(12.5)
                            .color(TEXT_MUTED),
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
                        quiet_badge(ui, &format!("{:.1} MB", m.size_bytes as f64 / (1024.0 * 1024.0)));
                        for c in &m.categories {
                            quiet_badge(ui, c);
                        }
                    });
                });
            });

            ui.add_space(6.0);
            if !m.compatible_versions.is_empty() {
                ui.label(
                    egui::RichText::new(format!(
                        "Compatible versions: {}",
                        m.compatible_versions.join(", ")
                    ))
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
            }
            ui.label(
                egui::RichText::new(format!("Package ID: {}", m.package_id))
                    .monospace()
                    .size(11.0)
                    .color(TEXT_MUTED),
            );
            if let Some(ts) = m.workshop_updated_at {
                if let Some(dt) = chrono::DateTime::<chrono::Utc>::from_timestamp(ts as i64, 0) {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "Workshop Updated: {}",
                                dt.format("%Y-%m-%d")
                            ))
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                        if m.has_pending_workshop_update() {
                            pill_badge(ui, "Update available on Steam", AMBER, AMBER_DIM, AMBER);
                        }
                    });
                }
            }

            ui.horizontal(|ui| {
                if let Some(ref url) = m.workshop_url {
                    if ui.add(amber_button("Open Workshop")).clicked() {
                        if let Err(e) = open_external_url(url) {
                            action = Some(ModalAction::Notify(e, true));
                        }
                    }
                }
                if ui.add(subtle_button("Reveal in Explorer")).clicked() {
                    if let Err(e) = engine.reveal_path(&m.file_path) {
                        action = Some(ModalAction::Notify(e, true));
                    }
                }
            });

            if !m.description.trim().is_empty() {
                ui.separator();
                ui.label(egui::RichText::new("Description").strong());
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(&m.description).size(12.0));
                    });
            }

            if in_active_pack {
                ui.separator();
                ui.label(egui::RichText::new("Personal Note (Active Pack)").strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(note_draft)
                            .hint_text("e.g. Keep above ProMods, optional for Convoy...")
                            .desired_width(450.0),
                    );
                    if ui.add(amber_button("Save Note")).clicked() {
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
                        egui::RichText::new(format!(
                            "Conflicts in active pack: wins {wins} file(s), overridden on {overridden} file(s)"
                        ))
                        .size(12.0)
                        .color(AMBER),
                    );
                }
            }
        });

    if !keep_open {
        *inspect_mod_id = None;
    }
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
                    egui::RichText::new("Detected ETS2/ATS mod archives in your Downloads folder.")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
                if !scanning && !downloads.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(amber_button("Install All")).clicked() {
                            action = Some(ModalAction::InstallAllDownloads);
                        }
                    });
                }
            });

            if scanning {
                ui.label(
                    egui::RichText::new("Scanning Downloads...")
                        .size(12.5)
                        .color(AMBER)
                        .strong(),
                );
                return;
            }

            if downloads.is_empty() {
                ui.label(
                    egui::RichText::new("No .scs or ETS2 .zip files found in Downloads.")
                        .color(TEXT_MUTED),
                );
                return;
            }

            egui::ScrollArea::vertical()
                .max_height(340.0)
                .show(ui, |ui| {
                    for (idx, d) in downloads.iter().enumerate() {
                        egui::Frame::NONE
                            .fill(BG_CAB)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            egui::RichText::new(&d.file_name)
                                                .size(13.0)
                                                .color(TEXT_PRIMARY)
                                                .strong(),
                                        );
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
                                                    TEAL,
                                                    TEAL_DIM,
                                                    TEAL,
                                                );
                                            } else {
                                                pill_badge(ui, "New", AMBER, AMBER_DIM, AMBER);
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
                                            if ui.add(amber_button(lbl)).clicked() {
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
