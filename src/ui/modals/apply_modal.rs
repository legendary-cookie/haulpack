use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::share_codec::format_conflict_rows_summary;
use crate::ui::modals::{ApplyModalState, ModalAction};
use crate::ui::theme::{
    kpi_tile, modal_backdrop, palette, pill_badge, primary_button, secondary_button,
};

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

                if !diff.duplicate_enabled.is_empty() {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(p.semibold(
                                format!(
                                    "Blocked: {} duplicate enabled package(s) in this modpack. Disable or remove conflicting rows first:",
                                    diff.duplicate_enabled.len()
                                ),
                                12.0,
                                p.crimson,
                            ));
                            egui::ScrollArea::vertical()
                                .id_salt("apply_dup_conflicts_scroll")
                                .max_height(110.0)
                                .show(ui, |ui| {
                                    for dup in &diff.duplicate_enabled {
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
                                });
                        });
                }

                if !diff.identity_conflicts.is_empty() {
                    egui::Frame::NONE
                        .fill(p.crimson_dim)
                        .stroke(Stroke::new(1.0_f32, p.crimson_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(p.semibold(
                                format!(
                                    "Blocked: {} enabled row(s) have contradictory packageId / workshopId metadata:",
                                    diff.identity_conflicts.len()
                                ),
                                12.0,
                                p.crimson,
                            ));
                            egui::ScrollArea::vertical()
                                .id_salt("apply_id_conflicts_scroll")
                                .max_height(90.0)
                                .show(ui, |ui| {
                                    for ic in &diff.identity_conflicts {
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

                if !diff.outdated_enabled.is_empty() {
                    egui::Frame::NONE
                        .fill(p.accent_dim)
                        .stroke(Stroke::new(1.0_f32, p.accent_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            let gv = diff
                                .detected_game_version
                                .as_deref()
                                .unwrap_or("detected version");
                            ui.label(p.semibold(
                                format!(
                                    "Version warning (non-blocking): {} enabled mod(s) do not list {game_short_name} {gv} as compatible:",
                                    diff.outdated_enabled.len()
                                ),
                                12.0,
                                p.accent,
                            ));
                            for m in diff.outdated_enabled.iter().take(6) {
                                ui.label(
                                    RichText::new(format!(
                                        "• {} (declares: {})",
                                        m.display_name,
                                        crate::types::format_compat_versions_summary(
                                            &m.compatible_versions
                                        )
                                    ))
                                    .size(11.0)
                                    .color(p.text_primary),
                                );
                            }
                            if diff.outdated_enabled.len() > 6 {
                                ui.label(
                                    RichText::new(format!(
                                        "...and {} more outdated mod(s)",
                                        diff.outdated_enabled.len() - 6
                                    ))
                                    .size(11.0)
                                    .color(p.text_muted),
                                );
                            }
                        });
                }

                if !diff.recovery_warnings.is_empty() {
                    egui::Frame::NONE
                        .fill(p.accent_dim)
                        .stroke(Stroke::new(1.0_f32, p.accent_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(p.semibold(
                                "Unrelated recovery journal warning (does not block this profile):",
                                12.0,
                                p.accent,
                            ));
                            for w in diff.recovery_warnings.iter().take(4) {
                                ui.label(
                                    RichText::new(format!("• {w}"))
                                        .size(11.0)
                                        .color(p.text_primary),
                                );
                            }
                        });
                }

                if !diff.ets2_running
                    && diff.missing_enabled.is_empty()
                    && diff.duplicate_enabled.is_empty()
                    && diff.identity_conflicts.is_empty()
                    && !diff.has_changes
                {
                    egui::Frame::NONE
                        .fill(p.emerald_dim)
                        .stroke(Stroke::new(1.0_f32, p.emerald_border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(p.semibold(
                                    "No changes needed — profile already matches this modpack.",
                                    12.0,
                                    p.emerald,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(secondary_button(ctx, "Re-check Profile"))
                                            .clicked()
                                        {
                                            action = Some(ModalAction::RecheckApplyStatus);
                                        }
                                    },
                                );
                            });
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

                if !diff.added.is_empty()
                    || !diff.removed.is_empty()
                    || !diff.label_changes.is_empty()
                {
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(p.inset)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            egui::ScrollArea::vertical()
                                .max_height(140.0)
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
                                    for lc in &diff.label_changes {
                                        ui.label(
                                            RichText::new(format!(
                                                "~ Label: \"{}\" -> \"{}\" ({})",
                                                lc.from_display_name,
                                                lc.to_display_name,
                                                lc.package_id
                                            ))
                                            .size(12.0)
                                            .color(p.accent),
                                        );
                                    }
                                });
                        });
                } else if diff.has_changes && diff.reordered_count == 0 {
                    ui.label(
                        RichText::new(
                            "Active mod entries in profile.sii will be normalized to match this modpack.",
                        )
                        .size(11.5)
                        .color(p.accent),
                    );
                }

                let footer_msg = if !diff.has_changes {
                    "Load order and mod labels already match — no file write or backup is needed."
                        .to_string()
                } else if !diff.label_changes.is_empty() {
                    format!(
                        "ALL TS Mod Manager automatically saves a timestamped backup before writing {} active mods (including {} display-name update(s)).",
                        diff.total_after,
                        diff.label_changes.len()
                    )
                } else {
                    format!(
                        "ALL TS Mod Manager automatically saves a timestamped backup before writing {} active mods.",
                        diff.total_after
                    )
                };
                ui.label(RichText::new(footer_msg).size(11.5).color(p.text_muted));
            }

            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_apply = state
                    .diff
                    .as_ref()
                    .map(|d| {
                        !d.ets2_running
                            && d.has_changes
                            && d.missing_enabled.is_empty()
                            && d.duplicate_enabled.is_empty()
                            && d.identity_conflicts.is_empty()
                    })
                    .unwrap_or(false);
                let btn_label = if state
                    .diff
                    .as_ref()
                    .map(|d| {
                        !d.has_changes
                            && !d.ets2_running
                            && d.missing_enabled.is_empty()
                            && d.duplicate_enabled.is_empty()
                            && d.identity_conflicts.is_empty()
                    })
                    .unwrap_or(false)
                {
                    "Already Up to Date"
                } else {
                    "Backup & Apply to Profile"
                };
                if ui
                    .add_enabled(can_apply, primary_button(ctx, btn_label))
                    .clicked()
                {
                    // Keep the modal open until confirmation succeeds so stale profile.sii diffs
                    // refresh in place and require explicit re-confirmation before writing.
                    action = Some(ModalAction::ApplyConfirmed {
                        profile_id: state.profile_id.clone(),
                        pack_id: state.pack_id.clone(),
                    });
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
