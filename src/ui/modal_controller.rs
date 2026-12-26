use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;

use eframe::egui::{self, CornerRadius, Margin, Stroke};

use crate::ets2::engine::ApplyProfileError;
use crate::ets2::share_codec::{
    find_enabled_pack_item_conflicts_indexed, format_enabled_pack_conflicts_error,
};
use crate::ets2::steam_api::fetch_workshop_collection;
use crate::types::ModpackItem;
use crate::ui::app::HaulPackApp;
use crate::ui::modals::{
    render_add_mods_modal, render_apply_modal, render_compare_merge_modal, render_conflict_modal,
    render_delete_mod_modal, render_downloads_modal, render_folder_overwrite_modal,
    render_mod_details_modal, render_paste_modal, render_share_modal, ModalAction,
};
use crate::ui::theme::{danger_button, palette};

impl HaulPackApp {
    pub(crate) fn render_modals(&mut self, ctx: &egui::Context) {
        let p = palette(ctx);
        // Modals
        if let Some(act) = render_share_modal(ctx, &mut self.share_modal) {
            match act {
                ModalAction::Notify(m, err) => self.notify(m, err),
                ModalAction::CancelShareHashing => {
                    if let Some(task) = self.tasks.cancel_share() {
                        self.share_modal.hashing_progress = None;
                        if let Some(pack) = task.export_pack {
                            if let Ok(exp) = self.engine.export_share(&pack) {
                                self.share_modal.export_data = Some(exp);
                            }
                        }
                        self.notify(
                            "Cancelled full SHA-256 hashing; exported available fingerprints",
                            false,
                        );
                    }
                }
                ModalAction::ForceFullVerifyShare => {
                    if let Some(pack) = self
                        .share_modal
                        .pack
                        .clone()
                        .or_else(|| self.active_pack().cloned())
                    {
                        self.start_share_hashing(ctx, pack, true);
                        self.notify("Forced full disk SHA-256 verification started", false);
                    }
                }
                ModalAction::RecheckServerExport(dir_opt) => {
                    self.tasks.bump_server();
                    let chosen_dir = dir_opt.or_else(|| self.engine.paths.ets2_docs_dir.clone());
                    self.share_modal.server_export_dir = chosen_dir.clone();
                    if let (Some(dir), Some(pack)) = (
                        chosen_dir,
                        self.share_modal
                            .pack
                            .clone()
                            .or_else(|| self.active_pack().cloned()),
                    ) {
                        self.share_modal.server_validation =
                            Some(self.engine.validate_server_export(&dir, &pack));
                    } else {
                        self.share_modal.server_validation = None;
                    }
                }
                ModalAction::PackageServerBundle => {
                    if let (Some(dir), Some(pack)) = (
                        self.share_modal.server_export_dir.clone(),
                        self.share_modal
                            .pack
                            .clone()
                            .or_else(|| self.active_pack().cloned()),
                    ) {
                        let slug: String = pack
                            .name
                            .to_lowercase()
                            .chars()
                            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                            .collect();
                        if let Some(dest) = rfd::FileDialog::new()
                            .set_file_name(format!("{slug}-server-packages.zip"))
                            .add_filter("ZIP Archive", &["zip"])
                            .save_file()
                        {
                            self.start_server_bundle_packaging(ctx, dir, pack, dest);
                            self.notify("Packaging dedicated server bundle...", false);
                        }
                    }
                }
                _ => {}
            }
        }

        let active_pack_name = self.active_pack().map(|pk| pk.name.clone());
        if let Some(act) = render_paste_modal(
            ctx,
            &mut self.paste_modal,
            &self.engine,
            active_pack_name.is_some(),
            active_pack_name.as_deref(),
        ) {
            match act {
                ModalAction::SwitchGame(target_game) => {
                    if self.switch_active_game(ctx, target_game, true) {
                        self.paste_modal.last_parsed_input.clear();
                    }
                }
                ModalAction::CancelPasteVerify => {
                    self.cancel_paste_verify();
                }
                ModalAction::ForceFullVerifyPaste => {
                    self.tasks.cancel_paste(None);
                    self.paste_modal.verifying_progress = None;
                    self.engine.refresh();
                    self.sync_ui_from_engine(None, false);
                    self.tasks.paste_checked_input = self.paste_modal.input.clone();
                    self.paste_modal.last_parsed_input = self.paste_modal.input.clone();
                    // Clear cached SHA-256 digests for all referenced mods BEFORE previewing so
                    // no stale "Convoy Ready" badge can linger while forced re-hashing runs or if cancelled.
                    if let Ok(pre_scan) = self.engine.parse_share(&self.paste_modal.input) {
                        let all_ids: Vec<String> = pre_scan
                            .items
                            .iter()
                            .filter(|it| it.enabled)
                            .filter_map(|it| {
                                it.matched_mod
                                    .as_ref()
                                    .map(|m| m.package_id.clone())
                                    .or_else(|| it.package_id.clone())
                            })
                            .collect();
                        self.engine.invalidate_all_fingerprints_for_ids(&all_ids);
                    }
                    match self.engine.parse_share(&self.paste_modal.input) {
                        Ok(prev) => {
                            let need_ids: Vec<String> = prev
                                .items
                                .iter()
                                .filter(|it| {
                                    it.enabled
                                        && it.status == "matched"
                                        && it.mp_optional != Some(true)
                                })
                                .filter_map(|it| {
                                    it.matched_mod
                                        .as_ref()
                                        .map(|m| m.package_id.clone())
                                        .or_else(|| it.package_id.clone())
                                })
                                .collect();
                            self.paste_modal.preview = Some(prev);
                            self.paste_modal.parse_error = None;
                            self.start_paste_hashing(ctx, &need_ids, true);
                            self.notify("Forced full disk verification started", false);
                        }
                        Err(e) => {
                            self.paste_modal.preview = None;
                            self.paste_modal.parse_error = Some(e);
                        }
                    }
                }
                ModalAction::ImportNewPack {
                    name,
                    items,
                    game_version,
                } => {
                    let (dups, id_conflicts) = find_enabled_pack_item_conflicts_indexed(
                        &items,
                        &self.engine.mods_by_id,
                        &self.mods_by_norm_key,
                    );
                    if let Some(msg) = format_enabled_pack_conflicts_error(
                        "Cannot import modpack",
                        &dups,
                        &id_conflicts,
                    ) {
                        self.notify(msg, true);
                    } else {
                        let target = self.profiles.first().map(|pr| pr.id.clone());
                        let count = items.len();
                        match self.engine.store.create_pack(
                            self.engine.paths.active_game,
                            name.clone(),
                            String::new(),
                            game_version.or_else(|| self.status.ets2_version.clone()),
                            target,
                            items,
                        ) {
                            Ok(created) => {
                                let cid = created.id.clone();
                                self.refresh_all();
                                self.select_pack(Some(cid), true);
                                self.notify(format!("Imported \"{name}\" ({count} mods)"), false);
                            }
                            Err(e) => self.notify(e, true),
                        }
                    }
                }
                ModalAction::ReplaceActivePack(items) => {
                    let (dups, id_conflicts) = find_enabled_pack_item_conflicts_indexed(
                        &items,
                        &self.engine.mods_by_id,
                        &self.mods_by_norm_key,
                    );
                    if let Some(msg) = format_enabled_pack_conflicts_error(
                        "Cannot replace active modpack",
                        &dups,
                        &id_conflicts,
                    ) {
                        self.notify(msg, true);
                    } else if let Some(mut pack) = self.active_pack().cloned() {
                        let count = items.len();
                        pack.items = items;
                        if self.save_pack_update(pack, true) {
                            self.notify(format!("Replaced active pack with {count} mods"), false);
                        }
                    }
                }
                ModalAction::ReorderActivePack(ordered_ids) => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        let rank_map: HashMap<String, usize> = ordered_ids
                            .into_iter()
                            .enumerate()
                            .map(|(i, id)| (id, i))
                            .collect();
                        pack.items.sort_by_key(|item| {
                            rank_map
                                .get(&item.package_id)
                                .copied()
                                .unwrap_or(usize::MAX)
                        });
                        if self.save_pack_update(pack, true) {
                            self.notify("Reordered matching mods", false);
                        }
                    }
                }
                ModalAction::FetchWorkshopCollection(col_id) => {
                    let expected_game = self.engine.paths.active_game;
                    let (tx, rx) = mpsc::channel();
                    let ctx_wake = ctx.clone();
                    self.tasks.collection_rx = Some(rx);
                    std::thread::spawn(move || {
                        let _ = tx.send(fetch_workshop_collection(&col_id, expected_game));
                        ctx_wake.request_repaint();
                    });
                }
                _ => {}
            }
        }

        // Cancel in-flight background hashing if user closed the corresponding modal
        if !self.share_modal.open {
            if self.tasks.cancel_share().is_some() {
                self.share_modal.hashing_progress = None;
            }
            self.share_modal.export_data = None;
        }
        if !self.paste_modal.open {
            self.tasks.cancel_paste(None);
            self.paste_modal.verifying_progress = None;
        }

        // Trigger background full SHA-256 verification ONCE per parsed pasted input (never every frame!)
        if self.paste_modal.open
            && self.tasks.paste_hash_task.is_none()
            && self.paste_modal.last_parsed_input == self.paste_modal.input
            && self.tasks.paste_dismissed_input != self.paste_modal.input
            && self.tasks.paste_checked_input != self.paste_modal.input
        {
            if let Some(ref prev) = self.paste_modal.preview {
                self.tasks.paste_checked_input = self.paste_modal.input.clone();
                self.tasks.paste_ephemeral_identities.clear();
                self.tasks.paste_ephemeral_retried.clear();
                if !prev.game_mismatch
                    && prev.duplicate_conflicts.is_empty()
                    && prev.identity_conflicts.is_empty()
                {
                    let mut seen = std::collections::HashSet::new();
                    let mut check_ids = Vec::new();
                    for it in &prev.items {
                        if !it.enabled {
                            continue;
                        }
                        if let Some(id) = it
                            .matched_mod
                            .as_ref()
                            .map(|m| m.package_id.clone())
                            .or_else(|| it.package_id.clone())
                        {
                            if seen.insert(id.clone()) {
                                check_ids.push(id);
                            }
                        }
                    }
                    self.start_paste_hashing(ctx, &check_ids, false);
                }
            }
        }

        match render_apply_modal(
            ctx,
            &mut self.apply_modal,
            self.engine.paths.active_game.short_name(),
        ) {
            Some(ModalAction::RecheckApplyStatus) => {
                if let Some(pack) = self.apply_modal.pack_snapshot.clone() {
                    let profile_id = self.apply_modal.profile_id.clone();
                    self.refresh_apply_preview_preserving_change_warning(&profile_id, &pack, None);
                }
            }
            Some(ModalAction::ApplyConfirmed {
                profile_id,
                pack_id,
            }) => {
                self.handle_apply_confirmed(&profile_id, &pack_id);
            }
            _ => {}
        }

        let active_for_conflict = self.active_pack().cloned();
        if let Some(act) = render_conflict_modal(
            ctx,
            &mut self.show_conflicts,
            self.conflicts.as_ref(),
            &self.engine.mods_by_id,
            &self.engine,
            active_for_conflict.as_ref(),
            &mut self.conflict_diff,
        ) {
            match act {
                ModalAction::FixSuggestedOrder => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        pack.items = self.engine.auto_sort(&pack.items);
                        if self.save_pack_update(pack, true) {
                            self.notify("Applied suggested ProMods / patch order", false);
                        }
                    }
                }
                ModalAction::OpenExternalConflictDiff {
                    file_path,
                    winner_package_id,
                    overridden_package_id,
                } => match self.engine.export_full_conflict_comparison(
                    &winner_package_id,
                    &overridden_package_id,
                    &file_path,
                ) {
                    Ok((diff_path, export_dir, truncated)) => {
                        let trunc_note = if truncated {
                            " (WARNING: file exceeded 32 MiB external export cap and was truncated)"
                        } else {
                            ""
                        };
                        match self.engine.open_exported_diff_file(&diff_path) {
                            Ok(()) => self.notify(
                                format!(
                                    "Opened external comparison (raw files in {}){trunc_note}",
                                    export_dir.display()
                                ),
                                truncated,
                            ),
                            Err(e) => self.notify(
                                format!(
                                    "Saved comparison to {}{trunc_note}, but could not open externally: {e}",
                                    export_dir.display()
                                ),
                                true,
                            ),
                        }
                    }
                    Err(e) => self.notify(e, true),
                },
                _ => {}
            }
        }

        if let Some(active_pk) = self.active_pack().cloned() {
            if let Some(act) = render_compare_merge_modal(
                ctx,
                &mut self.compare_merge_modal,
                &active_pk,
                &self.packs,
                &self.engine.mods_by_id,
                &self.mods_by_norm_key,
            ) {
                match act {
                    ModalAction::MergeMissingBottom(missing) => {
                        let count = missing.len();
                        let mut updated = active_pk;
                        updated.items.extend(missing);
                        let (dups, id_conflicts) = find_enabled_pack_item_conflicts_indexed(
                            &updated.items,
                            &self.engine.mods_by_id,
                            &self.mods_by_norm_key,
                        );
                        if let Some(msg) = format_enabled_pack_conflicts_error(
                            "Cannot merge modpacks",
                            &dups,
                            &id_conflicts,
                        ) {
                            self.notify(msg, true);
                        } else if self.save_pack_update(updated, true) {
                            self.notify(format!("Merged {count} missing mod(s) to bottom"), false);
                        }
                    }
                    ModalAction::PrependAsTopLayer(missing) => {
                        let count = missing.len();
                        let mut updated = active_pk;
                        let mut next = missing;
                        next.extend(updated.items);
                        updated.items = next;
                        let (dups, id_conflicts) = find_enabled_pack_item_conflicts_indexed(
                            &updated.items,
                            &self.engine.mods_by_id,
                            &self.mods_by_norm_key,
                        );
                        if let Some(msg) = format_enabled_pack_conflicts_error(
                            "Cannot prepend modpack layer",
                            &dups,
                            &id_conflicts,
                        ) {
                            self.notify(msg, true);
                        } else if self.save_pack_update(updated, true) {
                            self.notify(
                                format!("Prepended {count} missing mod(s) as top layer"),
                                false,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(ref inspect_id) = self.inspect_mod_id {
            if self.inspect_note_loaded_for.as_deref() != Some(inspect_id.as_str()) {
                self.inspect_note_draft = self
                    .active_pack()
                    .and_then(|pk| pk.items.iter().find(|i| &i.package_id == inspect_id))
                    .and_then(|i| i.note.clone())
                    .unwrap_or_default();
                self.inspect_note_loaded_for = Some(inspect_id.clone());
            }
        } else {
            self.inspect_note_loaded_for = None;
        }

        let in_active_pack = self
            .inspect_mod_id
            .as_deref()
            .and_then(|id| {
                self.active_pack()
                    .map(|pk| pk.items.iter().any(|i| i.package_id == id))
            })
            .unwrap_or(false);

        if let Some(act) = render_mod_details_modal(
            ctx,
            &mut self.inspect_mod_id,
            &self.engine.mods_by_id,
            self.conflicts.as_ref(),
            &self.textures,
            &self.engine,
            in_active_pack,
            &mut self.inspect_note_draft,
            &mut self.archive_browser,
        ) {
            match act {
                ModalAction::Notify(m, err) => self.notify(m, err),
                ModalAction::SaveModNote { package_id, note } => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        let cleaned = note.trim().to_string();
                        for item in &mut pack.items {
                            if item.package_id == package_id {
                                item.note = if cleaned.is_empty() {
                                    None
                                } else {
                                    Some(cleaned.clone())
                                };
                            }
                        }
                        if self.save_pack_update(pack, false) {
                            self.notify("Saved mod note", false);
                        }
                    }
                }
                ModalAction::RequestDeleteMod(pkg_id) => {
                    self.inspect_mod_id = None;
                    self.open_delete_mod_modal(&pkg_id);
                }
                _ => {}
            }
        }

        if let Some(act) = render_delete_mod_modal(
            ctx,
            &mut self.delete_mod_modal,
            self.engine.paths.active_game.short_name(),
        ) {
            match act {
                ModalAction::RecheckDeleteModStatus => {
                    let running = self.engine.status().ets2_running;
                    self.status.ets2_running = running;
                    self.delete_mod_modal.game_running = running;
                    if !running {
                        self.delete_mod_modal.error = None;
                    }
                }
                ModalAction::OpenTrashFolder => {
                    if let Err(e) = self.engine.open_folder("trash") {
                        self.notify(e, true);
                    }
                }
                ModalAction::ConfirmDeleteMod {
                    package_id,
                    remove_from_packs,
                } => match self.engine.delete_local_mod(&package_id, remove_from_packs) {
                    Ok(res) => {
                        self.delete_mod_modal.open = false;
                        self.delete_mod_modal.error = None;
                        self.sync_ui_from_engine(Some(ctx), true);
                        if !res.affected_pack_ids.is_empty() {
                            self.reconcile_history_after_mod_delete(
                                &res.affected_pack_ids,
                                &res.package_id,
                            );
                        }
                        let pack_note = if res.removed_from_packs > 0 {
                            format!(" and removed from {} pack(s)", res.removed_from_packs)
                        } else {
                            String::new()
                        };
                        self.notify(
                            format!(
                                "Moved \"{}\" to Mod Trash (.haulpack_trash){pack_note}",
                                res.display_name
                            ),
                            false,
                        );
                    }
                    Err(e) => {
                        self.delete_mod_modal.game_running = self.engine.status().ets2_running;
                        self.delete_mod_modal.error = Some(e);
                        self.sync_ui_from_engine(None, false);
                    }
                },
                _ => {}
            }
        }

        if let Some(ModalAction::ConfirmFolderOverwrite {
            paths,
            add_to_active_pack,
        }) = render_folder_overwrite_modal(ctx, &mut self.folder_overwrite_modal)
        {
            self.start_dropped_paths_install(ctx, paths, add_to_active_pack, true);
        }

        if let Some(act) = render_downloads_modal(
            ctx,
            &mut self.show_downloads,
            &self.downloads,
            self.scanning_downloads,
        ) {
            match act {
                ModalAction::InstallDownload(idx) => {
                    if let Some(cand) = self.downloads.get(idx).cloned() {
                        self.start_downloads_batch_install(ctx, vec![cand], true);
                    }
                }
                ModalAction::InstallAllDownloads => {
                    let cands = self.downloads.clone();
                    self.start_downloads_batch_install(ctx, cands, true);
                }
                _ => {}
            }
        }

        let active_pack_snap = self.active_pack().cloned();
        if let Some(act) = render_add_mods_modal(
            ctx,
            &mut self.add_mods_modal,
            &self.engine.mods,
            active_pack_snap.as_ref(),
            &self.textures,
        ) {
            match act {
                ModalAction::AddModToPack(m) => {
                    let m = *m;
                    if let Some(mut pack) = self.active_pack().cloned() {
                        if !pack.items.iter().any(|i| i.package_id == m.package_id) {
                            pack.items.insert(
                                0,
                                ModpackItem {
                                    package_id: m.package_id,
                                    display_name: m.display_name,
                                    enabled: true,
                                    source: Some(m.source),
                                    workshop_id: m.workshop_id,
                                    version: Some(m.version),
                                    note: None,
                                },
                            );
                            self.save_pack_update(pack, true);
                        }
                    }
                }
                ModalAction::RemoveModFromPack(pkg_id) => {
                    if let Some(mut pack) = self.active_pack().cloned() {
                        pack.items.retain(|i| i.package_id != pkg_id);
                        self.save_pack_update(pack, true);
                    }
                }
                ModalAction::InstallLocalMods => self.handle_install_local_mods(ctx),
                _ => {}
            }
        }

        // OS File Drag-and-Drop Overlay
        let hovered_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovered_files {
            let screen = ctx.screen_rect();
            egui::Area::new(egui::Id::new("os_drop_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    ui.painter().rect_filled(screen, 0.0, p.scrim);
                    ui.allocate_ui(screen.size(), |ui| {
                        ui.centered_and_justified(|ui| {
                            egui::Frame::NONE
                                .fill(p.surface)
                                .stroke(Stroke::new(2.0_f32, p.accent))
                                .corner_radius(CornerRadius::same(14))
                                .inner_margin(Margin::same(28))
                                .show(ui, |ui| {
                                    ui.vertical_centered(|ui| {
                                        ui.label(p.display(
                                            "Drop .scs, .zip, .7z, .rar, or mod folders to install",
                                            18.5,
                                            p.accent,
                                        ));
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(
                                                "Nested bundles are unpacked automatically and added to your active modpack.",
                                            )
                                            .size(12.0)
                                            .color(p.text_muted),
                                        );
                                    });
                                });
                        });
                    });
                });
        }

        let dropped_paths: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped_paths.is_empty() {
            self.start_dropped_paths_install(ctx, dropped_paths, true, false);
        }

        // Non-blocking background local installation banner
        if let Some(ref task) = self.tasks.local_install_task {
            let committing = task.committing.load(std::sync::atomic::Ordering::SeqCst);
            let cancelling = task.cancel.load(std::sync::atomic::Ordering::SeqCst);
            let label = task.label.clone();
            let mut cancel_clicked = false;
            egui::Area::new(egui::Id::new("bg_local_install_banner"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -56.0])
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(p.surface)
                        .stroke(Stroke::new(1.5_f32, p.accent))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let status_txt = if committing {
                                    format!("Finalizing {label}...")
                                } else if cancelling {
                                    format!("Cancelling {label}...")
                                } else {
                                    format!("Installing {label}...")
                                };
                                ui.label(p.semibold(status_txt, 12.5, p.text_primary));
                                ui.add_space(10.0);
                                let btn_lbl = if committing {
                                    "Finishing..."
                                } else if cancelling {
                                    "Cancelling..."
                                } else {
                                    "Cancel"
                                };
                                if ui
                                    .add_enabled(
                                        !committing && !cancelling,
                                        danger_button(ctx, btn_lbl),
                                    )
                                    .clicked()
                                {
                                    cancel_clicked = true;
                                }
                            });
                        });
                });
            if cancel_clicked {
                self.cancel_local_install();
            }
        }
    }

    pub(crate) fn handle_apply_confirmed(&mut self, profile_id: &str, pack_id: &str) {
        self.handle_apply_confirmed_inner(profile_id, pack_id, false);
    }

    pub(crate) fn handle_apply_confirmed_inner(
        &mut self,
        profile_id: &str,
        pack_id: &str,
        force: bool,
    ) {
        if self.apply_modal.game != self.engine.paths.active_game {
            self.apply_modal.open = false;
            self.apply_modal.pack_snapshot = None;
            self.notify("Active game changed; please re-open Apply.", true);
            return;
        }
        let Some(pack) = self
            .apply_modal
            .pack_snapshot
            .clone()
            .or_else(|| self.engine.store.get_pack(pack_id))
        else {
            self.apply_modal.open = false;
            self.notify("Modpack no longer exists.", true);
            return;
        };

        let expected_sha = self
            .apply_modal
            .diff
            .as_ref()
            .map(|d| d.profile_sha256.clone())
            .filter(|s| !s.is_empty());

        let Some(expected_sha) = expected_sha else {
            match self.engine.diff_profile(profile_id, &pack) {
                Ok(diff) => {
                    self.status.ets2_running = diff.ets2_running;
                    self.apply_modal.diff = Some(diff);
                    self.apply_modal.error = Some(
                        "Preview digest was missing; refreshed preview below — confirm again to apply."
                            .into(),
                    );
                }
                Err(e) => {
                    self.apply_modal.diff = None;
                    self.apply_modal.error = Some(e);
                }
            }
            return;
        };

        match self
            .engine
            .apply_profile_checked(profile_id, &pack, force, Some(&expected_sha))
        {
            Ok(res) => {
                self.apply_modal.open = false;
                self.apply_modal.pack_snapshot = None;
                self.apply_modal.error = None;
                self.sync_ui_from_engine(None, true);
                if res.applied {
                    self.notify(
                        format!("Applied {} active mods. Backup saved.", res.active_count),
                        false,
                    );
                } else {
                    self.notify(
                        "Profile already matches this modpack — no changes written and no backup created.",
                        false,
                    );
                }
            }
            Err(ApplyProfileError::StalePreview { .. }) => {
                // Keep the Apply modal open and refresh the diff so any mods added/changed on
                // disk since the preview was opened are shown clearly before re-confirmation.
                self.apply_modal.open = true;
                match self.engine.diff_profile(profile_id, &pack) {
                    Ok(fresh_diff) => {
                        self.status.ets2_running = fresh_diff.ets2_running;
                        self.apply_modal.diff = Some(fresh_diff);
                        self.apply_modal.error = Some(
                            "profile.sii changed on disk since this preview was generated. The diff below has been refreshed — review the updated changes and click Backup & Apply again if you still want to overwrite it."
                                .into(),
                        );
                        self.notify(
                            "profile.sii changed since preview; refreshed diff for confirmation",
                            true,
                        );
                    }
                    Err(e) => {
                        self.apply_modal.diff = None;
                        self.apply_modal.error = Some(format!(
                            "profile.sii changed on disk and could not be reloaded: {e}"
                        ));
                        self.notify(e, true);
                    }
                }
            }
            Err(ApplyProfileError::Failed(msg)) => {
                self.apply_modal.open = true;
                self.refresh_apply_preview_preserving_change_warning(
                    profile_id,
                    &pack,
                    Some(msg.clone()),
                );
                self.notify(msg, true);
            }
        }
    }

    /// Refreshes the Apply modal preview while checking whether `profile.sii`'s SHA-256 digest
    /// changed since the previously reviewed preview, ensuring no refresh path silently swaps
    /// the reviewed digest without alerting the user.
    pub(crate) fn refresh_apply_preview_preserving_change_warning(
        &mut self,
        profile_id: &str,
        pack: &crate::types::Modpack,
        base_error: Option<String>,
    ) {
        let prev_sha = self
            .apply_modal
            .diff
            .as_ref()
            .map(|d| d.profile_sha256.clone())
            .filter(|s| !s.is_empty());

        match self.engine.diff_profile(profile_id, pack) {
            Ok(fresh_diff) => {
                let digest_changed = prev_sha
                    .as_deref()
                    .map(|old| !old.eq_ignore_ascii_case(&fresh_diff.profile_sha256))
                    .unwrap_or(false);
                self.status.ets2_running = fresh_diff.ets2_running;
                self.apply_modal.diff = Some(fresh_diff);
                self.apply_modal.error = match (base_error, digest_changed) {
                    (Some(msg), true) => Some(format!(
                        "{msg} (Note: profile.sii also changed on disk — the diff below has been refreshed; review it carefully before retrying.)"
                    )),
                    (Some(msg), false) => Some(msg),
                    (None, true) => Some(
                        "profile.sii changed on disk since this preview was opened. The diff below has been refreshed — review the updated changes before applying."
                            .into(),
                    ),
                    (None, false) => None,
                };
            }
            Err(e) => {
                self.apply_modal.diff = None;
                self.apply_modal.error = Some(match base_error {
                    Some(msg) => format!("{msg} (Additionally, refreshing preview failed: {e})"),
                    None => e,
                });
            }
        }
    }
}
