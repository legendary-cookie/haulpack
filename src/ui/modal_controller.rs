use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;

use eframe::egui::{self, CornerRadius, Margin, Stroke};

use crate::ets2::steam_api::fetch_workshop_collection;
use crate::types::ModpackItem;
use crate::ui::app::HaulPackApp;
use crate::ui::modals::{
    render_add_mods_modal, render_apply_modal, render_compare_merge_modal, render_conflict_modal,
    render_downloads_modal, render_mod_details_modal, render_paste_modal, render_share_modal,
    ModalAction,
};
use crate::ui::theme::palette;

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
                ModalAction::ReplaceActivePack(items) => {
                    if let Some(mut pack) = self.active_pack().cloned() {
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
                if !prev.game_mismatch {
                    let referenced_ids: Vec<String> = prev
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
                    let need_ids: Vec<String> = prev
                        .items
                        .iter()
                        .filter(|it| {
                            it.enabled
                                && it.status == "matched"
                                && it.mp_optional != Some(true)
                                && it
                                    .expected_fingerprint
                                    .as_deref()
                                    .map(crate::ets2::hashfs::is_valid_sha256_fingerprint)
                                    .unwrap_or(false)
                        })
                        .filter_map(|it| {
                            it.matched_mod
                                .as_ref()
                                .map(|m| m.package_id.clone())
                                .or_else(|| it.package_id.clone())
                        })
                        .collect();
                    let mut check_ids = referenced_ids;
                    for id in need_ids {
                        if !check_ids.contains(&id) {
                            check_ids.push(id);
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
                    if let Ok(diff) = self
                        .engine
                        .diff_profile(&self.apply_modal.profile_id, &pack)
                    {
                        self.status.ets2_running = diff.ets2_running;
                        self.apply_modal.diff = Some(diff);
                    }
                }
            }
            Some(ModalAction::ApplyConfirmed {
                profile_id,
                pack_id,
            }) => {
                if self.apply_modal.game != self.engine.paths.active_game {
                    self.notify("Active game changed; please re-open Apply.", true);
                } else if let Some(pack) = self
                    .apply_modal
                    .pack_snapshot
                    .take()
                    .or_else(|| self.engine.store.get_pack(&pack_id))
                {
                    match self.engine.apply_profile(&profile_id, &pack, false) {
                        Ok(res) => {
                            self.sync_ui_from_engine(None, true);
                            self.notify(
                                format!("Applied {} active mods. Backup saved.", res.active_count),
                                false,
                            );
                        }
                        Err(e) => self.notify(e, true),
                    }
                }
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
            ) {
                match act {
                    ModalAction::MergeMissingBottom(missing) => {
                        let count = missing.len();
                        let mut updated = active_pk;
                        updated.items.extend(missing);
                        if self.save_pack_update(updated, true) {
                            self.notify(format!("Merged {count} missing mod(s) to bottom"), false);
                        }
                    }
                    ModalAction::PrependAsTopLayer(missing) => {
                        let count = missing.len();
                        let mut updated = active_pk;
                        let mut next = missing;
                        next.extend(updated.items);
                        updated.items = next;
                        if self.save_pack_update(updated, true) {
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
                _ => {}
            }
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
                        match self.engine.install_download(&cand) {
                            Ok(installed) => {
                                let count = installed.len();
                                self.sync_ui_from_engine(Some(ctx), false);
                                self.notify(
                                    format!("Installed/updated {count} mod(s) from Downloads"),
                                    false,
                                );
                            }
                            Err(e) => self.notify(e, true),
                        }
                    }
                }
                ModalAction::InstallAllDownloads => {
                    let cands = self.downloads.clone();
                    let mut total = 0usize;
                    let mut errors = Vec::new();
                    for cand in &cands {
                        match self.engine.install_download(cand) {
                            Ok(installed) => total += installed.len(),
                            Err(e) => errors.push(format!("{}: {e}", cand.file_name)),
                        }
                    }
                    self.sync_ui_from_engine(Some(ctx), false);
                    if errors.is_empty() {
                        self.notify(
                            format!("Installed/updated {total} mod(s) from Downloads"),
                            false,
                        );
                    } else {
                        self.notify(
                            format!(
                                "Installed {total} mod(s); {} failed ({})",
                                errors.len(),
                                errors[0]
                            ),
                            true,
                        );
                    }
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
                ModalAction::InstallLocalMods => self.handle_install_local_mods(),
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
                                    ui.label(p.display(
                                        "Drop .scs or .zip files to install",
                                        19.0,
                                        p.accent,
                                    ));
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
                .filter(|path| {
                    path.extension()
                        .map(|e| {
                            let s = e.to_string_lossy().to_lowercase();
                            s == "scs" || s == "zip"
                        })
                        .unwrap_or(false)
                })
                .collect()
        });
        if !dropped_paths.is_empty() {
            match self.engine.install_local_mods(dropped_paths) {
                Ok(installed) => {
                    let count = installed.len();
                    if let Some(mut pack) = self.active_pack().cloned() {
                        for m in installed {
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
                            }
                        }
                        self.save_pack_update(pack, true);
                    }
                    self.sync_ui_from_engine(None, false);
                    self.notify(format!("Installed {count} dropped mod(s)"), false);
                }
                Err(e) => self.notify(e, true),
            }
        }
    }
}
