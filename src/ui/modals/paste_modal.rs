use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::engine::{open_external_url, Engine};
use crate::ets2::share_codec::{canonical_materialized_package_id, format_conflict_rows_summary};
use crate::ets2::sii_crypto::decrypt_sii_bytes;
use crate::ets2::steam_api::extract_workshop_id_from_url;
use crate::types::{ConvoyReadiness, ModSource, ModpackItem};
use crate::ui::modals::{ModalAction, PasteModalState, PasteMode};
use crate::ui::theme::{
    emerald_button, modal_backdrop, palette, pill_badge, primary_button, quiet_badge,
    secondary_button, segmented_control,
};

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
                    if prev.is_empty_pack {
                        pill_badge(
                            ui,
                            "Empty Pack (0 mods)",
                            p.crimson,
                            p.crimson_dim,
                            p.crimson_border,
                        );
                    }
                    if prev.has_no_enabled_mods {
                        pill_badge(
                            ui,
                            "No Enabled Mods",
                            p.crimson,
                            p.crimson_dim,
                            p.crimson_border,
                        );
                    }
                    if !prev.duplicate_conflicts.is_empty() {
                        pill_badge(
                            ui,
                            &format!(
                                "{} Duplicate Conflict(s)",
                                prev.duplicate_conflicts.len()
                            ),
                            p.crimson,
                            p.crimson_dim,
                            p.crimson_border,
                        );
                    }
                    if !prev.identity_conflicts.is_empty() {
                        pill_badge(
                            ui,
                            &format!(
                                "{} Identity Conflict(s)",
                                prev.identity_conflicts.len()
                            ),
                            p.crimson,
                            p.crimson_dim,
                            p.crimson_border,
                        );
                    }
                    let enabled_total = prev.items.iter().filter(|i| i.enabled).count();
                    if enabled_total > crate::ets2::share_codec::MAX_CONVOY_SERVER_MODS {
                        pill_badge(
                            ui,
                            &format!(
                                "P2P Only ({enabled_total} > {} Dedicated Server Cap)",
                                crate::ets2::share_codec::MAX_CONVOY_SERVER_MODS
                            ),
                            p.accent,
                            p.accent_dim,
                            p.accent_border,
                        );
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
                        let has_required_items = prev
                            .items
                            .iter()
                            .any(|i| i.enabled && i.mp_optional != Some(true));
                        if !prev.game_mismatch
                            && has_required_items
                            && state.verifying_progress.is_none()
                            && ui
                                .add(secondary_button(ctx, "Force Full Verification"))
                                .on_hover_text(
                                    "Rescan disk availability and recompute SHA-256 directly from disk (ignores hash cache)",
                                )
                                .clicked()
                        {
                            action = Some(ModalAction::ForceFullVerifyPaste);
                        }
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
                        if (missing_required > 0
                            || mismatch_count > 0
                            || prev.game_version_mismatch
                            || !prev.duplicate_conflicts.is_empty()
                            || !prev.identity_conflicts.is_empty()
                            || prev.has_no_enabled_mods)
                            && ui
                                .add(secondary_button(ctx, "Copy Convoy Checklist"))
                                .clicked()
                        {
                            let mut lines = vec!["ALL TS Mod Manager Convoy Checklist:".to_string()];
                            if prev.has_no_enabled_mods {
                                lines.push(
                                    "- [EMPTY] Pack has no enabled mods (all entries are disabled)"
                                        .to_string(),
                                );
                            }
                            if prev.game_version_mismatch {
                                lines.push(format!(
                                    "- [GAME] Pack expects game version {}",
                                    prev.game_version.as_deref().unwrap_or("?")
                                ));
                            }
                            for dup in &prev.duplicate_conflicts {
                                lines.push(format!(
                                    "- [DUPLICATE] {} ({}) enabled on rows {}",
                                    dup.display_name,
                                    dup.package_id,
                                    format_conflict_rows_summary(&dup.rows, 20)
                                ));
                            }
                            for ic in &prev.identity_conflicts {
                                lines.push(format!(
                                    "- [METADATA] Row #{}: {}",
                                    ic.row, ic.reason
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

                if prev.is_empty_pack {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.label(p.semibold(
                                "This shared modpack is empty (0 mods) and cannot be imported or marked Convoy Ready.",
                                12.0,
                                p.crimson,
                            ));
                        });
                }

                if prev.has_no_enabled_mods {
                    egui::Frame::NONE
                        .fill(p.accent_dim)
                        .stroke(Stroke::new(1.0_f32, p.accent_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.label(p.semibold(
                                "No enabled mods: all entries in this shared pack are disabled, so it cannot be marked Convoy Ready.",
                                12.0,
                                p.accent,
                            ));
                        });
                }

                if !prev.duplicate_conflicts.is_empty() {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(p.semibold(
                                format!(
                                    "Import blocked: {} duplicate enabled package(s) detected after resolving aliases. Remove duplicates before importing:",
                                    prev.duplicate_conflicts.len()
                                ),
                                12.0,
                                p.crimson,
                            ));
                            egui::ScrollArea::vertical()
                                .id_salt("paste_dup_conflicts_scroll")
                                .max_height(110.0)
                                .show(ui, |ui| {
                                    for dup in &prev.duplicate_conflicts {
                                        ui.label(
                                            RichText::new(format!(
                                                "• {} ({}) — conflicting rows {}",
                                                dup.display_name,
                                                dup.package_id,
                                                format_conflict_rows_summary(&dup.rows, 10)
                                            ))
                                            .size(11.5)
                                            .color(p.text_primary),
                                        );
                                    }
                                });
                        });
                }

                if !prev.identity_conflicts.is_empty() {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(p.semibold(
                                format!(
                                    "Import blocked: {} enabled row(s) have contradictory packageId / workshopId metadata:",
                                    prev.identity_conflicts.len()
                                ),
                                12.0,
                                p.crimson,
                            ));
                            egui::ScrollArea::vertical()
                                .id_salt("paste_id_conflicts_scroll")
                                .max_height(90.0)
                                .show(ui, |ui| {
                                    for ic in &prev.identity_conflicts {
                                        ui.label(
                                            RichText::new(format!(
                                                "• Row #{}: {}",
                                                ic.row, ic.reason
                                            ))
                                            .size(11.5)
                                            .color(p.text_primary),
                                        );
                                    }
                                });
                        });
                }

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
                                        if let Some(dup_grp) = item
                                            .duplicate_conflict_group
                                            .and_then(|g| prev.duplicate_conflicts.get(g))
                                        {
                                            pill_badge(
                                                ui,
                                                &format!(
                                                    "DUPLICATE ({})",
                                                    format_conflict_rows_summary(&dup_grp.rows, 4)
                                                ),
                                                p.crimson,
                                                p.crimson_dim,
                                                p.crimson_border,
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
                    .map(|pr| {
                        !pr.items.is_empty()
                            && !pr.game_mismatch
                            && pr.duplicate_conflicts.is_empty()
                            && pr.identity_conflicts.is_empty()
                    })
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
                                    package_id: canonical_materialized_package_id(
                                        i.package_id.as_deref(),
                                        i.workshop_id.as_deref(),
                                        i.matched_mod.as_ref().map(|m| m.package_id.as_str()),
                                    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ConvoyReadiness, GameId, ShareImportPreview, ShareParsedItem};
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
                duplicate_conflicts: Vec::new(),
                identity_conflicts: Vec::new(),
                is_empty_pack: false,
                has_no_enabled_mods: false,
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
                    duplicate_conflict_group: None,
                    identity_conflict_reason: None,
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

    #[test]
    fn duplicate_enabled_share_blocks_import_and_shows_conflicting_rows() {
        let dir = tempdir().unwrap();
        let engine = Engine::new_empty_in(dir.path().to_path_buf());
        let json_dup = r#"{
            "game": "ets2",
            "name": "Dup Pack",
            "gameVersion": "1.62.4.2",
            "items": [
                {"packageId": "zurich", "displayName": "Zurich", "enabled": true},
                {"packageId": "ZURICH", "displayName": "Zurich Dup", "enabled": true}
            ]
        }"#;
        let prev = crate::ets2::share_codec::parse_shared_load_order(
            json_dup,
            &[],
            GameId::Ets2,
            Some("1.62.4.2"),
        )
        .unwrap();
        assert_eq!(prev.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev.duplicate_conflicts.len(), 1);
        assert_eq!(prev.duplicate_conflicts[0].rows, vec![1, 2]);

        let mut state = PasteModalState {
            open: true,
            input: json_dup.into(),
            last_parsed_input: json_dup.into(),
            preview: Some(prev),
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

        let _ = ctx.run(raw.clone(), |ctx| {
            let _ = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        raw.time = Some(0.1);
        let out = ctx.run(raw.clone(), |ctx| {
            let _ = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        let dup_badge = out
            .shapes
            .iter()
            .find_map(|cs| find_text_center(&cs.shape, "DUPLICATE (#1, #2)"));
        assert!(
            dup_badge.is_some(),
            "Conflicting rows must display DUPLICATE (#1, #2) badge"
        );

        let import_pt = out
            .shapes
            .iter()
            .find_map(|cs| find_text_center(&cs.shape, "Import Load Order"))
            .expect("Import Load Order button should be rendered");
        let mut click_action = None;
        raw.time = Some(0.2);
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
        let _ = ctx.run(raw, |ctx| {
            click_action = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        assert!(
            click_action.is_none(),
            "Disabled Import Load Order button must not fire when duplicate conflicts exist"
        );
    }

    #[test]
    fn paste_modal_blocks_contradictory_metadata_and_renders_large_duplicate_groups_cleanly() {
        let dir = tempdir().unwrap();
        let engine = Engine::new_empty_in(dir.path().to_path_buf());

        // 1. Contradictory metadata + 7 distinct duplicate conflict groups (all 7 accessible, not truncated at 6)
        let mut items = Vec::new();
        for g in 1..=7 {
            items.push(format!(
                r#"{{"packageId": "dup_{g}", "displayName": "Dup {g}", "enabled": true, "mpOptional": true}}"#
            ));
            items.push(format!(
                r#"{{"packageId": "DUP_{g}", "displayName": "Dup {g} Copy", "enabled": true, "mpOptional": true}}"#
            ));
        }
        items.push(r#"{"packageId": "example", "workshopId": "42", "mpOptional": true}"#.into());
        let json_multi = format!(
            r#"{{"game":"ets2","name":"Multi","gameVersion":"1.62.4.2","items":[{}]}}"#,
            items.join(",")
        );
        let prev = crate::ets2::share_codec::parse_shared_load_order(
            &json_multi,
            &[],
            GameId::Ets2,
            Some("1.62.4.2"),
        )
        .unwrap();
        assert_eq!(prev.duplicate_conflicts.len(), 7);
        assert_eq!(prev.identity_conflicts.len(), 1);
        assert_eq!(prev.convoy_readiness, ConvoyReadiness::NotReady);

        let mut state = PasteModalState {
            open: true,
            input: json_multi.clone(),
            last_parsed_input: json_multi,
            preview: Some(prev),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(raw.clone(), |ctx| {
            let _ = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        let out = ctx.run(raw.clone(), |ctx| {
            let _ = render_paste_modal(ctx, &mut state, &engine, false, None);
        });
        fn collect_texts(shape: &egui::epaint::Shape, dst: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(t) => dst.push(t.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, dst);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for cs in &out.shapes {
            collect_texts(&cs.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|t| t.contains("7 Duplicate Conflict(s)")),
            "Expected 7 Duplicate Conflict(s) badge"
        );
        assert!(
            texts.iter().any(|t| t.contains("1 Identity Conflict(s)")),
            "Expected 1 Identity Conflict(s) badge"
        );
        assert!(
            texts.iter().any(|t| t.contains("Dup 7 (dup_7)")),
            "7th duplicate conflict group must be present (not truncated at 6)"
        );

        // 2. Disabled-only share shows No Enabled Mods and Not Ready
        let disabled_json = r#"{"game":"ets2","name":"Disabled","gameVersion":"1.62.4.2","items":[{"packageId":"m1","enabled":false}]}"#;
        let prev_dis = crate::ets2::share_codec::parse_shared_load_order(
            disabled_json,
            &[],
            GameId::Ets2,
            Some("1.62.4.2"),
        )
        .unwrap();
        assert!(prev_dis.has_no_enabled_mods);
        assert_eq!(prev_dis.convoy_readiness, ConvoyReadiness::NotReady);
        let mut dis_state = PasteModalState {
            open: true,
            input: disabled_json.into(),
            last_parsed_input: disabled_json.into(),
            preview: Some(prev_dis),
            ..Default::default()
        };
        let dis_out = ctx.run(raw, |ctx| {
            let _ = render_paste_modal(ctx, &mut dis_state, &engine, false, None);
        });
        let mut dis_texts = Vec::new();
        for cs in &dis_out.shapes {
            collect_texts(&cs.shape, &mut dis_texts);
        }
        assert!(dis_texts.iter().any(|t| t == "No Enabled Mods"));
        assert!(dis_texts.iter().any(|t| t == "Not Ready"));
    }
}
