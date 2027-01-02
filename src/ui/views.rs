use std::collections::{HashMap, HashSet};

use eframe::egui::{self, CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

use crate::ets2::engine::{open_external_url, UpdateCheckResult};
use crate::ets2::game_config::GameConfigValues;
use crate::types::{
    evaluate_mod_compatibility, format_compat_tooltip, AppSettings, BackupEntry,
    CachedLibraryCompatCounts, ClearCrashLogMode, CrashLogReport, ModCompatStatus, ModInfo,
    ModSource, ProfileInfo, SystemStatus,
};
use crate::ui::icons::{icon_button, Icon};
use crate::ui::load_order::render_mod_thumb;
use crate::ui::theme::{
    card_frame, danger_button, emerald_button, icon_action_button, kpi_tile, palette, pill_badge,
    primary_button, quiet_badge, secondary_button, segmented_control, ActionVariant,
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum SourceFilterTab {
    #[default]
    All,
    Workshop,
    Local,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum CompatFilterTab {
    #[default]
    All,
    Compatible,
    Outdated,
    Universal,
    Unknown,
}

#[derive(Default)]
pub struct LibraryState {
    pub query: String,
    pub source_filter: SourceFilterTab,
    pub compat_filter: CompatFilterTab,
}

#[derive(Default)]
pub struct ProfilesState {
    pub confirm_restore_id: Option<String>,
    pub clone_target_id: Option<String>,
    pub clone_name_draft: String,
    pub cloning_name: Option<String>,
}

#[derive(Default)]
pub struct SettingsDraft {
    pub loaded: bool,
    pub light_theme: bool,
    pub ets2_docs_dir: String,
    pub local_mod_dir: String,
    pub steam_workshop_dir: String,
    pub steam_userdata_dir: String,
    pub launch_args: String,
    pub checking_updates: bool,
    pub update_result: Option<Result<UpdateCheckResult, String>>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum CrashLevelTab {
    #[default]
    All,
    Errors,
    Warnings,
}

#[derive(Default)]
pub struct CrashLogState {
    pub query: String,
    pub level_filter: CrashLevelTab,
    pub confirm_clear_logs: bool,
}

pub enum ViewAction {
    InstallLocalMods,
    InstallModFolder,
    RescanMods,
    OpenModsFolder,
    OpenTrashFolder,
    OpenBackupsFolder,
    OpenDownloads,
    AddModToActivePack(ModInfo),
    RemoveModFromActivePack(String),
    InspectMod(String),
    RequestDeleteMod(String),
    ImportProfile(String),
    CloneProfile {
        profile_id: String,
        new_name: String,
    },
    RestoreBackup(String),
    SaveSettings(AppSettings),
    ApplyRecommendedConfig,
    CheckForUpdates,
    ToggleStartupUpdateCheck(bool),
    CopyDiagnostics,
    ExportDiagnostics,
    OpenAppLogsFolder,
    ToggleTheme(bool),
    RefreshCrashLog,
    ClearCrashLogs(ClearCrashLogMode),
    DisableSuspectMod(String),
    Notify(String, bool),
}

#[allow(clippy::too_many_arguments)]
pub fn render_library_view(
    ui: &mut egui::Ui,
    state: &mut LibraryState,
    mods: &[ModInfo],
    textures: &HashMap<String, Option<egui::TextureHandle>>,
    has_active_pack: bool,
    active_pack_ids: &HashSet<String>,
    compat_counts: &CachedLibraryCompatCounts,
    rescanning: bool,
    downloads_count: usize,
    game_short_name: &str,
    game_version: Option<&str>,
) -> Option<ViewAction> {
    let p = palette(ui.ctx());
    let mut action = None;

    let total_compat = compat_counts.all.compatible;
    let total_outdated = compat_counts.all.outdated;
    let total_universal = compat_counts.all.universal;
    let total_unknown = compat_counts.all.unknown;

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(p.display("Mod Library", 24.0, p.text_primary));
            let compat_summary = match game_version {
                Some(gv) if total_outdated > 0 => format!(
                    "{} installed mods · {} outdated · {} version-verified · {} any-version ({game_short_name} {gv})",
                    mods.len(),
                    total_outdated,
                    total_compat,
                    total_universal
                ),
                Some(gv) => format!(
                    "{} installed mods · {} version-verified · {} any-version · 0 outdated ({game_short_name} {gv})",
                    mods.len(),
                    total_compat,
                    total_universal
                ),
                None if total_unknown > 0 => format!(
                    "{} installed mods · {} need {game_short_name} version · {} any-version · launch {game_short_name} once to detect",
                    mods.len(),
                    total_unknown,
                    total_universal
                ),
                None => format!(
                    "{} installed mods · {} any-version · launch {game_short_name} once to detect game version",
                    mods.len(),
                    total_universal
                ),
            };
            ui.label(RichText::new(compat_summary).size(12.0).color(p.text_muted));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let rescan_label = if rescanning {
                "Rescanning..."
            } else {
                "Rescan"
            };
            if icon_action_button(
                ui,
                Icon::Refresh,
                rescan_label,
                ActionVariant::Primary,
                !rescanning,
            )
            .clicked()
            {
                action = Some(ViewAction::RescanMods);
            }
            if downloads_count > 0
                && icon_action_button(
                    ui,
                    Icon::Download,
                    &format!("Downloads ({downloads_count})"),
                    ActionVariant::Emerald,
                    true,
                )
                .clicked()
            {
                action = Some(ViewAction::OpenDownloads);
            }
            if icon_action_button(
                ui,
                Icon::Trash,
                "Mod Trash",
                ActionVariant::Secondary,
                true,
            )
            .on_hover_text("Open recoverable Mod Trash folder (.haulpack_trash)")
            .clicked()
            {
                action = Some(ViewAction::OpenTrashFolder);
            }
            if icon_action_button(
                ui,
                Icon::Folder,
                "Mod Folder",
                ActionVariant::Secondary,
                true,
            )
            .clicked()
            {
                action = Some(ViewAction::OpenModsFolder);
            }
            if icon_action_button(
                ui,
                Icon::Folder,
                "Install Folder",
                ActionVariant::Secondary,
                true,
            )
            .on_hover_text("Pick an unpacked SCS mod folder to install")
            .clicked()
            {
                action = Some(ViewAction::InstallModFolder);
            }
            if icon_action_button(
                ui,
                Icon::Plus,
                "Install Files",
                ActionVariant::Secondary,
                true,
            )
            .clicked()
            {
                action = Some(ViewAction::InstallLocalMods);
            }
        });
    });

    ui.add_space(4.0);

    let q = state.query.trim().to_lowercase();
    let filtered: Vec<&ModInfo> = mods
        .iter()
        .filter(|m| {
            match state.source_filter {
                SourceFilterTab::All => {}
                SourceFilterTab::Workshop => {
                    if m.source != ModSource::Workshop {
                        return false;
                    }
                }
                SourceFilterTab::Local => {
                    if m.source != ModSource::Local {
                        return false;
                    }
                }
            }
            match state.compat_filter {
                CompatFilterTab::All => {}
                CompatFilterTab::Compatible => {
                    if evaluate_mod_compatibility(&m.compatible_versions, game_version)
                        != ModCompatStatus::Compatible
                    {
                        return false;
                    }
                }
                CompatFilterTab::Outdated => {
                    if evaluate_mod_compatibility(&m.compatible_versions, game_version)
                        != ModCompatStatus::Outdated
                    {
                        return false;
                    }
                }
                CompatFilterTab::Universal => {
                    if evaluate_mod_compatibility(&m.compatible_versions, game_version)
                        != ModCompatStatus::Universal
                    {
                        return false;
                    }
                }
                CompatFilterTab::Unknown => {
                    if evaluate_mod_compatibility(&m.compatible_versions, game_version)
                        != ModCompatStatus::GameVersionUnknown
                    {
                        return false;
                    }
                }
            }
            if q.is_empty() {
                return true;
            }
            m.display_name.to_lowercase().contains(&q)
                || m.author.to_lowercase().contains(&q)
                || m.categories.iter().any(|c| c.to_lowercase().contains(&q))
        })
        .collect();

    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.query)
                .hint_text("Search by mod name, author, or category...")
                .desired_width(280.0),
        );
        if !state.query.is_empty()
            && icon_button(
                ui,
                Icon::Close,
                "Clear search",
                p.text_muted,
                p.text_primary,
                true,
            )
            .clicked()
        {
            state.query.clear();
        }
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
        let tab_counts = match state.source_filter {
            SourceFilterTab::All => compat_counts.all,
            SourceFilterTab::Workshop => compat_counts.workshop,
            SourceFilterTab::Local => compat_counts.local,
        };
        let tab_compat = tab_counts.compatible;
        let tab_outdated = tab_counts.outdated;
        let tab_universal = tab_counts.universal;
        let tab_unknown = tab_counts.unknown;
        let lbl_compat = if tab_compat > 0 {
            format!("Compatible ({tab_compat})")
        } else {
            "Compatible".to_string()
        };
        let lbl_outdated = if tab_outdated > 0 {
            format!("Outdated ({tab_outdated})")
        } else {
            "Outdated".to_string()
        };
        let lbl_universal = if tab_universal > 0 {
            format!("Any Ver ({tab_universal})")
        } else {
            "Any Ver".to_string()
        };
        let lbl_unknown = if tab_unknown > 0 {
            format!("Ver ? ({tab_unknown})")
        } else {
            "Ver ?".to_string()
        };
        segmented_control(
            ui,
            &mut state.compat_filter,
            &[
                (CompatFilterTab::All, "Any Status"),
                (CompatFilterTab::Compatible, lbl_compat.as_str()),
                (CompatFilterTab::Outdated, lbl_outdated.as_str()),
                (CompatFilterTab::Universal, lbl_universal.as_str()),
                (CompatFilterTab::Unknown, lbl_unknown.as_str()),
            ],
            false,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            quiet_badge(ui, &format!("{} of {}", filtered.len(), mods.len()));
        });
    });

    ui.add_space(4.0);

    let col_count = if ui.available_width() >= 960.0 { 3 } else { 2 };
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if filtered.is_empty() {
                card_frame(ui.ctx()).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        ui.label(p.semibold("No mods match this filter", 14.0, p.text_primary));
                        ui.label(
                            RichText::new("Clear the search box or switch source filter.")
                                .size(12.0)
                                .color(p.text_muted),
                        );
                        ui.add_space(12.0);
                    });
                });
                return;
            }

            for chunk in filtered.chunks(col_count) {
                ui.columns(col_count, |cols| {
                    for (col_idx, m) in chunk.iter().enumerate() {
                        cols[col_idx].add_space(2.0);
                        card_frame(cols[col_idx].ctx()).show(&mut cols[col_idx], |ui| {
                            ui.set_min_height(114.0);
                            ui.horizontal_top(|ui| {
                                render_mod_thumb(ui, textures.get(&m.package_id), 46.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    let title_resp = ui.add(
                                        egui::Label::new(p.semibold(
                                            &m.display_name,
                                            13.5,
                                            p.text_primary,
                                        ))
                                        .truncate()
                                        .sense(Sense::click()),
                                    );
                                    if title_resp.clicked() {
                                        action = Some(ViewAction::InspectMod(m.package_id.clone()));
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("by {}", m.author))
                                                .size(11.5)
                                                .color(p.text_muted),
                                        )
                                        .truncate(),
                                    );
                                    ui.horizontal_wrapped(|ui| {
                                        if m.source == ModSource::Workshop {
                                            quiet_badge(ui, "Workshop");
                                        } else {
                                            quiet_badge(ui, "Local");
                                        }
                                        let ver_trimmed =
                                            m.version.trim().trim_start_matches(['v', 'V']);
                                        if !ver_trimmed.is_empty() {
                                            quiet_badge(ui, &format!("v{ver_trimmed}"));
                                        }
                                        let compat_status = evaluate_mod_compatibility(
                                            &m.compatible_versions,
                                            game_version,
                                        );
                                        let compat_tip = format_compat_tooltip(
                                            &m.compatible_versions,
                                            game_version,
                                            game_short_name,
                                        );
                                        match compat_status {
                                            ModCompatStatus::Outdated => {
                                                pill_badge(
                                                    ui,
                                                    "Outdated",
                                                    p.accent,
                                                    p.accent_dim,
                                                    p.accent_border,
                                                )
                                                .on_hover_text(compat_tip);
                                            }
                                            ModCompatStatus::Compatible => {
                                                pill_badge(
                                                    ui,
                                                    "Compatible",
                                                    p.emerald,
                                                    p.emerald_dim,
                                                    p.emerald_border,
                                                )
                                                .on_hover_text(compat_tip);
                                            }
                                            ModCompatStatus::GameVersionUnknown => {
                                                quiet_badge(ui, "Ver ?").on_hover_text(compat_tip);
                                            }
                                            ModCompatStatus::Universal => {
                                                quiet_badge(ui, "Any Ver")
                                                    .on_hover_text(compat_tip);
                                            }
                                        }
                                        if m.has_pending_workshop_update() {
                                            pill_badge(
                                                ui,
                                                "Update",
                                                p.accent,
                                                p.accent_dim,
                                                p.accent_border,
                                            );
                                        }
                                        if let Some(cat) = m.categories.first() {
                                            quiet_badge(ui, cat);
                                        }
                                    });
                                });
                            });

                            ui.add_space(6.0);
                            let sep_rect = ui.available_rect_before_wrap();
                            ui.painter().line_segment(
                                [
                                    egui::pos2(sep_rect.left(), sep_rect.top()),
                                    egui::pos2(sep_rect.right(), sep_rect.top()),
                                ],
                                Stroke::new(1.0_f32, p.border_subtle),
                            );
                            ui.add_space(6.0);

                            ui.horizontal(|ui| {
                                let short_id = m
                                    .workshop_id
                                    .as_deref()
                                    .map(|id| format!("#{id}"))
                                    .unwrap_or_else(|| m.package_id.clone());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(short_id)
                                            .monospace()
                                            .size(10.5)
                                            .color(p.text_muted),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if has_active_pack {
                                            let in_pack = active_pack_ids.contains(&m.package_id);
                                            if in_pack {
                                                if ui
                                                    .add(emerald_button(ui.ctx(), "In Pack"))
                                                    .on_hover_text(
                                                        "Click to remove from active pack",
                                                    )
                                                    .clicked()
                                                {
                                                    action =
                                                        Some(ViewAction::RemoveModFromActivePack(
                                                            m.package_id.clone(),
                                                        ));
                                                }
                                            } else if ui
                                                .add(primary_button(ui.ctx(), "+ Add"))
                                                .clicked()
                                            {
                                                action = Some(ViewAction::AddModToActivePack(
                                                    (*m).clone(),
                                                ));
                                            }
                                        }
                                        if m.source == ModSource::Local {
                                            if icon_button(
                                                ui,
                                                Icon::Trash,
                                                "Move mod to recoverable Mod Trash...",
                                                p.text_muted,
                                                p.crimson,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                action = Some(ViewAction::RequestDeleteMod(
                                                    m.package_id.clone(),
                                                ));
                                            }
                                        } else if let Some(ref url) = m.workshop_url {
                                            if icon_button(
                                                ui,
                                                Icon::ExternalLink,
                                                "Open / Unsubscribe on Steam Workshop",
                                                p.text_muted,
                                                p.text_primary,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                if let Err(e) = open_external_url(url) {
                                                    action = Some(ViewAction::Notify(e, true));
                                                }
                                            }
                                        }
                                    },
                                );
                            });
                        });
                    }
                });
                ui.add_space(4.0);
            }
        });

    action
}

pub fn render_profiles_view(
    ui: &mut egui::Ui,
    state: &mut ProfilesState,
    profiles: &[ProfileInfo],
    backups: &[BackupEntry],
    game_short_name: &str,
) -> Option<ViewAction> {
    let p = palette(ui.ctx());
    let mut action = None;

    ui.label(p.display(
        format!("{game_short_name} Profiles & Backups"),
        24.0,
        p.text_primary,
    ));
    ui.label(
        RichText::new(
            "Import your current in-game load order as a modpack, or restore a previous profile.sii backup.",
        )
        .size(12.0)
        .color(p.text_muted),
    );

    ui.add_space(10.0);
    if let Some(ref active_clone) = state.cloning_name {
        egui::Frame::NONE
            .fill(p.accent_dim)
            .stroke(egui::Stroke::new(1.0_f32, p.accent_border))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!(
                            "Cloning profile \"{active_clone}\" in background (streaming copy + SHA-256 & save verification)..."
                        ))
                        .size(12.0)
                        .color(p.text_primary),
                    );
                });
            });
        ui.add_space(8.0);
    }
    ui.label(p.semibold(
        format!("Detected {game_short_name} Profiles"),
        13.5,
        p.text_secondary,
    ));

    if profiles.is_empty() {
        card_frame(ui.ctx()).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "No {game_short_name} profiles detected. Verify your game paths in Settings."
                ))
                .color(p.text_muted),
            );
        });
    } else {
        for chunk in profiles.chunks(2) {
            ui.columns(2, |cols| {
                for (i, prof) in chunk.iter().enumerate() {
                    card_frame(cols[i].ctx()).show(&mut cols[i], |ui| {
                        ui.horizontal(|ui| {
                            ui.label(p.semibold(&prof.profile_name, 15.5, p.text_primary));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let lbl = if prof.storage_type == "steam_cloud" {
                                        "Steam Cloud"
                                    } else {
                                        "Local"
                                    };
                                    pill_badge(ui, lbl, p.emerald, p.emerald_dim, p.emerald_border);
                                },
                            );
                        });
                        let comp = if prof.company_name.is_empty() {
                            String::new()
                        } else {
                            format!("Company: {} · ", prof.company_name)
                        };
                        ui.label(
                            RichText::new(format!("{comp}{} active mods", prof.mod_count))
                                .size(12.0)
                                .color(p.accent),
                        );
                        ui.add_space(8.0);
                        if prof.is_corrupted {
                            let badge_text = if prof
                                .unreadable_reason
                                .as_deref()
                                .map(|r| r.contains("BSII"))
                                .unwrap_or(false)
                            {
                                "Binary BSII profile.sii"
                            } else if prof
                                .unreadable_reason
                                .as_deref()
                                .map(|r| {
                                    r.to_lowercase().contains("lock")
                                        || r.to_lowercase().contains("denied")
                                })
                                .unwrap_or(false)
                            {
                                "Locked profile.sii"
                            } else {
                                "Corrupted profile.sii"
                            };
                            pill_badge(ui, badge_text, p.crimson, p.crimson_dim, p.crimson_border);
                            let hint = prof
                                .unreadable_reason
                                .as_deref()
                                .unwrap_or("Restore a backup below to recover this profile.");
                            ui.label(RichText::new(hint).size(11.5).color(p.text_muted));
                        } else if state.clone_target_id.as_deref() == Some(prof.id.as_str()) {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut state.clone_name_draft)
                                        .hint_text("New profile name")
                                        .desired_width(180.0),
                                );
                                if ui.add(primary_button(ui.ctx(), "Confirm")).clicked() {
                                    let new_name = state.clone_name_draft.trim().to_string();
                                    if !new_name.is_empty() {
                                        action = Some(ViewAction::CloneProfile {
                                            profile_id: prof.id.clone(),
                                            new_name,
                                        });
                                        state.clone_target_id = None;
                                    }
                                }
                                if ui.add(secondary_button(ui.ctx(), "Cancel")).clicked() {
                                    state.clone_target_id = None;
                                }
                            });
                        } else {
                            ui.horizontal(|ui| {
                                if icon_action_button(
                                    ui,
                                    Icon::Download,
                                    "Import Load Order as Modpack",
                                    ActionVariant::Primary,
                                    true,
                                )
                                .clicked()
                                {
                                    action = Some(ViewAction::ImportProfile(prof.id.clone()));
                                }
                                if prof.storage_type == "local" {
                                    let clone_enabled = state.cloning_name.is_none();
                                    if ui
                                        .add_enabled(
                                            clone_enabled,
                                            secondary_button(ui.ctx(), "Clone"),
                                        )
                                        .clicked()
                                    {
                                        state.clone_target_id = Some(prof.id.clone());
                                        state.clone_name_draft =
                                            format!("{} Copy", prof.profile_name);
                                    }
                                }
                            });
                        }
                    });
                }
            });
            ui.add_space(4.0);
        }
    }

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(p.semibold("Automatic Profile Backups", 13.5, p.text_secondary));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_action_button(
                ui,
                Icon::Folder,
                "Open Backups Folder",
                ActionVariant::Secondary,
                true,
            )
            .clicked()
            {
                action = Some(ViewAction::OpenBackupsFolder);
            }
        });
    });

    if backups.is_empty() {
        card_frame(ui.ctx()).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(
                    "No backups yet for this game. ALL TS Mod Manager creates a verified backup every time you apply a modpack.",
                )
                .size(12.0)
                .color(p.text_muted),
            );
        });
    } else {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for b in backups {
                    card_frame(ui.ctx()).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(p.semibold(&b.profile_name, 13.5, p.text_primary));
                                    let g_lbl =
                                        b.game.unwrap_or(crate::types::GameId::Ets2).short_name();
                                    quiet_badge(ui, g_lbl);
                                });
                                let nice_time = chrono::DateTime::parse_from_rfc3339(&b.created_at)
                                    .map(|dt| {
                                        dt.with_timezone(&chrono::Local)
                                            .format("%Y-%m-%d %H:%M")
                                            .to_string()
                                    })
                                    .unwrap_or_else(|_| b.created_at.clone());
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {:.1} KB",
                                        nice_time,
                                        b.size_bytes as f64 / 1024.0
                                    ))
                                    .monospace()
                                    .size(11.5)
                                    .color(p.text_muted),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if state.confirm_restore_id.as_deref() == Some(&b.id) {
                                        if ui.add(secondary_button(ui.ctx(), "Cancel")).clicked() {
                                            state.confirm_restore_id = None;
                                        }
                                        if ui
                                            .add(primary_button(ui.ctx(), "Confirm Restore"))
                                            .clicked()
                                        {
                                            state.confirm_restore_id = None;
                                            action = Some(ViewAction::RestoreBackup(b.id.clone()));
                                        }
                                    } else if ui
                                        .add(secondary_button(ui.ctx(), "Restore"))
                                        .clicked()
                                    {
                                        state.confirm_restore_id = Some(b.id.clone());
                                    }
                                },
                            );
                        });
                    });
                }
            });
    }

    action
}

pub fn render_settings_view(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    current_settings: &AppSettings,
    status: &SystemStatus,
    game_cfg: &GameConfigValues,
    data_dir: &std::path::Path,
    has_recorded_panic: bool,
) -> Option<ViewAction> {
    let p = palette(ui.ctx());
    if !draft.loaded {
        draft.light_theme = current_settings.light_theme;
        let ov = match current_settings.active_game {
            crate::types::GameId::Ets2 => &current_settings.ets2_paths,
            crate::types::GameId::Ats => &current_settings.ats_paths,
        };
        draft.ets2_docs_dir = ov
            .docs_dir
            .clone()
            .or_else(|| {
                if current_settings.active_game == crate::types::GameId::Ets2 {
                    current_settings.ets2_docs_dir.clone()
                } else {
                    None
                }
            })
            .unwrap_or_default();
        draft.local_mod_dir = ov
            .local_mod_dir
            .clone()
            .or_else(|| {
                if current_settings.active_game == crate::types::GameId::Ets2 {
                    current_settings.local_mod_dir.clone()
                } else {
                    None
                }
            })
            .unwrap_or_default();
        draft.steam_workshop_dir = ov
            .steam_workshop_dir
            .clone()
            .or_else(|| {
                if current_settings.active_game == crate::types::GameId::Ets2 {
                    current_settings.steam_workshop_dir.clone()
                } else {
                    None
                }
            })
            .unwrap_or_default();
        draft.steam_userdata_dir = current_settings
            .steam_userdata_dir
            .clone()
            .unwrap_or_default();
        draft.launch_args = match current_settings.active_game {
            crate::types::GameId::Ets2 => current_settings.ets2_launch_args.clone(),
            crate::types::GameId::Ats => current_settings.ats_launch_args.clone(),
        };
        draft.loaded = true;
    }

    let game_short = current_settings.active_game.short_name();
    let app_id = current_settings.active_game.steam_app_id();
    let mut action = None;

    ui.label(p.display("Settings", 24.0, p.text_primary));
    ui.label(
        RichText::new(format!(
            "Configure theme appearance, directory overrides, updates, and diagnostics for {game_short}."
        ))
        .size(12.0)
        .color(p.text_muted),
    );
    ui.add_space(8.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
    // Appearance Card
    card_frame(ui.ctx()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(p.semibold("Appearance", 14.0, p.text_primary));
                ui.label(
                    RichText::new("Switch between Carbon Night (cab telemetry) and Dispatch Paper (daylight).")
                        .size(11.5)
                        .color(p.text_muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut light = current_settings.light_theme;
                if segmented_control(
                    ui,
                    &mut light,
                    &[(false, "Carbon Night"), (true, "Dispatch Paper")],
                    false,
                ) {
                    draft.light_theme = light;
                    action = Some(ViewAction::ToggleTheme(light));
                }
            });
        });
    });

    ui.add_space(6.0);

    // Directories Card
    card_frame(ui.ctx()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(p.semibold(
            format!("{game_short} & Steam Directories"),
            14.0,
            p.text_primary,
        ));
        ui.label(
            RichText::new(
                "Leave any path blank to use automatic Windows Registry and VDF detection.",
            )
            .size(11.5)
            .color(p.text_muted),
        );
        ui.add_space(6.0);

        let mut path_row = |label: &str, val: &mut String, hint: Option<&str>| {
            ui.label(p.semibold(label, 12.0, p.text_secondary));
            ui.horizontal(|ui| {
                let avail = (ui.available_width() - 108.0).max(260.0);
                ui.add(
                    egui::TextEdit::singleline(val)
                        .hint_text(hint.unwrap_or("Auto-detect"))
                        .font(egui::TextStyle::Monospace)
                        .desired_width(avail),
                );
                if icon_action_button(ui, Icon::Folder, "Browse", ActionVariant::Secondary, true)
                    .clicked()
                {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        *val = dir.to_string_lossy().into_owned();
                    }
                }
            });
            ui.add_space(4.0);
        };

        path_row(
            &format!("{game_short} Documents Directory"),
            &mut draft.ets2_docs_dir,
            status.ets2_docs_dir.as_deref(),
        );
        path_row(
            "Local Mod Folder (.scs / .zip)",
            &mut draft.local_mod_dir,
            status.local_mod_dir.as_deref(),
        );
        path_row(
            &format!("Steam Workshop Content Folder ({app_id})"),
            &mut draft.steam_workshop_dir,
            status.steam_workshop_dir.as_deref(),
        );
        path_row(
            "Steam Userdata Folder (for Steam Cloud profiles)",
            &mut draft.steam_userdata_dir,
            status.steam_userdata_dir.as_deref(),
        );

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_action_button(
                    ui,
                    Icon::Check,
                    "Save & Rescan",
                    ActionVariant::Primary,
                    true,
                )
                .clicked()
                {
                    let opt = |s: &str| {
                        let t = s.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    };
                    let mut next_settings = current_settings.clone();
                    let ov = crate::types::GamePathOverrides {
                        docs_dir: opt(&draft.ets2_docs_dir),
                        local_mod_dir: opt(&draft.local_mod_dir),
                        steam_workshop_dir: opt(&draft.steam_workshop_dir),
                    };
                    match current_settings.active_game {
                        crate::types::GameId::Ets2 => {
                            next_settings.ets2_paths = ov;
                            next_settings.ets2_docs_dir = None;
                            next_settings.local_mod_dir = None;
                            next_settings.steam_workshop_dir = None;
                        }
                        crate::types::GameId::Ats => next_settings.ats_paths = ov,
                    }
                    next_settings.steam_userdata_dir = opt(&draft.steam_userdata_dir);
                    match current_settings.active_game {
                        crate::types::GameId::Ets2 => {
                            next_settings.ets2_launch_args = draft.launch_args.trim().to_string();
                        }
                        crate::types::GameId::Ats => {
                            next_settings.ats_launch_args = draft.launch_args.trim().to_string();
                        }
                    }
                    action = Some(ViewAction::SaveSettings(next_settings));
                }
            });
        });
    });

    ui.add_space(6.0);

    // Game Config & Launch Card
    card_frame(ui.ctx()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(p.semibold("Game Config & Launch", 14.0, p.text_primary));
            if game_cfg.exists && !game_cfg.needs_recommended() {
                pill_badge(
                    ui,
                    "Recommended",
                    p.emerald,
                    p.emerald_dim,
                    p.emerald_border,
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if game_cfg.exists
                    && game_cfg.needs_recommended()
                    && ui
                        .add(primary_button(ui.ctx(), "Apply Recommended Settings"))
                        .clicked()
                {
                    action = Some(ViewAction::ApplyRecommendedConfig);
                }
            });
        });
        if game_cfg.exists {
            ui.horizontal_wrapped(|ui| {
                let sf = game_cfg.g_save_format.as_deref().unwrap_or("unset");
                if game_cfg.has_save_format_warning() {
                    pill_badge(
                        ui,
                        &format!("g_save_format={sf} (binary BSII!)"),
                        p.crimson,
                        p.crimson_dim,
                        p.crimson_border,
                    );
                } else {
                    quiet_badge(ui, &format!("g_save_format={sf}"));
                }
                let buf = game_cfg
                    .r_buffer_page_size
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unset".into());
                if game_cfg.has_buffer_warning() {
                    pill_badge(
                        ui,
                        &format!("r_buffer_page_size={buf} (<30, ProMods risk)"),
                        p.accent,
                        p.accent_dim,
                        p.accent_border,
                    );
                } else {
                    quiet_badge(ui, &format!("r_buffer_page_size={buf}"));
                }
                quiet_badge(
                    ui,
                    &format!(
                        "g_developer={}",
                        game_cfg.g_developer.as_deref().unwrap_or("unset")
                    ),
                );
                quiet_badge(
                    ui,
                    &format!(
                        "g_console={}",
                        game_cfg.g_console.as_deref().unwrap_or("unset")
                    ),
                );
            });
        } else {
            ui.label(
                RichText::new("config.cfg not found in the detected documents folder.")
                    .size(11.5)
                    .color(p.text_muted),
            );
        }
        ui.add_space(6.0);
        ui.label(p.semibold(
            format!("{game_short} Custom Launch Arguments"),
            12.0,
            p.text_secondary,
        ));
        ui.horizontal(|ui| {
            let avail = (ui.available_width() - 120.0).max(240.0);
            ui.add(
                egui::TextEdit::singleline(&mut draft.launch_args)
                    .hint_text("-nointro -mm_pool_size 8192")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(avail),
            );
            if ui.add(secondary_button(ui.ctx(), "Save Args")).clicked() {
                match crate::ets2::game_config::validate_launch_args(&draft.launch_args) {
                    Ok(_) => {
                        let mut next_settings = current_settings.clone();
                        match current_settings.active_game {
                            crate::types::GameId::Ets2 => {
                                next_settings.ets2_launch_args =
                                    draft.launch_args.trim().to_string();
                            }
                            crate::types::GameId::Ats => {
                                next_settings.ats_launch_args =
                                    draft.launch_args.trim().to_string();
                            }
                        }
                        action = Some(ViewAction::SaveSettings(next_settings));
                    }
                    Err(e) => action = Some(ViewAction::Notify(e, true)),
                }
            }
        });
    });

    ui.add_space(6.0);

    // Updates Card
    card_frame(ui.ctx()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(p.semibold(
                    format!("ALL TS Mod Manager v{}", env!("CARGO_PKG_VERSION")),
                    14.0,
                    p.text_primary,
                ));
                match &draft.update_result {
                    None => {
                        ui.label(
                            RichText::new("Check GitHub Releases for newer versions.")
                                .size(11.5)
                                .color(p.text_muted),
                        );
                    }
                    Some(Ok(res)) if res.update_available => {
                        ui.label(
                            RichText::new(format!(
                                "Update available: v{} (current v{})",
                                res.latest_version, res.current_version
                            ))
                            .size(11.5)
                            .color(p.emerald),
                        );
                    }
                    Some(Ok(res)) => {
                        ui.label(
                            RichText::new(format!("Up to date (latest v{})", res.latest_version))
                                .size(11.5)
                                .color(p.text_muted),
                        );
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).size(11.5).color(p.crimson));
                    }
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let lbl = if draft.checking_updates {
                    "Checking..."
                } else {
                    "Check for Updates"
                };
                if ui
                    .add_enabled(!draft.checking_updates, secondary_button(ui.ctx(), lbl))
                    .clicked()
                {
                    action = Some(ViewAction::CheckForUpdates);
                }
                if let Some(Ok(res)) = &draft.update_result {
                    if res.update_available
                        && ui.add(emerald_button(ui.ctx(), "Open Release")).clicked()
                    {
                        if let Err(e) = open_external_url(&res.release_url) {
                            action = Some(ViewAction::Notify(e, true));
                        }
                    }
                }
            });
        });
        ui.add_space(6.0);
        let mut auto_check = current_settings.check_updates_on_startup;
        if ui
            .checkbox(
                &mut auto_check,
                RichText::new("Check GitHub Releases for updates automatically on startup")
                    .size(11.5)
                    .color(p.text_secondary),
            )
            .changed()
        {
            action = Some(ViewAction::ToggleStartupUpdateCheck(auto_check));
        }
    });

    ui.add_space(6.0);

    // Diagnostics & Support Card
    card_frame(ui.ctx()).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(p.semibold("Diagnostics & Support Logs", 14.0, p.text_primary));
            if has_recorded_panic {
                pill_badge(
                    ui,
                    "Previous app panic recorded",
                    p.accent,
                    p.accent_dim,
                    p.accent_border,
                );
            }
        });
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "App logs & panic traces: {} (personal paths & Steam IDs are automatically redacted when copied)",
                    crate::diagnostics::app_logs_dir(data_dir).display()
                ))
                .size(11.5)
                .color(p.text_muted),
            )
            .wrap(),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if icon_action_button(
                ui,
                Icon::Copy,
                "Copy Sanitized Report",
                ActionVariant::Secondary,
                true,
            )
            .clicked()
            {
                action = Some(ViewAction::CopyDiagnostics);
            }
            if ui
                .add(secondary_button(ui.ctx(), "Export Diagnostics..."))
                .clicked()
            {
                action = Some(ViewAction::ExportDiagnostics);
            }
            if icon_action_button(
                ui,
                Icon::Folder,
                "Open Logs Folder",
                ActionVariant::Secondary,
                true,
            )
            .clicked()
            {
                action = Some(ViewAction::OpenAppLogsFolder);
            }
        });
    });
    ui.add_space(8.0);
        });

    action
}

pub fn render_crash_log_view(
    ui: &mut egui::Ui,
    state: &mut CrashLogState,
    report: &CrashLogReport,
    has_active_pack: bool,
    game_running: bool,
) -> Option<ViewAction> {
    let p = palette(ui.ctx());
    let mut action = None;

    let has_any_log = report.log_exists || report.crash_file_exists;
    if !has_any_log {
        state.confirm_clear_logs = false;
    }

    ui.horizontal(|ui| {
        ui.label(p.display("Crash & Error Analyzer", 24.0, p.text_primary));
        if report.crash_file_exists {
            pill_badge(
                ui,
                "game.crash.txt present",
                p.crimson,
                p.crimson_dim,
                p.crimson_border,
            );
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_action_button(ui, Icon::Refresh, "Refresh", ActionVariant::Primary, true)
                .clicked()
            {
                action = Some(ViewAction::RefreshCrashLog);
            }
            if has_any_log {
                if state.confirm_clear_logs {
                    if ui.add(secondary_button(ui.ctx(), "Cancel")).clicked() {
                        state.confirm_clear_logs = false;
                    }
                    if report.crash_file_exists && report.log_exists {
                        if ui
                            .add_enabled(
                                !game_running,
                                secondary_button(ui.ctx(), "Clear Crash Only"),
                            )
                            .on_hover_text("Removes game.crash.txt while keeping game.log.txt")
                            .clicked()
                        {
                            state.confirm_clear_logs = false;
                            action = Some(ViewAction::ClearCrashLogs(
                                ClearCrashLogMode::CrashFileOnly,
                            ));
                        }
                        if ui
                            .add_enabled(
                                !game_running,
                                danger_button(ui.ctx(), "Clear All Logs"),
                            )
                            .on_hover_text(
                                "Removes game.crash.txt and game.log.txt (detected game version is preserved)",
                            )
                            .clicked()
                        {
                            state.confirm_clear_logs = false;
                            action = Some(ViewAction::ClearCrashLogs(ClearCrashLogMode::AllLogs));
                        }
                    } else if report.crash_file_exists {
                        if ui
                            .add_enabled(
                                !game_running,
                                danger_button(ui.ctx(), "Confirm Clear Crash"),
                            )
                            .clicked()
                        {
                            state.confirm_clear_logs = false;
                            action = Some(ViewAction::ClearCrashLogs(
                                ClearCrashLogMode::CrashFileOnly,
                            ));
                        }
                    } else if ui
                        .add_enabled(!game_running, danger_button(ui.ctx(), "Confirm Clear Log"))
                        .clicked()
                    {
                        state.confirm_clear_logs = false;
                        action = Some(ViewAction::ClearCrashLogs(ClearCrashLogMode::AllLogs));
                    }
                } else {
                    let tip = if game_running {
                        "Close the game before clearing log files."
                    } else {
                        "Clear game.crash.txt and/or game.log.txt"
                    };
                    if icon_action_button(
                        ui,
                        Icon::Trash,
                        "Clear Logs",
                        ActionVariant::Secondary,
                        !game_running,
                    )
                    .on_hover_text(tip)
                    .clicked()
                    {
                        state.confirm_clear_logs = true;
                    }
                }
            }
            if report.log_exists
                && icon_action_button(
                    ui,
                    Icon::Copy,
                    "Copy Summary",
                    ActionVariant::Secondary,
                    true,
                )
                .clicked()
            {
                let mut lines = vec![format!(
                    "ALL TS Mod Manager Crash Summary: {} errors, {} warnings",
                    report.error_count, report.warning_count
                )];
                for s in &report.suspects {
                    lines.push(format!(
                        "- {} ({} errors, {} warnings)",
                        s.display_name, s.error_count, s.warning_count
                    ));
                }
                match arboard::Clipboard::new() {
                    Ok(mut cb) => match cb.set_text(lines.join("\n")) {
                        Ok(()) => {
                            action = Some(ViewAction::Notify(
                                "Copied crash summary to clipboard".into(),
                                false,
                            ));
                        }
                        Err(e) => {
                            action = Some(ViewAction::Notify(
                                format!("Clipboard copy failed: {e}"),
                                true,
                            ));
                        }
                    },
                    Err(e) => {
                        action = Some(ViewAction::Notify(
                            format!("Clipboard unavailable: {e}"),
                            true,
                        ));
                    }
                }
            }
        });
    });
    let summary = if !report.log_exists && !report.crash_file_exists {
        "No game.log.txt or game.crash.txt found. Launch the game to generate fresh logs."
            .to_string()
    } else if !report.log_exists {
        "No game.log.txt found yet, but an older game.crash.txt is present.".to_string()
    } else {
        format!(
            "Parsed latest game.log.txt · {} errors, {} warnings, {} suspect mod(s)",
            report.error_count,
            report.warning_count,
            report.suspects.len()
        )
    };
    ui.label(RichText::new(summary).size(12.0).color(p.text_muted));

    ui.add_space(6.0);

    // 3-Column Diagnostic Telemetry Strip
    ui.columns(3, |cols| {
        kpi_tile(
            &mut cols[0],
            &report.error_count.to_string(),
            "Log Errors",
            if report.error_count > 0 {
                p.crimson
            } else {
                p.emerald
            },
        );
        kpi_tile(
            &mut cols[1],
            &report.warning_count.to_string(),
            "Log Warnings",
            if report.warning_count > 0 {
                p.accent
            } else {
                p.text_primary
            },
        );
        kpi_tile(
            &mut cols[2],
            &report.suspects.len().to_string(),
            "Suspect Mods Ranked",
            if report.suspects.is_empty() {
                p.emerald
            } else {
                p.accent
            },
        );
    });

    if let Some(ref summary) = report.crash_summary {
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(p.crimson_dim)
            .stroke(Stroke::new(1.0_f32, p.crimson_border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(p.semibold("Latest game.crash.txt Summary", 13.0, p.crimson));
                let mut meta_parts = Vec::new();
                if let Some(ref ts) = summary.timestamp {
                    meta_parts.push(format!("Time: {ts}"));
                }
                if let Some(ref code) = summary.exception_code {
                    meta_parts.push(format!("Exception: {code}"));
                }
                if let Some(ref addr) = summary.exception_address {
                    meta_parts.push(format!("Address: {addr}"));
                }
                if let Some(ref fm) = summary.fault_module {
                    meta_parts.push(format!("Module: {fm}"));
                }
                if !meta_parts.is_empty() {
                    ui.label(
                        RichText::new(meta_parts.join(" · "))
                            .monospace()
                            .size(11.5)
                            .color(p.text_primary),
                    );
                }
                if !summary.mod_references.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "Referenced mods: {}",
                            summary.mod_references.join(", ")
                        ))
                        .size(11.5)
                        .color(p.accent),
                    );
                }
            });
    }

    if !report.suspects.is_empty() {
        ui.add_space(6.0);
        ui.label(p.semibold("Suspect Mods", 13.0, p.text_secondary));
        for s in &report.suspects {
            let resp = card_frame(ui.ctx()).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(p.semibold(&s.display_name, 13.5, p.text_primary));
                        ui.horizontal(|ui| {
                            if s.error_count > 0 {
                                let lbl = if s.error_count == 1 {
                                    "1 error".to_string()
                                } else {
                                    format!("{} errors", s.error_count)
                                };
                                pill_badge(ui, &lbl, p.crimson, p.crimson_dim, p.crimson_border);
                            }
                            if s.warning_count > 0 {
                                let lbl = if s.warning_count == 1 {
                                    "1 warning".to_string()
                                } else {
                                    format!("{} warnings", s.warning_count)
                                };
                                pill_badge(ui, &lbl, p.accent, p.accent_dim, p.accent_border);
                            }
                        });
                    });
                    if has_active_pack {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(secondary_button(ui.ctx(), "Disable in Active Pack"))
                                .clicked()
                            {
                                action = Some(ViewAction::DisableSuspectMod(s.package_id.clone()));
                            }
                        });
                    }
                });
            });
            let r = resp.response.rect;
            let rail = if s.error_count > 0 {
                p.crimson
            } else {
                p.accent
            };
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(r.left() + 1.5, r.top() + 8.0),
                    Vec2::new(3.0, (r.height() - 16.0).max(4.0)),
                ),
                1.5,
                rail,
            );
        }
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.query)
                .hint_text("Filter log lines...")
                .desired_width(300.0),
        );
        segmented_control(
            ui,
            &mut state.level_filter,
            &[
                (CrashLevelTab::All, "All"),
                (CrashLevelTab::Errors, "Errors"),
                (CrashLevelTab::Warnings, "Warnings"),
            ],
            false,
        );
    });

    ui.add_space(4.0);
    let q = state.query.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for ent in report.entries.iter().rev() {
                match state.level_filter {
                    CrashLevelTab::All => {}
                    CrashLevelTab::Errors => {
                        if ent.level != "ERROR" {
                            continue;
                        }
                    }
                    CrashLevelTab::Warnings => {
                        if ent.level != "WARNING" {
                            continue;
                        }
                    }
                }
                if !q.is_empty() && !ent.text.to_lowercase().contains(&q) {
                    continue;
                }
                let is_err = ent.level == "ERROR";
                let row_resp = egui::Frame::NONE
                    .fill(p.inset)
                    .stroke(Stroke::new(
                        1.0_f32,
                        if is_err {
                            p.crimson_border
                        } else {
                            p.border_subtle
                        },
                    ))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin {
                        left: 12,
                        right: 10,
                        top: 6,
                        bottom: 6,
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_top(|ui| {
                            ui.add_sized(
                                Vec2::new(48.0, 18.0),
                                egui::Label::new(p.mono_bold(
                                    format!("L{}", ent.line_number),
                                    11.0,
                                    p.text_muted,
                                )),
                            );
                            if is_err {
                                pill_badge(ui, "ERR", p.crimson, p.crimson_dim, p.crimson_border);
                            } else {
                                pill_badge(ui, "WRN", p.accent, p.accent_dim, p.accent_border);
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&ent.text)
                                        .monospace()
                                        .size(11.5)
                                        .color(p.text_primary),
                                )
                                .wrap(),
                            );
                        });
                    });
                let rr = row_resp.response.rect;
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(rr.left() + 1.5, rr.top() + 5.0),
                        Vec2::new(2.5, (rr.height() - 10.0).max(4.0)),
                    ),
                    1.0,
                    if is_err { p.crimson } else { p.accent },
                );
            }
        });

    action
}
