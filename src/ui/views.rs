use std::collections::{HashMap, HashSet};

use eframe::egui;

use crate::ets2::engine::open_external_url;
use crate::types::{
    AppSettings, BackupEntry, CrashLogReport, ModInfo, ModSource, ProfileInfo, SystemStatus,
};
use crate::ui::load_order::render_mod_thumb;
use crate::ui::theme::{
    card_frame, pill_badge, primary_button as amber_button, quiet_badge,
    secondary_button as subtle_button, secondary_button as teal_button, AMBER, AMBER_DIM,
    BG_CARD as TEAL_DIM, BG_INPUT, BORDER, CRIMSON, CRIMSON_DIM, EMERALD as TEAL, TEXT_MUTED,
    TEXT_PRIMARY,
};

#[derive(Default)]
pub struct LibraryState {
    pub query: String,
    pub source_filter: Option<ModSource>,
}

#[derive(Default)]
pub struct ProfilesState {
    pub confirm_restore_id: Option<String>,
}

#[derive(Default)]
pub struct SettingsDraft {
    pub loaded: bool,
    pub ets2_docs_dir: String,
    pub local_mod_dir: String,
    pub steam_workshop_dir: String,
    pub steam_userdata_dir: String,
}

#[derive(Default)]
pub struct CrashLogState {
    pub query: String,
    pub level_filter: Option<String>,
}

pub enum ViewAction {
    InstallLocalMods,
    RescanMods,
    OpenModsFolder,
    OpenBackupsFolder,
    OpenDownloads,
    AddModToActivePack(ModInfo),
    RemoveModFromActivePack(String),
    InspectMod(String),
    ImportProfile(String),
    RestoreBackup(String),
    SaveSettings(AppSettings),
    RefreshCrashLog,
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
    incompatible_ids: &HashSet<String>,
    downloads_count: usize,
    game_short_name: &str,
) -> Option<ViewAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.heading("Mod Library");
            ui.label(
                egui::RichText::new(format!(
                    "{} installed mods across Steam Workshop and local {} mod folder",
                    mods.len(),
                    game_short_name
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(amber_button("Rescan")).clicked() {
                action = Some(ViewAction::RescanMods);
            }
            if downloads_count > 0
                && ui
                    .add(teal_button(&format!("Downloads ({downloads_count})")))
                    .clicked()
            {
                action = Some(ViewAction::OpenDownloads);
            }
            if ui.add(subtle_button("Mod Folder")).clicked() {
                action = Some(ViewAction::OpenModsFolder);
            }
            if ui.add(subtle_button("Install .scs / .zip")).clicked() {
                action = Some(ViewAction::InstallLocalMods);
            }
        });
    });

    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.query)
                .hint_text("Search by mod name, author, or category...")
                .desired_width(340.0),
        );
        ui.selectable_value(&mut state.source_filter, None, "All");
        ui.selectable_value(
            &mut state.source_filter,
            Some(ModSource::Workshop),
            "Workshop",
        );
        ui.selectable_value(&mut state.source_filter, Some(ModSource::Local), "Local");
    });

    let q = state.query.trim().to_lowercase();
    let filtered: Vec<&ModInfo> = mods
        .iter()
        .filter(|m| {
            if let Some(ref sf) = state.source_filter {
                if &m.source != sf {
                    return false;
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

    let col_count = if ui.available_width() >= 960.0 { 3 } else { 2 };
    let _ = quiet_badge;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for chunk in filtered.chunks(col_count) {
                ui.columns(col_count, |cols| {
                    for (col_idx, m) in chunk.iter().enumerate() {
                        cols[col_idx].add_space(2.0);
                        card_frame().show(&mut cols[col_idx], |ui| {
                            ui.horizontal(|ui| {
                                render_mod_thumb(ui, textures.get(&m.package_id), 44.0);
                                ui.vertical(|ui| {
                                    let title_resp = ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&m.display_name)
                                                .size(13.5)
                                                .color(TEXT_PRIMARY)
                                                .strong(),
                                        )
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    );
                                    if title_resp.clicked() {
                                        action = Some(ViewAction::InspectMod(m.package_id.clone()));
                                    }
                                    ui.label(
                                        egui::RichText::new(format!("by {}", m.author))
                                            .size(11.5)
                                            .color(TEXT_MUTED),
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
                                        if incompatible_ids.contains(&m.package_id) {
                                            pill_badge(ui, "Outdated", AMBER, AMBER_DIM, AMBER);
                                        }
                                        if m.has_pending_workshop_update() {
                                            pill_badge(ui, "Update", AMBER, AMBER_DIM, AMBER);
                                        }
                                        for c in m.categories.iter().take(2) {
                                            quiet_badge(ui, c);
                                        }
                                    });
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let short_id = m
                                    .workshop_id
                                    .as_deref()
                                    .map(|id| format!("Workshop #{id}"))
                                    .unwrap_or_else(|| m.package_id.clone());
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(short_id)
                                            .monospace()
                                            .size(10.5)
                                            .color(TEXT_MUTED),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if has_active_pack {
                                            let in_pack = active_pack_ids.contains(&m.package_id);
                                            if in_pack {
                                                if ui.add(teal_button("In Pack")).clicked() {
                                                    action =
                                                        Some(ViewAction::RemoveModFromActivePack(
                                                            m.package_id.clone(),
                                                        ));
                                                }
                                            } else if ui.add(amber_button("+ Add")).clicked() {
                                                action = Some(ViewAction::AddModToActivePack(
                                                    (*m).clone(),
                                                ));
                                            }
                                        }
                                        if let Some(ref url) = m.workshop_url {
                                            if ui.add(subtle_button("Workshop")).clicked() {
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
    let mut action = None;

    ui.heading(format!("{game_short_name} Profiles & Backups"));
    ui.label(
        egui::RichText::new(
            "Import your current in-game load order as a HaulPack, or restore a previous profile.sii backup.",
        )
        .size(12.0)
        .color(TEXT_MUTED),
    );

    ui.add_space(6.0);
    ui.label(egui::RichText::new(format!("Detected {game_short_name} Profiles")).strong());

    if profiles.is_empty() {
        card_frame().show(ui, |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "No {game_short_name} profiles detected. Check your paths in Settings."
                ))
                .color(TEXT_MUTED),
            );
        });
    } else {
        for chunk in profiles.chunks(2) {
            ui.columns(2, |cols| {
                for (i, p) in chunk.iter().enumerate() {
                    card_frame().show(&mut cols[i], |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(&p.profile_name)
                                    .size(15.0)
                                    .color(TEXT_PRIMARY)
                                    .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let lbl = if p.storage_type == "steam_cloud" {
                                        "Steam Cloud"
                                    } else {
                                        "Local"
                                    };
                                    pill_badge(ui, lbl, TEAL, TEAL_DIM, TEAL);
                                },
                            );
                        });
                        let comp = if p.company_name.is_empty() {
                            String::new()
                        } else {
                            format!("Company: {} · ", p.company_name)
                        };
                        ui.label(
                            egui::RichText::new(format!("{comp}{} active mods", p.mod_count))
                                .size(12.0)
                                .color(AMBER),
                        );
                        ui.add_space(6.0);
                        if p.is_corrupted {
                            let badge_text = if p
                                .unreadable_reason
                                .as_deref()
                                .map(|r| r.contains("BSII"))
                                .unwrap_or(false)
                            {
                                "Binary BSII profile.sii"
                            } else if p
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
                            pill_badge(ui, badge_text, CRIMSON, CRIMSON_DIM, CRIMSON);
                            let hint = p
                                .unreadable_reason
                                .as_deref()
                                .unwrap_or("Restore a backup below to recover this profile.");
                            ui.label(egui::RichText::new(hint).size(11.5).color(TEXT_MUTED));
                        } else if ui
                            .add(amber_button("Import Load Order as Modpack"))
                            .clicked()
                        {
                            action = Some(ViewAction::ImportProfile(p.id.clone()));
                        }
                    });
                }
            });
        }
    }

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Automatic Profile Backups").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(subtle_button("Open Backups Folder")).clicked() {
                action = Some(ViewAction::OpenBackupsFolder);
            }
        });
    });

    if backups.is_empty() {
        card_frame().show(ui, |ui| {
            ui.label(
                egui::RichText::new(
                    "No backups yet for this game. HaulPack automatically creates a backup every time you apply a modpack.",
                )
                .size(12.0)
                .color(TEXT_MUTED),
            );
        });
    } else {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for b in backups {
                    card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(&b.profile_name).strong());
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
                                    egui::RichText::new(format!(
                                        "{} · {:.1} KB",
                                        nice_time,
                                        b.size_bytes as f64 / 1024.0
                                    ))
                                    .monospace()
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if state.confirm_restore_id.as_deref() == Some(&b.id) {
                                        if ui.add(subtle_button("Cancel")).clicked() {
                                            state.confirm_restore_id = None;
                                        }
                                        if ui.add(amber_button("Confirm Restore?")).clicked() {
                                            state.confirm_restore_id = None;
                                            action = Some(ViewAction::RestoreBackup(b.id.clone()));
                                        }
                                    } else if ui.add(subtle_button("Restore")).clicked() {
                                        state.confirm_restore_id = Some(b.id.clone());
                                    }
                                },
                            );
                        });
                    });
                }
            });
    }

    let _ = teal_button;
    action
}

pub fn render_settings_view(
    ui: &mut egui::Ui,
    draft: &mut SettingsDraft,
    current_settings: &AppSettings,
    status: &SystemStatus,
) -> Option<ViewAction> {
    if !draft.loaded {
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
        draft.loaded = true;
    }

    let game_short = current_settings.active_game.short_name();
    let app_id = current_settings.active_game.steam_app_id();
    let mut action = None;
    ui.heading("Settings");
    ui.label(
        egui::RichText::new(format!(
            "Leave fields blank to use auto-detected {game_short} and Steam directories."
        ))
        .size(12.0)
        .color(TEXT_MUTED),
    );

    card_frame().show(ui, |ui| {
        let mut path_row = |label: &str, val: &mut String, hint: Option<&str>| {
            ui.label(egui::RichText::new(label).size(12.5).strong());
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(val)
                        .hint_text(hint.unwrap_or("Auto-detect"))
                        .font(egui::TextStyle::Monospace)
                        .desired_width(480.0),
                );
                if ui.add(subtle_button("Browse...")).clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        *val = dir.to_string_lossy().into_owned();
                    }
                }
            });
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
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(amber_button("Save & Rescan")).clicked() {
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
                action = Some(ViewAction::SaveSettings(next_settings));
            }
        });
    });

    action
}

pub fn render_crash_log_view(
    ui: &mut egui::Ui,
    state: &mut CrashLogState,
    report: &CrashLogReport,
    has_active_pack: bool,
) -> Option<ViewAction> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.heading("Crash & Error Analyzer");
            let summary = if !report.log_exists {
                "No game.log.txt found yet. Launch the game at least once.".to_string()
            } else {
                format!(
                    "{} errors · {} warnings in latest game.log.txt",
                    report.error_count, report.warning_count
                )
            };
            ui.label(egui::RichText::new(summary).size(12.0).color(TEXT_MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(amber_button("Refresh")).clicked() {
                action = Some(ViewAction::RefreshCrashLog);
            }
            if report.log_exists && ui.add(subtle_button("Copy Summary")).clicked() {
                let mut lines = vec![format!(
                    "HaulPack Crash Summary: {} errors, {} warnings",
                    report.error_count, report.warning_count
                )];
                for s in &report.suspects {
                    lines.push(format!(
                        "- {} ({} errors, {} warnings)",
                        s.display_name, s.error_count, s.warning_count
                    ));
                }
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    if cb.set_text(lines.join("\n")).is_ok() {
                        action = Some(ViewAction::Notify(
                            "Copied crash summary to clipboard".into(),
                            false,
                        ));
                    }
                }
            }
            if report.crash_file_exists {
                pill_badge(ui, "game.crash.txt present", CRIMSON, CRIMSON_DIM, CRIMSON);
            }
        });
    });

    if let Some(ref summary) = report.crash_summary {
        ui.add_space(6.0);
        egui::Frame::NONE
            .fill(CRIMSON_DIM)
            .stroke(eframe::egui::Stroke::new(1.0_f32, CRIMSON))
            .corner_radius(eframe::egui::CornerRadius::same(8))
            .inner_margin(eframe::egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Latest game.crash.txt Summary")
                        .color(CRIMSON)
                        .strong(),
                );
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
                        egui::RichText::new(meta_parts.join(" · "))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    );
                }
                if !summary.mod_references.is_empty() {
                    ui.label(
                        egui::RichText::new(format!(
                            "Referenced mods: {}",
                            summary.mod_references.join(", ")
                        ))
                        .size(11.5)
                        .color(AMBER),
                    );
                }
            });
    }

    if !report.suspects.is_empty() {
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Suspect Mods").strong());
        for s in &report.suspects {
            card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&s.display_name).strong());
                        ui.label(
                            egui::RichText::new(format!(
                                "{} errors · {} warnings",
                                s.error_count, s.warning_count
                            ))
                            .size(11.5)
                            .color(if s.error_count > 0 {
                                CRIMSON
                            } else {
                                AMBER
                            }),
                        );
                    });
                    if has_active_pack {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(subtle_button("Disable in Active Pack")).clicked() {
                                action = Some(ViewAction::DisableSuspectMod(s.package_id.clone()));
                            }
                        });
                    }
                });
            });
        }
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.query)
                .hint_text("Filter log lines...")
                .desired_width(300.0),
        );
        ui.selectable_value(&mut state.level_filter, None, "All");
        ui.selectable_value(
            &mut state.level_filter,
            Some("ERROR".to_string()),
            "Errors only",
        );
        ui.selectable_value(
            &mut state.level_filter,
            Some("WARNING".to_string()),
            "Warnings only",
        );
    });

    let q = state.query.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for ent in report.entries.iter().rev() {
                if let Some(ref lf) = state.level_filter {
                    if &ent.level != lf {
                        continue;
                    }
                }
                if !q.is_empty() && !ent.text.to_lowercase().contains(&q) {
                    continue;
                }
                let is_err = ent.level == "ERROR";
                egui::Frame::NONE
                    .fill(BG_INPUT)
                    .stroke(eframe::egui::Stroke::new(
                        1.0_f32,
                        if is_err { CRIMSON_DIM } else { BORDER },
                    ))
                    .corner_radius(eframe::egui::CornerRadius::same(6))
                    .inner_margin(eframe::egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.label(
                                egui::RichText::new(format!("L{}", ent.line_number))
                                    .monospace()
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                            if is_err {
                                pill_badge(ui, "ERROR", CRIMSON, CRIMSON_DIM, CRIMSON);
                            } else {
                                pill_badge(ui, "WARN", AMBER, AMBER_DIM, AMBER);
                            }
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&ent.text)
                                        .monospace()
                                        .size(11.5)
                                        .color(TEXT_PRIMARY),
                                )
                                .wrap(),
                            );
                        });
                    });
            }
        });

    action
}
