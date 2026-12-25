use std::collections::HashMap;

use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};

use crate::ets2::engine::Engine;
use crate::types::{ConflictReport, ModInfo, Modpack};
use crate::ui::modals::{
    ConflictDiffState, LineDiffResult, ModalAction, DIFF_PAGE_SIZE, MAX_EXACT_LCS_CELLS,
    MAX_INLINE_DIFF_LINES_PER_SIDE,
};
use crate::ui::theme::{
    modal_backdrop, palette, pill_badge, primary_button, quiet_badge, secondary_button,
};

fn diff_window_sync(mid_a: &[&str], mid_b: &[&str], out: &mut Vec<(char, String)>) {
    const LOOKAHEAD: usize = 64;
    let (mut i, mut j) = (0usize, 0usize);
    while i < mid_a.len() && j < mid_b.len() {
        if mid_a[i] == mid_b[j] {
            out.push((' ', mid_a[i].to_string()));
            i += 1;
            j += 1;
            continue;
        }
        let max_a = (mid_a.len() - i).min(LOOKAHEAD);
        let max_b = (mid_b.len() - j).min(LOOKAHEAD);
        let mut best: Option<(usize, usize, usize)> = None;
        for da in 0..max_a {
            for db in 0..max_b {
                if da == 0 && db == 0 {
                    continue;
                }
                let cost = da + db;
                if best.map(|(bc, _, _)| cost >= bc).unwrap_or(false) {
                    continue;
                }
                if mid_a[i + da] == mid_b[j + db] {
                    best = Some((cost, da, db));
                }
            }
        }
        if let Some((_, da, db)) = best {
            for line in &mid_a[i..i + da] {
                out.push(('-', (*line).to_string()));
            }
            for line in &mid_b[j..j + db] {
                out.push(('+', (*line).to_string()));
            }
            i += da;
            j += db;
        } else {
            out.push(('-', mid_a[i].to_string()));
            out.push(('+', mid_b[j].to_string()));
            i += 1;
            j += 1;
        }
    }
    while i < mid_a.len() {
        out.push(('-', mid_a[i].to_string()));
        i += 1;
    }
    while j < mid_b.len() {
        out.push(('+', mid_b[j].to_string()));
        j += 1;
    }
}

pub fn compute_line_diff_detailed(
    winner: &str,
    overridden: &str,
    max_lines_per_side: usize,
) -> LineDiffResult {
    let all_a: Vec<&str> = overridden.lines().collect();
    let all_b: Vec<&str> = winner.lines().collect();
    let total_a = all_a.len();
    let total_b = all_b.len();
    let cmp_a = total_a.min(max_lines_per_side);
    let cmp_b = total_b.min(max_lines_per_side);
    let a = &all_a[..cmp_a];
    let b = &all_b[..cmp_b];
    let omitted_a = total_a.saturating_sub(cmp_a);
    let omitted_b = total_b.saturating_sub(cmp_b);
    let truncated = omitted_a > 0 || omitted_b > 0;
    let omitted_tail_differs = truncated && (all_a[cmp_a..] != all_b[cmp_b..]);

    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix + prefix < a.len()
        && suffix + prefix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out = Vec::with_capacity(a.len().max(b.len()));
    for line in &a[..prefix] {
        out.push((' ', (*line).to_string()));
    }

    let mid_a = &a[prefix..a.len() - suffix];
    let mid_b = &b[prefix..b.len() - suffix];
    let (n, m) = (mid_a.len(), mid_b.len());
    if n == 0 {
        for line in mid_b {
            out.push(('+', (*line).to_string()));
        }
    } else if m == 0 {
        for line in mid_a {
            out.push(('-', (*line).to_string()));
        }
    } else if n.saturating_mul(m) <= MAX_EXACT_LCS_CELLS {
        let mut dp = vec![vec![0usize; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if mid_a[i] == mid_b[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if mid_a[i] == mid_b[j] {
                out.push((' ', mid_a[i].to_string()));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                out.push(('-', mid_a[i].to_string()));
                i += 1;
            } else {
                out.push(('+', mid_b[j].to_string()));
                j += 1;
            }
        }
        while i < n {
            out.push(('-', mid_a[i].to_string()));
            i += 1;
        }
        while j < m {
            out.push(('+', mid_b[j].to_string()));
            j += 1;
        }
    } else {
        diff_window_sync(mid_a, mid_b, &mut out);
    }

    for line in &a[a.len() - suffix..] {
        out.push((' ', (*line).to_string()));
    }

    let changed_rows = out.iter().filter(|(s, _)| *s != ' ').count();
    let line_ending_only_diff =
        changed_rows == 0 && !omitted_tail_differs && all_a == all_b && winner != overridden;
    LineDiffResult {
        rows: out,
        changed_rows,
        compared_overridden_lines: cmp_a,
        total_overridden_lines: total_a,
        omitted_overridden_lines: omitted_a,
        compared_winner_lines: cmp_b,
        total_winner_lines: total_b,
        omitted_winner_lines: omitted_b,
        truncated,
        omitted_tail_differs,
        line_ending_only_diff,
    }
}

fn apply_binary_encoding_diff_classification(
    diff: &mut LineDiffResult,
    winner_raw_sha256: &str,
    overridden_raw_sha256: &str,
    winner_has_invalid_utf8: bool,
    overridden_has_invalid_utf8: bool,
) -> bool {
    let binary_diff = winner_raw_sha256 != overridden_raw_sha256
        && diff.changed_rows == 0
        && !diff.omitted_tail_differs
        && (winner_has_invalid_utf8 || overridden_has_invalid_utf8);
    if binary_diff {
        diff.line_ending_only_diff = false;
    }
    binary_diff
}

#[allow(dead_code)]
fn compute_simple_line_diff(winner: &str, overridden: &str) -> Vec<(char, String)> {
    compute_line_diff_detailed(winner, overridden, MAX_INLINE_DIFF_LINES_PER_SIDE).rows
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

            if let Some(ds) = diff_state.as_mut() {
                let mut close_diff = false;
                egui::Frame::NONE
                    .fill(p.surface_alt)
                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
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
                                        close_diff = true;
                                    }
                                    if !ds.winner_package_id.is_empty()
                                        && !ds.overridden_package_id.is_empty()
                                        && ui
                                            .add(secondary_button(
                                                ctx,
                                                "Open Full Comparison Externally",
                                            ))
                                            .clicked()
                                    {
                                        action = Some(ModalAction::OpenExternalConflictDiff {
                                            file_path: ds.file_path.clone(),
                                            winner_package_id: ds.winner_package_id.clone(),
                                            overridden_package_id: ds.overridden_package_id.clone(),
                                        });
                                    }
                                },
                            );
                        });
                        if let Some(ref err) = ds.error {
                            ui.label(RichText::new(err).size(11.5).color(p.crimson));
                        } else {
                            let any_byte_trunc =
                                ds.winner_read_truncated || ds.overridden_read_truncated;
                            if ds.binary_encoding_diff {
                                egui::Frame::NONE
                                    .fill(p.accent_dim)
                                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.label(p.semibold(
                                            "BINARY / NON-UTF-8 BYTE DIFFERENCE — Lossy UTF-8 preview looks identical, but raw bytes differ (SHA-256 mismatch). Use Open Full Comparison Externally.",
                                            11.5,
                                            p.accent,
                                        ));
                                    });
                            }
                            if ds.diff.truncated || any_byte_trunc {
                                egui::Frame::NONE
                                    .fill(p.accent_dim)
                                    .stroke(Stroke::new(1.0_f32, p.accent_border))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.label(p.semibold(
                                            "TRUNCATED INLINE COMPARISON — Open Full Comparison Externally for complete file diff",
                                            11.5,
                                            p.accent,
                                        ));
                                        if any_byte_trunc {
                                            let limit_kib = ds.byte_limit / 1024;
                                            let w_note = if ds.winner_read_truncated {
                                                format!(
                                                    "winner {} KiB read of {} total bytes",
                                                    ds.winner_bytes_read / 1024,
                                                    ds.winner_total_bytes
                                                        .map(|b| b.to_string())
                                                        .unwrap_or_else(|| "?".into())
                                                )
                                            } else {
                                                "winner complete".into()
                                            };
                                            let o_note = if ds.overridden_read_truncated {
                                                format!(
                                                    "overridden {} KiB read of {} total bytes",
                                                    ds.overridden_bytes_read / 1024,
                                                    ds.overridden_total_bytes
                                                        .map(|b| b.to_string())
                                                        .unwrap_or_else(|| "?".into())
                                                )
                                            } else {
                                                "overridden complete".into()
                                            };
                                            ui.label(
                                                RichText::new(format!(
                                                    "Preview read limit ({limit_kib} KiB): {w_note}; {o_note}."
                                                ))
                                                .size(11.0)
                                                .color(p.text_primary),
                                            );
                                        }
                                        if ds.diff.truncated {
                                            let tail_note = if ds.diff.omitted_tail_differs {
                                                " Omitted lines contain additional differences."
                                            } else {
                                                " Omitted lines matched within the read preview."
                                            };
                                            ui.label(
                                                RichText::new(format!(
                                                    "Line comparison limit: compared {}/{} winner lines ({} omitted) and {}/{} overridden lines ({} omitted).{tail_note}",
                                                    ds.diff.compared_winner_lines,
                                                    ds.diff.total_winner_lines,
                                                    ds.diff.omitted_winner_lines,
                                                    ds.diff.compared_overridden_lines,
                                                    ds.diff.total_overridden_lines,
                                                    ds.diff.omitted_overridden_lines,
                                                ))
                                                .size(11.0)
                                                .color(p.text_primary),
                                            );
                                        }
                                    });
                            }

                            let visible_indices: Vec<usize> = if ds.changes_only {
                                ds.diff
                                    .rows
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, (s, _))| *s != ' ')
                                    .map(|(i, _)| i)
                                    .collect()
                            } else {
                                (0..ds.diff.rows.len()).collect()
                            };
                            let total_visible = visible_indices.len();
                            let total_pages = total_visible.div_ceil(DIFF_PAGE_SIZE).max(1);
                            if ds.page >= total_pages {
                                ds.page = total_pages - 1;
                            }
                            let start_idx = ds.page * DIFF_PAGE_SIZE;
                            let end_idx = (start_idx + DIFF_PAGE_SIZE).min(total_visible);

                            ui.horizontal_wrapped(|ui| {
                                let eol_note = if ds.diff.line_ending_only_diff {
                                    " · line-ending / trailing-newline difference only"
                                } else {
                                    ""
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "Compared {}/{} winner lines, {}/{} overridden lines · {} changed row(s){eol_note}",
                                        ds.diff.compared_winner_lines,
                                        ds.diff.total_winner_lines,
                                        ds.diff.compared_overridden_lines,
                                        ds.diff.total_overridden_lines,
                                        ds.diff.changed_rows,
                                    ))
                                    .size(11.0)
                                    .color(p.text_muted),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled(
                                                ds.page + 1 < total_pages,
                                                secondary_button(ctx, "Next >"),
                                            )
                                            .clicked()
                                        {
                                            ds.page += 1;
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "Page {}/{}",
                                                ds.page + 1,
                                                total_pages
                                            ))
                                            .monospace()
                                            .size(11.0)
                                            .color(p.text_secondary),
                                        );
                                        if ui
                                            .add_enabled(
                                                ds.page > 0,
                                                secondary_button(ctx, "< Prev"),
                                            )
                                            .clicked()
                                        {
                                            ds.page -= 1;
                                        }
                                        if !ds.changes_only {
                                            if let Some(first_chg) =
                                                ds.diff.rows.iter().position(|(s, _)| *s != ' ')
                                            {
                                                if ui
                                                    .add(secondary_button(ctx, "First Change"))
                                                    .clicked()
                                                {
                                                    ds.page = first_chg / DIFF_PAGE_SIZE;
                                                }
                                            }
                                        }
                                        if ui
                                            .checkbox(&mut ds.changes_only, "Changes only")
                                            .changed()
                                        {
                                            ds.page = 0;
                                        }
                                    },
                                );
                            });

                            egui::ScrollArea::vertical()
                                .id_salt("conflict_diff_scroll")
                                .max_height(190.0)
                                .show(ui, |ui| {
                                    if total_visible == 0 {
                                        ui.label(
                                            RichText::new(if ds.changes_only {
                                                "No changed lines in the compared range."
                                            } else {
                                                "Files are empty."
                                            })
                                            .size(11.5)
                                            .color(p.text_muted),
                                        );
                                    } else {
                                        for &row_idx in &visible_indices[start_idx..end_idx] {
                                            let (sign, ref line) = ds.diff.rows[row_idx];
                                            let col = match sign {
                                                '+' => p.emerald,
                                                '-' => p.crimson,
                                                _ => p.text_secondary,
                                            };
                                            ui.label(
                                                RichText::new(format!(
                                                    "{:>5} {sign} {line}",
                                                    row_idx + 1
                                                ))
                                                .monospace()
                                                .size(11.0)
                                                .color(col),
                                            );
                                        }
                                    }
                                });
                        }
                    });
                if close_diff {
                    *diff_state = None;
                }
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
                                                        let w_res = engine.read_mod_file_text_info(
                                                            &fc.winner_package_id,
                                                            &fc.path,
                                                        );
                                                        let o_res = engine.read_mod_file_text_info(
                                                            ov_id,
                                                            &fc.path,
                                                        );
                                                        match (w_res, o_res) {
                                                            (Ok(wr), Ok(or)) => {
                                                                let mut diff = compute_line_diff_detailed(
                                                                    &wr.text,
                                                                    &or.text,
                                                                    MAX_INLINE_DIFF_LINES_PER_SIDE,
                                                                );
                                                                let first_page = diff
                                                                    .rows
                                                                    .iter()
                                                                    .position(|(s, _)| *s != ' ')
                                                                    .map(|i| i / DIFF_PAGE_SIZE)
                                                                    .unwrap_or(0);
                                                                let binary_encoding_diff =
                                                                    apply_binary_encoding_diff_classification(
                                                                        &mut diff,
                                                                        &wr.raw_sha256,
                                                                        &or.raw_sha256,
                                                                        wr.has_invalid_utf8,
                                                                        or.has_invalid_utf8,
                                                                    );
                                                                *diff_state =
                                                                    Some(ConflictDiffState {
                                                                        file_path: fc.path.clone(),
                                                                        winner_package_id: fc
                                                                            .winner_package_id
                                                                            .clone(),
                                                                        overridden_package_id: ov_id
                                                                            .clone(),
                                                                        winner_name: name_of(
                                                                            &fc.winner_package_id,
                                                                        ),
                                                                        overridden_name: name_of(
                                                                            ov_id,
                                                                        ),
                                                                        diff,
                                                                        winner_read_truncated: wr
                                                                            .truncated,
                                                                        winner_bytes_read: wr
                                                                            .bytes_read,
                                                                        winner_total_bytes: wr
                                                                            .total_bytes,
                                                                        overridden_read_truncated:
                                                                            or.truncated,
                                                                        overridden_bytes_read: or
                                                                            .bytes_read,
                                                                        overridden_total_bytes: or
                                                                            .total_bytes,
                                                                        byte_limit: wr.byte_limit,
                                                                        binary_encoding_diff,
                                                                        page: first_page,
                                                                        changes_only: false,
                                                                        error: None,
                                                                    });
                                                            }
                                                            (Err(e), _) | (_, Err(e)) => {
                                                                *diff_state =
                                                                    Some(ConflictDiffState {
                                                                        file_path: fc.path.clone(),
                                                                        winner_package_id: fc
                                                                            .winner_package_id
                                                                            .clone(),
                                                                        overridden_package_id: ov_id
                                                                            .clone(),
                                                                        winner_name: name_of(
                                                                            &fc.winner_package_id,
                                                                        ),
                                                                        overridden_name: name_of(
                                                                            ov_id,
                                                                        ),
                                                                        error: Some(e),
                                                                        ..Default::default()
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

#[test]
fn qa130_diff_after_400() {
    let prefix = "same\n".repeat(400);
    let rows = compute_simple_line_diff(&(prefix.clone() + "winner"), &(prefix + "other"));
    println!(
        "diff rows {} changed {}",
        rows.len(),
        rows.iter().filter(|r| r.0 != ' ').count()
    );
    assert!(rows.iter().any(|r| r.0 == '+'));
}

#[test]
fn line_diff_detailed_reports_compared_omitted_and_omitted_tail_differences() {
    let base = "line\n".repeat(4_050);
    let detailed = compute_line_diff_detailed(
        &(base.clone() + "tail_winner"),
        &(base + "tail_overridden"),
        4_000,
    );
    assert!(detailed.truncated);
    assert_eq!(detailed.compared_winner_lines, 4_000);
    assert_eq!(detailed.total_winner_lines, 4_051);
    assert_eq!(detailed.omitted_winner_lines, 51);
    assert_eq!(detailed.compared_overridden_lines, 4_000);
    assert_eq!(detailed.total_overridden_lines, 4_051);
    assert_eq!(detailed.omitted_overridden_lines, 51);
    assert!(
        detailed.omitted_tail_differs,
        "Omitted tail differences must be detected instead of silently reporting 0 changes"
    );

    let eol = compute_line_diff_detailed("a\r\nb\r\n", "a\nb\n", 4_000);
    assert_eq!(eol.changed_rows, 0);
    assert!(eol.line_ending_only_diff);

    // Line-ending-only difference beyond 4,000 lines must STILL set line_ending_only_diff
    let eol_crlf = "line\r\n".repeat(4_050);
    let eol_lf = "line\n".repeat(4_050);
    let eol_big = compute_line_diff_detailed(&eol_crlf, &eol_lf, 4_000);
    assert!(eol_big.truncated);
    assert!(!eol_big.omitted_tail_differs);
    assert_eq!(eol_big.changed_rows, 0);
    assert!(
        eol_big.line_ending_only_diff,
        "Line-ending-only diff beyond 4,000 lines must be detected"
    );

    // Mixed invalid UTF-8 + CRLF/LF (FF 0D 0A vs FE 0A) must classify as binary diff, NOT EOL-only
    let w_bytes: Vec<u8> = vec![0xFF, b'\r', b'\n'];
    let o_bytes: Vec<u8> = vec![0xFE, b'\n'];
    let w_lossy = String::from_utf8_lossy(&w_bytes);
    let o_lossy = String::from_utf8_lossy(&o_bytes);
    let mut mixed = compute_line_diff_detailed(&w_lossy, &o_lossy, 4_000);
    let binary_diff = apply_binary_encoding_diff_classification(
        &mut mixed,
        "sha_w",
        "sha_o",
        std::str::from_utf8(&w_bytes).is_err(),
        std::str::from_utf8(&o_bytes).is_err(),
    );
    assert!(
        binary_diff,
        "Mixed invalid UTF-8 + EOL must trigger binary_encoding_diff"
    );
    assert!(!mixed.line_ending_only_diff);
}
