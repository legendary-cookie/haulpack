use std::collections::{HashMap, HashSet};

use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::downloads::{DownloadCandidate, DownloadKind};
use crate::ets2::engine::{open_external_url, Engine};
use crate::ets2::share_codec::{
    canonical_package_keys, check_identity_conflict, find_enabled_pack_item_conflicts_indexed,
    format_conflict_rows_summary, normalize_package_identifier,
};
use crate::types::{
    evaluate_mod_compatibility, format_compat_tooltip, ArchiveType, ConflictReport,
    ModCompatStatus, ModInfo, ModSource, Modpack, ModpackItem,
};
use crate::ui::load_order::render_mod_thumb;
use crate::ui::modals::{
    AddModsModalState, ArchiveBrowserState, CompareMergeModalState, DeleteModModalState,
    FolderOverwriteModalState, ModalAction,
};
use crate::ui::theme::{
    danger_button, emerald_button, kpi_tile, modal_backdrop, palette, pill_badge, primary_button,
    quiet_badge, secondary_button, segmented_control,
};
use crate::ui::views::SourceFilterTab;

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
            let game_short = engine.paths.active_game.short_name();
            let game_ver = engine.paths.ets2_version.as_deref();
            let compat = evaluate_mod_compatibility(&m.compatible_versions, game_ver);
            let compat_tip = format_compat_tooltip(&m.compatible_versions, game_ver, game_short);
            ui.horizontal_wrapped(|ui| {
                match compat {
                    ModCompatStatus::Compatible => {
                        pill_badge(
                            ui,
                            "Compatible",
                            p.emerald,
                            p.emerald_dim,
                            p.emerald_border,
                        );
                    }
                    ModCompatStatus::Outdated => {
                        pill_badge(ui, "Outdated", p.accent, p.accent_dim, p.accent_border);
                    }
                    ModCompatStatus::Universal => {
                        quiet_badge(ui, "Any Game Version");
                    }
                    ModCompatStatus::GameVersionUnknown => {
                        quiet_badge(ui, "Game Version Unknown");
                    }
                }
                ui.label(RichText::new(compat_tip).size(11.5).color(p.text_muted));
            });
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
                    let ws_btn_label = if m.source == ModSource::Workshop {
                        "Open / Unsubscribe on Steam"
                    } else {
                        "Open Workshop"
                    };
                    if ui.add(primary_button(ctx, ws_btn_label)).clicked() {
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
                if m.source == ModSource::Local {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let del_tip = if m.archive_type == ArchiveType::Directory {
                            "Move this unpacked local mod folder to recoverable Mod Trash (.haulpack_trash)"
                        } else {
                            "Move this local mod file to recoverable Mod Trash (.haulpack_trash)"
                        };
                        if ui
                            .add(danger_button(ctx, "Delete from Disk..."))
                            .on_hover_text(del_tip)
                            .clicked()
                        {
                            action = Some(ModalAction::RequestDeleteMod(m.package_id.clone()));
                        }
                    });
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
                                    match engine.read_mod_file_text_info(&m.package_id, fpath) {
                                        Ok(read_info) => {
                                            archive_browser.preview_text = Some(read_info.text);
                                            archive_browser.preview_truncated = read_info.truncated;
                                            archive_browser.preview_bytes_read =
                                                read_info.bytes_read;
                                            archive_browser.preview_total_bytes =
                                                read_info.total_bytes;
                                            archive_browser.preview_byte_limit =
                                                read_info.byte_limit;
                                            archive_browser.preview_error = None;
                                        }
                                        Err(e) => {
                                            archive_browser.preview_text = None;
                                            archive_browser.preview_truncated = false;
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
                        if archive_browser.preview_truncated {
                            let limit_kib = archive_browser.preview_byte_limit / 1024;
                            let total_str = archive_browser
                                .preview_total_bytes
                                .map(|b| format!("{b} total bytes"))
                                .unwrap_or_else(|| "larger file".into());
                            egui::Frame::NONE
                                .fill(p.accent_dim)
                                .stroke(Stroke::new(1.0_f32, p.accent_border))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 5))
                                .show(ui, |ui| {
                                    ui.label(p.semibold(
                                        format!(
                                            "Preview truncated at {limit_kib} KiB ({} bytes shown of {total_str}).",
                                            archive_browser.preview_bytes_read
                                        ),
                                        11.0,
                                        p.accent,
                                    ));
                                });
                        }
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
    mods_by_id: &HashMap<String, ModInfo>,
    mods_by_norm_key: &HashMap<String, String>,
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

            // Validate source pack identities BEFORE constructing comparison sets so
            // contradictory rows in either pack can never be masked by intersecting keys.
            let (_, active_src_id_conflicts) = find_enabled_pack_item_conflicts_indexed(
                &active_pack.items,
                mods_by_id,
                mods_by_norm_key,
            );
            let (_, other_src_id_conflicts) = find_enabled_pack_item_conflicts_indexed(
                &other.items,
                mods_by_id,
                mods_by_norm_key,
            );

            let item_keys = |i: &ModpackItem| -> Vec<String> {
                let matched = mods_by_id.get(&i.package_id).or_else(|| {
                    let norm = normalize_package_identifier(&i.package_id)?;
                    let actual_id = mods_by_norm_key.get(&norm)?;
                    mods_by_id.get(actual_id)
                });
                if check_identity_conflict(
                    1,
                    Some(i.package_id.as_str()),
                    i.workshop_id.as_deref(),
                    matched,
                )
                .is_some()
                {
                    // Contradictory rows compare only by explicit normalized package_id so a
                    // bogus workshop_id cannot falsely classify them as already present.
                    return normalize_package_identifier(&i.package_id)
                        .into_iter()
                        .collect();
                }
                canonical_package_keys(
                    Some(i.package_id.as_str()),
                    i.workshop_id.as_deref(),
                    matched.map(|m| m.package_id.as_str()),
                )
            };
            let active_key_set: HashSet<String> = active_pack
                .items
                .iter()
                .flat_map(item_keys)
                .collect();
            let other_key_set: HashSet<String> = other
                .items
                .iter()
                .flat_map(item_keys)
                .collect();
            let only_in_other: Vec<ModpackItem> = other
                .items
                .iter()
                .filter(|i| {
                    let keys = item_keys(i);
                    keys.is_empty() || !keys.iter().any(|k| active_key_set.contains(k))
                })
                .cloned()
                .collect();
            let only_in_active: Vec<&ModpackItem> = active_pack
                .items
                .iter()
                .filter(|i| {
                    let keys = item_keys(i);
                    keys.is_empty() || !keys.iter().any(|k| other_key_set.contains(k))
                })
                .collect();

            let mut proposed_merged = active_pack.items.clone();
            proposed_merged.extend(only_in_other.iter().cloned());
            let (merge_dup_conflicts, merge_id_conflicts) =
                find_enabled_pack_item_conflicts_indexed(
                    &proposed_merged,
                    mods_by_id,
                    mods_by_norm_key,
                );

            let shared_active: Vec<String> = active_pack
                .items
                .iter()
                .filter_map(|i| item_keys(i).into_iter().next())
                .filter(|k| other_key_set.contains(k))
                .collect();
            let shared_other: Vec<String> = other
                .items
                .iter()
                .filter_map(|i| item_keys(i).into_iter().next())
                .filter(|k| active_key_set.contains(k))
                .collect();
            let shared_active_refs: Vec<&str> = shared_active.iter().map(String::as_str).collect();
            let shared_other_refs: Vec<&str> = shared_other.iter().map(String::as_str).collect();
            let order_diffs = crate::ets2::engine::compute_lis_reordered_count(
                &shared_active_refs,
                &shared_other_refs,
            );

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

            let has_source_id_conflicts =
                !active_src_id_conflicts.is_empty() || !other_src_id_conflicts.is_empty();
            if has_source_id_conflicts
                || !merge_dup_conflicts.is_empty()
                || !merge_id_conflicts.is_empty()
            {
                ui.add_space(4.0);
                egui::Frame::NONE
                    .fill(p.crimson_dim)
                    .stroke(Stroke::new(1.0_f32, p.crimson_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(p.semibold(
                            "Merge blocked: duplicate enabled mods or contradictory metadata detected:",
                            12.0,
                            p.crimson,
                        ));
                        egui::ScrollArea::vertical()
                            .id_salt("compare_merge_conflicts_scroll")
                            .max_height(110.0)
                            .show(ui, |ui| {
                                for ic in &active_src_id_conflicts {
                                    ui.label(
                                        RichText::new(format!(
                                            "• Active pack \"{}\" row #{}: {}",
                                            active_pack.name, ic.row, ic.reason
                                        ))
                                        .size(11.5)
                                        .color(p.text_primary),
                                    );
                                }
                                for ic in &other_src_id_conflicts {
                                    ui.label(
                                        RichText::new(format!(
                                            "• Selected pack \"{}\" row #{}: {}",
                                            other.name, ic.row, ic.reason
                                        ))
                                        .size(11.5)
                                        .color(p.text_primary),
                                    );
                                }
                                for dup in &merge_dup_conflicts {
                                    ui.label(
                                        RichText::new(format!(
                                            "• {} ({}) — rows {}",
                                            dup.display_name,
                                            dup.package_id,
                                            format_conflict_rows_summary(&dup.rows, 10)
                                        ))
                                        .size(11.5)
                                        .color(p.text_primary),
                                    );
                                }
                                if !has_source_id_conflicts {
                                    for ic in &merge_id_conflicts {
                                        ui.label(
                                            RichText::new(format!(
                                                "• Row #{}: {}",
                                                ic.row, ic.reason
                                            ))
                                            .size(11.5)
                                            .color(p.text_primary),
                                        );
                                    }
                                }
                            });
                    });
            }

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_merge = !only_in_other.is_empty()
                    && !has_source_id_conflicts
                    && merge_dup_conflicts.is_empty()
                    && merge_id_conflicts.is_empty();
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
                    RichText::new(
                        "Detected ETS2/ATS mod archives in your Downloads folder (installs and adds to active pack).",
                    )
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
                                            } else if matches!(d.kind, DownloadKind::ModFolder) {
                                                quiet_badge(ui, "Unpacked Folder");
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

pub fn render_delete_mod_modal(
    ctx: &egui::Context,
    state: &mut DeleteModModalState,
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

    let mut action = None;
    let mut keep_open = state.open;
    let mut close_now = false;

    egui::Window::new("Delete Local Mod from Disk")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .default_width(500.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(p.semibold(&state.display_name, 15.0, p.text_primary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                quiet_badge(
                    ui,
                    if state.is_dir {
                        "Unpacked Folder"
                    } else {
                        "Local File"
                    },
                );
                quiet_badge(
                    ui,
                    &format!("{:.1} MB", state.size_bytes as f64 / (1024.0 * 1024.0)),
                );
                pill_badge(
                    ui,
                    "Recoverable via Mod Trash (.haulpack_trash)",
                    p.emerald,
                    p.emerald_dim,
                    p.emerald_border,
                );
            });
            ui.add_space(6.0);
            egui::Frame::NONE
                .fill(p.inset)
                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(&state.file_path)
                                .monospace()
                                .size(11.0)
                                .color(p.text_secondary),
                        )
                        .wrap(),
                    );
                });

            if !state.referenced_packs.is_empty() {
                ui.add_space(8.0);
                egui::Frame::NONE
                    .fill(p.accent_dim)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(p.semibold(
                            format!(
                                "Referenced by {} saved {game_short_name} modpack(s):",
                                state.referenced_packs.len()
                            ),
                            12.0,
                            p.accent,
                        ));
                        for (_, pname) in state.referenced_packs.iter().take(6) {
                            ui.label(
                                RichText::new(format!("• {pname}"))
                                    .size(11.5)
                                    .color(p.text_primary),
                            );
                        }
                        if state.referenced_packs.len() > 6 {
                            ui.label(
                                RichText::new(format!(
                                    "...and {} more modpack(s)",
                                    state.referenced_packs.len() - 6
                                ))
                                .size(11.0)
                                .color(p.text_muted),
                            );
                        }
                        ui.add_space(4.0);
                        ui.checkbox(
                            &mut state.remove_from_packs,
                            format!(
                                "Also remove this mod from all {} referenced modpack(s)",
                                state.referenced_packs.len()
                            ),
                        );
                    });
            }

            if state.game_running {
                ui.add_space(8.0);
                egui::Frame::NONE
                    .fill(p.accent_dim)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(
                                format!(
                                    "{game_short_name} is running. Close the game before deleting."
                                ),
                                12.0,
                                p.accent,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(secondary_button(ctx, "Re-check")).clicked() {
                                        action = Some(ModalAction::RecheckDeleteModStatus);
                                    }
                                },
                            );
                        });
                    });
            }

            if let Some(ref err) = state.error {
                ui.add_space(6.0);
                egui::Frame::NONE
                    .fill(p.crimson_dim)
                    .stroke(Stroke::new(1.0_f32, p.crimson_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.add(
                            egui::Label::new(RichText::new(err).size(11.5).color(p.crimson)).wrap(),
                        );
                    });
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(secondary_button(ctx, "Open Mod Trash"))
                    .on_hover_text("Open the recoverable .haulpack_trash folder")
                    .clicked()
                {
                    action = Some(ModalAction::OpenTrashFolder);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(!state.game_running, danger_button(ctx, "Move to Mod Trash"))
                        .clicked()
                    {
                        action = Some(ModalAction::ConfirmDeleteMod {
                            package_id: state.package_id.clone(),
                            remove_from_packs: state.remove_from_packs,
                        });
                    }
                    if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                        close_now = true;
                    }
                });
            });
        });

    state.open = keep_open && !close_now;
    action
}

pub fn render_folder_overwrite_modal(
    ctx: &egui::Context,
    state: &mut FolderOverwriteModalState,
) -> Option<ModalAction> {
    if !state.open || state.collisions.is_empty() {
        return None;
    }
    let p = palette(ctx);
    modal_backdrop(ctx);
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.open = false;
        state.collisions.clear();
        return None;
    }

    let mut action = None;
    let mut keep_open = state.open;
    let mut close_now = false;

    egui::Window::new("Replace Existing Mod Folder(s)?")
        .order(egui::Order::Foreground)
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .default_width(480.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(p.semibold(
                format!(
                    "{} non-empty folder(s) already exist in your local mod directory:",
                    state.collisions.len()
                ),
                13.5,
                p.text_primary,
            ));
            ui.add_space(6.0);
            egui::Frame::NONE
                .fill(p.accent_dim)
                .stroke(Stroke::new(1.0_f32, p.accent_border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    for (_, folder_name) in &state.collisions {
                        ui.label(
                            RichText::new(format!("• {folder_name}"))
                                .monospace()
                                .size(12.0)
                                .color(p.text_primary),
                        );
                    }
                });
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Replacing an existing unpacked mod folder removes its previous contents. Confirm only if you intend to replace those folders.",
                    )
                    .size(11.5)
                    .color(p.text_secondary),
                )
                .wrap(),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(danger_button(ctx, "Replace Folder(s)"))
                        .clicked()
                    {
                        let paths = state.collisions.iter().map(|(p, _)| p.clone()).collect();
                        action = Some(ModalAction::ConfirmFolderOverwrite {
                            paths,
                            add_to_active_pack: state.add_to_active_pack,
                        });
                        close_now = true;
                    }
                    if ui.add(secondary_button(ctx, "Cancel")).clicked() {
                        close_now = true;
                    }
                });
            });
        });

    if !keep_open || close_now {
        state.open = false;
        state.collisions.clear();
    }
    action
}
