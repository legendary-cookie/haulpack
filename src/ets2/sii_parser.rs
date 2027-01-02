use crate::types::ProfileActiveMod;

#[derive(Debug, Default)]
pub struct ParsedProfileSii {
    pub profile_name: String,
    pub company_name: String,
    #[allow(dead_code)]
    pub cached_distance: u64,
    /// UI order: index 0 = highest priority (#1, mounted last in ETS2)
    pub active_mods: Vec<ProfileActiveMod>,
}

#[derive(Debug, Default)]
pub struct ParsedManifestSii {
    pub display_name: Option<String>,
    pub package_version: Option<String>,
    pub author: Option<String>,
    pub icon: Option<String>,
    pub description_file: Option<String>,
    pub categories: Vec<String>,
    pub compatible_versions: Vec<String>,
    pub dlc_dependencies: Vec<String>,
    pub mp_optional: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct VersionPackageEntry {
    pub package_name: String,
    pub compatible_versions: Vec<String>,
    pub informational: bool,
}

#[derive(Debug, Clone)]
pub struct WorkshopVersionSelection<'a> {
    pub entry: &'a VersionPackageEntry,
    /// Authoritative `compatible_versions` derived from `versions.sii`:
    /// - `Some(versions)` when a version-restricted playable entry matched, OR when no playable
    ///   entry matched (so the mod is Outdated/Unknown and displays all playable declared versions).
    /// - `None` when a non-informational universal entry (empty `compatible_versions`) was selected,
    ///   allowing `manifest.sii` to govern if it declares restrictions or remain Universal.
    pub versions_sii_compat: Option<Vec<String>>,
}

pub(crate) fn unquote(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

pub fn escape_sii_string(val: &str) -> String {
    let cleaned: String = val
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(crate) fn strip_line_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut backslashes = 0usize;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if in_quotes {
            if ch == b'\\' {
                backslashes += 1;
            } else {
                if ch == b'"' && backslashes.is_multiple_of(2) {
                    in_quotes = false;
                }
                backslashes = 0;
            }
        } else if ch == b'"' {
            in_quotes = true;
            backslashes = 0;
        } else if ch == b'#' || (ch == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/') {
            return &line[..i];
        }
        i += 1;
    }
    line
}

pub(crate) fn brace_delta_outside_quotes(line: &str) -> i32 {
    let mut in_quotes = false;
    let mut backslashes = 0usize;
    let mut delta = 0i32;
    for b in line.bytes() {
        if in_quotes {
            if b == b'\\' {
                backslashes += 1;
            } else {
                if b == b'"' && backslashes.is_multiple_of(2) {
                    in_quotes = false;
                }
                backslashes = 0;
            }
        } else {
            match b {
                b'"' => {
                    in_quotes = true;
                    backslashes = 0;
                }
                b'{' => delta += 1,
                b'}' => delta -= 1,
                _ => {}
            }
        }
    }
    delta
}

#[derive(Debug, Default)]
pub(crate) struct ActiveModsSectionAudit {
    pub is_canonical: bool,
    pub declared_count: Option<usize>,
    /// UI order: index 0 = highest priority (#1, mounted last in ETS2)
    pub parsed_mods: Vec<ProfileActiveMod>,
    pub all_entries_have_pipe: bool,
}

/// Parses an `active_mods: <count>` declaration line (with optional whitespace before `:`).
/// Returns `None` if the line is not an `active_mods:` count declaration.
fn parse_active_mods_count_line(code: &str) -> Option<Result<usize, ()>> {
    let rest = code.strip_prefix("active_mods")?.trim_start();
    let after_colon = rest.strip_prefix(':')?;
    let trimmed = after_colon.trim();
    if trimmed.is_empty() {
        return Some(Err(()));
    }
    Some(trimmed.parse::<usize>().map_err(|_| ()))
}

fn is_single_quoted_sii_string(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return false;
    }
    let mut backslashes = 0usize;
    for &b in &bytes[1..bytes.len() - 1] {
        if b == b'\\' {
            backslashes += 1;
        } else {
            if b == b'"' && backslashes.is_multiple_of(2) {
                return false;
            }
            backslashes = 0;
        }
    }
    // Closing `"` must not itself be escaped by an odd number of preceding backslashes.
    backslashes.is_multiple_of(2)
}

/// Parses an `active_mods[<idx>]: "<pkg>|<display>"` line (allowing optional whitespace before `[`
/// and `:`). Returns `Some(Ok((idx, entry, has_pipe)))`, `Some(Err(()))` on malformed syntax, or
/// `None` if the line is not an indexed `active_mods[...` entry.
fn parse_active_mods_indexed_line(
    code: &str,
) -> Option<Result<(usize, ProfileActiveMod, bool), ()>> {
    let rest = code.strip_prefix("active_mods")?.trim_start();
    let after_bracket = rest.strip_prefix('[')?;
    let Some((idx_str, after_close)) = after_bracket.split_once(']') else {
        return Some(Err(()));
    };
    let Ok(idx) = idx_str.trim().parse::<usize>() else {
        return Some(Err(()));
    };
    let Some(val_part) = after_close.trim_start().strip_prefix(':') else {
        return Some(Err(()));
    };
    let val_trim = val_part.trim();
    if !is_single_quoted_sii_string(val_trim) {
        return Some(Err(()));
    }
    let val = unquote(val_trim);
    let (entry, has_pipe) = match val.split_once('|') {
        Some((p, d)) => (
            ProfileActiveMod {
                package_id: p.to_string(),
                display_name: d.to_string(),
            },
            true,
        ),
        None => (
            ProfileActiveMod {
                package_id: val.clone(),
                display_name: val,
            },
            false,
        ),
    };
    Some(Ok((idx, entry, has_pipe)))
}

struct UserProfileSpan {
    /// First line index inside `user_profile { ... }` body (line after `{`).
    body_start: usize,
    /// Closing `}` line index of `user_profile` (exclusive end of body lines).
    body_end: usize,
    /// True when the `SiiNunit` root opened/closed cleanly with balanced braces and no
    /// non-comment code outside the closing root brace.
    root_well_formed: bool,
}

struct BraceLineScan<'a> {
    opens: usize,
    closes: usize,
    end_depth: i32,
    min_depth: i32,
    ever_positive: bool,
    closed_root_on_line: bool,
    dropped_below_zero: bool,
    trailing_code_after_root_close: bool,
    /// Non-empty trimmed slices of `code` occurring at depth 1 (top-level inside `SiiNunit`),
    /// outside quoted strings, so same-line sibling transitions into `user_profile` are always seen.
    depth_one_segments: Vec<&'a str>,
}

fn scan_braces_outside_quotes<'a>(
    code: &'a str,
    start_depth: i32,
    root_already_open: bool,
) -> BraceLineScan<'a> {
    let mut in_quotes = false;
    let mut backslashes = 0usize;
    let mut opens = 0usize;
    let mut closes = 0usize;
    let mut depth = start_depth;
    let mut min_depth = start_depth;
    let mut ever_positive = start_depth > 0;
    let mut root_open = root_already_open;
    let mut closed_root_on_line = false;
    let mut dropped_below_zero = false;
    let mut trailing_code_after_root_close = false;
    let mut depth_one_segments: Vec<&'a str> = Vec::new();
    let mut seg_start: Option<usize> = if start_depth == 1 { Some(0) } else { None };

    let bytes = code.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if in_quotes {
            if b == b'\\' {
                backslashes += 1;
            } else {
                if b == b'"' && backslashes.is_multiple_of(2) {
                    in_quotes = false;
                }
                backslashes = 0;
            }
            continue;
        }
        match b {
            b'"' => {
                in_quotes = true;
                backslashes = 0;
            }
            b'{' => {
                if depth == 1 {
                    if let Some(s) = seg_start.take() {
                        let slice = code[s..i].trim();
                        if !slice.is_empty() {
                            depth_one_segments.push(slice);
                        }
                    }
                }
                opens += 1;
                depth += 1;
                if depth == 1 {
                    seg_start = Some(i + 1);
                }
                if depth > 0 {
                    ever_positive = true;
                    root_open = true;
                }
            }
            b'}' => {
                if depth == 1 {
                    if let Some(s) = seg_start.take() {
                        let slice = code[s..i].trim();
                        if !slice.is_empty() {
                            depth_one_segments.push(slice);
                        }
                    }
                }
                closes += 1;
                depth -= 1;
                if depth == 1 {
                    seg_start = Some(i + 1);
                }
                if depth < min_depth {
                    min_depth = depth;
                }
                if depth < 0 {
                    dropped_below_zero = true;
                } else if root_open && depth == 0 {
                    closed_root_on_line = true;
                    if bytes[i + 1..].iter().any(|c| !c.is_ascii_whitespace()) {
                        trailing_code_after_root_close = true;
                    }
                }
            }
            _ => {}
        }
    }
    if depth == 1 {
        if let Some(s) = seg_start.take() {
            let slice = code[s..].trim();
            if !slice.is_empty() {
                depth_one_segments.push(slice);
            }
        }
    }

    BraceLineScan {
        opens,
        closes,
        end_depth: depth,
        min_depth,
        ever_positive,
        closed_root_on_line,
        dropped_below_zero,
        trailing_code_after_root_close,
        depth_one_segments,
    }
}

fn is_sii_nunit_header_line(code: &str) -> bool {
    let Some(rest) = code.strip_prefix("SiiNunit") else {
        return false;
    };
    let rest = rest.trim_start();
    rest.is_empty() || rest == "{"
}

fn first_non_comment_code_line<'a>(lines: &[&'a str]) -> Option<&'a str> {
    for (idx, raw_line) in lines.iter().enumerate() {
        let line = if idx == 0 {
            raw_line.trim_start_matches('\u{feff}')
        } else {
            *raw_line
        };
        let code = strip_line_comment(line).trim();
        if !code.is_empty() {
            return Some(code);
        }
    }
    None
}

fn has_sii_nunit_document_header(lines: &[&str]) -> bool {
    first_non_comment_code_line(lines).is_some_and(|line| line.starts_with("SiiNunit"))
}

fn is_user_profile_unit_segment(seg: &str) -> bool {
    let Some((unit_type, _)) = seg.trim().split_once(':') else {
        return false;
    };
    unit_type.trim() == "user_profile"
}

fn is_exact_user_profile_header(code: &str) -> bool {
    let Some((unit_type, rhs)) = code.split_once(':') else {
        return false;
    };
    if unit_type.trim() != "user_profile" {
        return false;
    }
    let id_part = rhs.split(['{', '}']).next().unwrap_or("").trim();
    !id_part.is_empty() && !id_part.chars().any(char::is_whitespace)
}

/// Shared single-source-of-truth locator for the `user_profile` block inside a `SiiNunit` file,
/// used uniformly by `parse_profile_sii`, `audit_profile_active_mods_section`, and
/// `rewrite_profile_active_mods`. Rejects missing, unclosed, inline, malformed, or duplicate
/// `user_profile` blocks so sibling units can never be misidentified as `user_profile`.
fn locate_user_profile_section(lines: &[&str]) -> Result<UserProfileSpan, String> {
    let mut saw_sii_header = false;
    let mut depth: i32 = 0;
    let mut opened_root = false;
    let mut closed_root = false;
    let mut pending_user_profile_open = false;
    let mut in_user_profile = false;
    let mut user_profile_count = 0usize;
    let mut body_start: Option<usize> = None;
    let mut body_end: Option<usize> = None;
    let mut root_malformed = false;

    for (idx, raw_line) in lines.iter().enumerate() {
        if raw_line.contains('\0') {
            return Err("profile.sii contains NUL bytes.".into());
        }
        let raw_no_bom = if idx == 0 {
            raw_line.trim_start_matches('\u{feff}')
        } else {
            *raw_line
        };
        let code = strip_line_comment(raw_no_bom).trim();
        if code.is_empty() {
            continue;
        }
        if !saw_sii_header {
            if is_sii_nunit_header_line(code) {
                saw_sii_header = true;
            } else {
                return Err("profile.sii does not begin with SiiNunit header.".into());
            }
        } else if !opened_root && code != "{" {
            return Err("Expected opening '{' immediately after SiiNunit header.".into());
        }
        if closed_root {
            root_malformed = true;
            break;
        }

        let depth_before = depth;
        let stats = scan_braces_outside_quotes(code, depth_before, opened_root);
        depth = stats.end_depth;
        if stats.ever_positive {
            opened_root = true;
        }
        if stats.dropped_below_zero || stats.trailing_code_after_root_close {
            root_malformed = true;
            break;
        }
        if stats.closed_root_on_line {
            closed_root = true;
        }

        if pending_user_profile_open {
            if code == "{" && stats.opens == 1 && stats.closes == 0 && depth == 2 {
                in_user_profile = true;
                pending_user_profile_open = false;
                body_start = Some(idx + 1);
                continue;
            }
            return Err(
                "Expected opening '{' immediately after `user_profile` declaration in profile.sii."
                    .into(),
            );
        }

        if in_user_profile && stats.min_depth <= 1 {
            if stats.opens > 0 || depth > 1 || !code.chars().all(|c| c == '}' || c.is_whitespace())
            {
                return Err(
                    "Malformed closing brace on `user_profile` block in profile.sii.".into(),
                );
            }
            in_user_profile = false;
            body_end = Some(idx);
            continue;
        }

        let has_user_profile_seg = stats
            .depth_one_segments
            .iter()
            .any(|seg| is_user_profile_unit_segment(seg));
        if !in_user_profile && has_user_profile_seg {
            if depth_before != 1
                || stats.closes > 0
                || stats.opens > 1
                || stats.depth_one_segments.len() > 1
            {
                return Err(
                    "Unsupported inline or malformed `user_profile` block in profile.sii.".into(),
                );
            }
            if !is_exact_user_profile_header(code) {
                return Err("Malformed `user_profile` block header in profile.sii.".into());
            }
            user_profile_count += 1;
            if user_profile_count > 1 {
                return Err("Multiple user_profile blocks found in profile.sii.".into());
            }
            if stats.opens == 1 {
                if !code.ends_with('{') || depth != 2 {
                    return Err("Malformed `user_profile` block header in profile.sii.".into());
                }
                in_user_profile = true;
                body_start = Some(idx + 1);
            } else {
                pending_user_profile_open = true;
            }
        }
    }

    if pending_user_profile_open {
        return Err("Unopened `user_profile` block in profile.sii.".into());
    }
    let (Some(start), Some(end)) = (body_start, body_end) else {
        return Err("Could not locate a closed `user_profile` block in profile.sii.".into());
    };
    let root_well_formed =
        !root_malformed && saw_sii_header && opened_root && closed_root && depth == 0;
    Ok(UserProfileSpan {
        body_start: start,
        body_end: end,
        root_well_formed,
    })
}

/// Audits the `user_profile` block's `active_mods` section using the exact same section boundaries
/// and line grammar as `parse_profile_sii` and `rewrite_profile_active_mods`, permitting harmless
/// trailing comments after the closing root brace (unlike strict torn-write recovery validation).
pub(crate) fn audit_profile_active_mods_section(text: &str) -> ActiveModsSectionAudit {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let Ok(span) = locate_user_profile_section(&lines) else {
        return ActiveModsSectionAudit::default();
    };

    let mut declared_count: Option<usize> = None;
    let mut indexed_mods: Vec<(usize, ProfileActiveMod)> = Vec::new();
    let mut all_entries_have_pipe = true;
    let mut malformed = !span.root_well_formed;
    let mut local_depth: i32 = 0;

    for raw_line in &lines[span.body_start..span.body_end] {
        let code = strip_line_comment(raw_line).trim();
        if code.is_empty() {
            continue;
        }
        let depth_before = local_depth;
        local_depth += brace_delta_outside_quotes(code);
        if depth_before == 0 {
            if let Some(cnt_res) = parse_active_mods_count_line(code) {
                match cnt_res {
                    Ok(c) if declared_count.is_none() => declared_count = Some(c),
                    _ => malformed = true,
                }
            } else if let Some(idx_res) = parse_active_mods_indexed_line(code) {
                match idx_res {
                    Ok((idx, entry, has_pipe)) => {
                        if !has_pipe {
                            all_entries_have_pipe = false;
                        }
                        indexed_mods.push((idx, entry));
                    }
                    Err(()) => malformed = true,
                }
            }
        }
    }

    let mut indices_valid = false;
    if let Some(expected) = declared_count {
        if !malformed && indexed_mods.len() == expected {
            let mut seen = vec![false; expected];
            indices_valid = true;
            for (idx, _) in &indexed_mods {
                if *idx >= expected || seen[*idx] {
                    indices_valid = false;
                    break;
                }
                seen[*idx] = true;
            }
        }
    }

    indexed_mods.sort_by_key(|(idx, _)| *idx);
    let parsed_mods: Vec<ProfileActiveMod> =
        indexed_mods.into_iter().rev().map(|(_, m)| m).collect();

    ActiveModsSectionAudit {
        is_canonical: !malformed && indices_valid,
        declared_count,
        parsed_mods,
        all_entries_have_pipe,
    }
}

pub fn parse_profile_sii(text: &str) -> ParsedProfileSii {
    let mut profile_name = String::new();
    let mut company_name = String::new();
    let mut cached_distance = 0u64;
    let mut indexed_mods: Vec<(usize, ProfileActiveMod)> = Vec::new();

    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    if let Ok(span) = locate_user_profile_section(&lines) {
        let mut local_depth: i32 = 0;
        for raw_line in &lines[span.body_start..span.body_end] {
            let line = strip_line_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            let depth_before = local_depth;
            local_depth += brace_delta_outside_quotes(line);
            if depth_before != 0 {
                continue;
            }
            if let Some(Ok((idx, entry, _))) = parse_active_mods_indexed_line(line) {
                indexed_mods.push((idx, entry));
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = unquote(v);
                match key {
                    "profile_name" => profile_name = val,
                    "company_name" => company_name = val,
                    "cached_distance" => {
                        if let Ok(n) = val.parse::<u64>() {
                            cached_distance = n;
                        }
                    }
                    _ => {}
                }
            }
        }
    } else if !has_sii_nunit_document_header(&lines) {
        // Lenient fallback ONLY for partial profile.sii snippets pasted without a SiiNunit wrapper.
        // SiiNunit documents (including ones with leading comments or BOM) that fail strict
        // user_profile scoping must never fall back to parsing sibling blocks.
        for raw_line in &lines {
            let line = strip_line_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(Ok((idx, entry, _))) = parse_active_mods_indexed_line(line) {
                indexed_mods.push((idx, entry));
            }
        }
    }

    indexed_mods.sort_by_key(|(idx, _)| *idx);
    let active_mods = indexed_mods.into_iter().rev().map(|(_, m)| m).collect();

    ParsedProfileSii {
        profile_name,
        company_name,
        cached_distance,
        active_mods,
    }
}

pub fn rewrite_profile_name(text: &str, new_name: &str) -> Result<String, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let escaped = escape_sii_string(new_name);
    let mut in_user_profile = false;
    let mut depth = 0i32;
    let mut replaced = false;
    let mut out = Vec::new();
    for raw_line in text.split('\n').map(|l| l.trim_end_matches('\r')) {
        let stripped = strip_line_comment(raw_line).trim();
        if !in_user_profile {
            if stripped.starts_with("user_profile") && stripped.contains(':') {
                let d = brace_delta_outside_quotes(stripped);
                if d > 0 {
                    in_user_profile = true;
                    depth = d;
                }
            }
            out.push(raw_line.to_string());
            continue;
        }
        depth += brace_delta_outside_quotes(stripped);
        if !replaced {
            if let Some((k, _)) = stripped.split_once(':') {
                if k.trim() == "profile_name" {
                    let indent_bytes = raw_line.len() - raw_line.trim_start().len();
                    let indent = &raw_line[..indent_bytes];
                    out.push(format!("{indent}profile_name: \"{escaped}\""));
                    replaced = true;
                    if depth <= 0 {
                        in_user_profile = false;
                    }
                    continue;
                }
            }
        }
        out.push(raw_line.to_string());
        if depth <= 0 {
            in_user_profile = false;
        }
    }
    if !replaced {
        return Err("Could not find `profile_name:` inside user_profile block.".into());
    }
    Ok(out.join(eol))
}

pub fn rewrite_profile_active_mods(
    text: &str,
    ui_ordered: &[ProfileActiveMod],
) -> Result<String, String> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let span = locate_user_profile_section(&lines)?;
    if !span.root_well_formed {
        return Err("profile.sii has an unbalanced or malformed SiiNunit structure.".into());
    }

    let mut count_idx: Option<usize> = None;
    let mut local_depth: i32 = 0;
    for (idx, raw_line) in lines
        .iter()
        .enumerate()
        .take(span.body_end)
        .skip(span.body_start)
    {
        let code = strip_line_comment(raw_line).trim();
        if code.is_empty() {
            continue;
        }
        let depth_before = local_depth;
        local_depth += brace_delta_outside_quotes(code);
        if depth_before == 0 {
            if let Some(cnt_res) = parse_active_mods_count_line(code) {
                match cnt_res {
                    Ok(_) => {
                        if count_idx.is_none() {
                            count_idx = Some(idx);
                        }
                    }
                    Err(()) => {
                        return Err(
                            "Malformed `active_mods:` declaration inside user_profile block."
                                .into(),
                        );
                    }
                }
            } else if let Some(Err(())) = parse_active_mods_indexed_line(code) {
                return Err("Malformed `active_mods[...]` entry inside user_profile block.".into());
            }
        }
    }

    let count_idx = count_idx.ok_or_else(|| {
        "Could not find `active_mods: <count>` line inside user_profile block.".to_string()
    })?;

    let indent_bytes = lines[count_idx].len() - lines[count_idx].trim_start().len();
    let indent = &lines[count_idx][..indent_bytes];

    let ets2_order: Vec<&ProfileActiveMod> = ui_ordered.iter().rev().collect();
    let mut replacement = Vec::with_capacity(ets2_order.len() + 1);
    replacement.push(format!("{indent}active_mods: {}", ets2_order.len()));
    for (i, m) in ets2_order.iter().enumerate() {
        let val = format!(
            "{}|{}",
            escape_sii_string(&m.package_id),
            escape_sii_string(&m.display_name)
        );
        replacement.push(format!("{indent}active_mods[{i}]: \"{val}\""));
    }

    let mut out = Vec::with_capacity(lines.len() + replacement.len());
    // Emit everything before `user_profile` body verbatim, then emit `user_profile` body
    // replacing all valid direct `active_mods` count and indexed lines cleanly at `count_idx`.
    out.extend(lines[..span.body_start].iter().map(|s| (*s).to_string()));
    let mut body_depth: i32 = 0;
    for (idx, raw_line) in lines
        .iter()
        .enumerate()
        .take(span.body_end)
        .skip(span.body_start)
    {
        if idx == count_idx {
            out.extend(replacement.iter().cloned());
            continue;
        }
        let code = strip_line_comment(raw_line).trim();
        let depth_before = body_depth;
        if !code.is_empty() {
            body_depth += brace_delta_outside_quotes(code);
        }
        if depth_before == 0
            && (matches!(parse_active_mods_count_line(code), Some(Ok(_)))
                || matches!(parse_active_mods_indexed_line(code), Some(Ok(_))))
        {
            continue;
        }
        out.push((*raw_line).to_string());
    }
    out.extend(lines[span.body_end..].iter().map(|s| (*s).to_string()));

    let rewritten = out.join(eol);
    let post_audit = audit_profile_active_mods_section(&rewritten);
    if !post_audit.is_canonical
        || post_audit.declared_count != Some(ui_ordered.len())
        || post_audit.parsed_mods.len() != ui_ordered.len()
    {
        return Err("Rewritten profile.sii failed post-rewrite active_mods validation.".into());
    }
    Ok(rewritten)
}

fn parse_sii_array_key(key_part: &str) -> Option<&str> {
    let (base, bracket_rest) = key_part.split_once('[')?;
    let inside = bracket_rest.trim().strip_suffix(']')?.trim();
    if inside.is_empty() || inside.bytes().all(|b| b.is_ascii_digit()) {
        Some(base.trim())
    } else {
        None
    }
}

pub fn parse_manifest_sii(text: &str) -> ParsedManifestSii {
    let mut result = ParsedManifestSii::default();
    let text = text.trim_start_matches('\u{feff}');
    for raw_line in text.lines() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let val = unquote(v);
            if let Some(arr_key) = parse_sii_array_key(k) {
                if val.is_empty() {
                    continue;
                }
                match arr_key {
                    "category" => result.categories.push(val),
                    "compatible_versions" => result.compatible_versions.push(val),
                    "dlc_dependencies" => result.dlc_dependencies.push(val),
                    _ => {}
                }
                continue;
            }
            match k.trim() {
                "display_name" => result.display_name = Some(val),
                "package_version" => result.package_version = Some(val),
                "author" => result.author = Some(val),
                "icon" => result.icon = Some(val),
                "description_file" => result.description_file = Some(val),
                "mp_mod_optional" => result.mp_optional = Some(val.eq_ignore_ascii_case("true")),
                _ => {}
            }
        }
    }
    result
}

pub fn parse_versions_sii(text: &str) -> Vec<VersionPackageEntry> {
    let mut entries = Vec::new();
    let mut current: Option<VersionPackageEntry> = None;
    let text = text.trim_start_matches('\u{feff}');

    for raw_line in text.lines() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if let Some(pvi_pos) = line.find("package_version_info") {
            let sub = &line[pvi_pos..];
            if sub.contains(':') {
                let mut entry = VersionPackageEntry {
                    package_name: String::new(),
                    compatible_versions: Vec::new(),
                    informational: false,
                };
                if let Some((_, after_brace)) = sub.split_once('{') {
                    let trimmed_after = after_brace.trim_end();
                    let closed = trimmed_after.contains('}');
                    let inner = if let Some((before_close, _)) = trimmed_after.split_once('}') {
                        before_close.trim()
                    } else {
                        trimmed_after.trim()
                    };
                    parse_version_inline_tokens(inner, &mut entry);
                    if closed {
                        if !entry.package_name.is_empty() {
                            entries.push(entry);
                        }
                        current = None;
                        continue;
                    }
                }
                current = Some(entry);
                continue;
            }
        }

        if let Some(ref mut cur) = current {
            if line.ends_with('}') {
                let inner = line.trim_end_matches('}').trim();
                if !inner.is_empty() {
                    parse_version_inline_tokens(inner, cur);
                }
                if !cur.package_name.is_empty() {
                    entries.push(cur.clone());
                }
                current = None;
                continue;
            }
            parse_version_inline_tokens(line, cur);
        }
    }

    entries
}

fn parse_version_inline_tokens(inner: &str, entry: &mut VersionPackageEntry) {
    let mut rest = inner;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("package_name") {
            if let Some(rhs) = after.trim_start().strip_prefix(':') {
                let (val, rem) = take_sii_value(rhs);
                entry.package_name = val;
                rest = rem;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("informational") {
            if let Some(rhs) = after.trim_start().strip_prefix(':') {
                let (val, rem) = take_sii_value(rhs);
                entry.informational = val.eq_ignore_ascii_case("true");
                rest = rem;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("compatible_versions") {
            let trimmed_after = after.trim_start();
            if let Some(after_open) = trimmed_after.strip_prefix('[') {
                if let Some((idx_part, after_close)) = after_open.split_once(']') {
                    let idx_trim = idx_part.trim();
                    if idx_trim.is_empty() || idx_trim.bytes().all(|b| b.is_ascii_digit()) {
                        if let Some(rhs) = after_close.trim_start().strip_prefix(':') {
                            let (val, rem) = take_sii_value(rhs);
                            if !val.is_empty() {
                                entry.compatible_versions.push(val);
                            }
                            rest = rem;
                            continue;
                        }
                    }
                }
            }
        }
        if let Some(idx) = rest.find(char::is_whitespace) {
            rest = &rest[idx..];
        } else {
            break;
        }
    }
}

fn take_sii_value(s: &str) -> (String, &str) {
    let trimmed = s.trim_start();
    if let Some(after_open) = trimmed.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        for (idx, ch) in after_open.char_indices() {
            if escaped {
                match ch {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return (out, &after_open[idx + 1..]);
            } else {
                out.push(ch);
            }
        }
        return (out, "");
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (trimmed[..idx].to_string(), &trimmed[idx..]),
        None => (trimmed.to_string(), ""),
    }
}

fn version_segments(s: &str) -> Vec<&str> {
    s.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|seg| {
            let trimmed = seg.trim();
            // Strip trailing non-digit build suffixes like "4s" in "1.58.1.4s"
            let digits_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_len > 0 && digits_len < trimmed.len() {
                &trimmed[..digits_len]
            } else {
                trimmed
            }
        })
        .collect()
}

fn is_wildcard_version_segment(seg: &str) -> bool {
    let trimmed = seg.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed == "*"
        || trimmed.eq_ignore_ascii_case("x")
        || (trimmed
            .bytes()
            .all(|b| matches!(b, b'*' | b'x' | b'X' | b's' | b'S'))
            && trimmed.bytes().any(|b| matches!(b, b'*' | b'x' | b'X')))
}

fn segment_prefix_wildcard(raw_seg: &str) -> Option<&str> {
    let trimmed = raw_seg.trim();
    let digits_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 || digits_len >= trimmed.len() {
        return None;
    }
    let tail = &trimmed[digits_len..];
    if is_wildcard_version_segment(tail) {
        Some(&trimmed[..digits_len])
    } else {
        None
    }
}

/// Boundary-aware SCS `compatible_versions` matcher.
/// Supports `"*"`, `"1.*"`, `"1.58.*"`, `"1.58.x"`, `"1.58.X*"`, `"1.6*"`, `"1.58"`, and `"1.58.1"`
/// without false prefix collisions (e.g. `"1.50.*"` never matches `"1.5"`, `"1.58"` never matches
/// `"1.580"`, and `"*.62"` never matches `"1.58"`).
pub fn version_pattern_matches(pattern: &str, game_ver: &str) -> bool {
    let pat = pattern.trim().trim_start_matches(['v', 'V']);
    let ver = game_ver.trim().trim_start_matches(['v', 'V']);
    if pat.is_empty() || ver.is_empty() {
        return false;
    }
    let raw_pat_segs: Vec<&str> = pat.split('.').map(str::trim).collect();
    if !raw_pat_segs.is_empty()
        && raw_pat_segs
            .iter()
            .all(|seg| is_wildcard_version_segment(seg))
    {
        return true;
    }
    let ver_segs = version_segments(ver);
    if raw_pat_segs.is_empty() || ver_segs.is_empty() {
        return false;
    }

    for (idx, raw_p_seg) in raw_pat_segs.iter().enumerate() {
        if is_wildcard_version_segment(raw_p_seg) {
            // Only treat a wildcard segment as a trailing wildcard when no subsequent concrete
            // segment contradicts it (so `"*.62"` does not blindly match `"1.58"`).
            if raw_pat_segs[idx + 1..]
                .iter()
                .all(|s| is_wildcard_version_segment(s))
            {
                return true;
            }
            if ver_segs.get(idx).is_none() {
                return false;
            }
            continue;
        }
        if let Some(prefix) = segment_prefix_wildcard(raw_p_seg) {
            if !ver_segs.get(idx).is_some_and(|v| v.starts_with(prefix)) {
                return false;
            }
            if raw_pat_segs[idx + 1..]
                .iter()
                .all(|s| is_wildcard_version_segment(s))
            {
                return true;
            }
            continue;
        }
        let digits_len = raw_p_seg.bytes().take_while(|b| b.is_ascii_digit()).count();
        let p_seg = if digits_len > 0 && digits_len < raw_p_seg.len() {
            &raw_p_seg[..digits_len]
        } else {
            *raw_p_seg
        };
        match ver_segs.get(idx) {
            Some(v_seg) if *v_seg == p_seg => continue,
            _ => return false,
        }
    }
    true
}

fn collect_playable_declared_versions(entries: &[VersionPackageEntry]) -> Vec<String> {
    let mut out = Vec::new();
    for e in entries {
        if e.informational {
            continue;
        }
        for v in &e.compatible_versions {
            if !out.contains(v) {
                out.push(v.clone());
            }
        }
    }
    out
}

/// Resolves the active Steam Workshop package and authoritative `versions.sii` compatibility
/// matching official SCS Workshop Uploader / ETS2 / ATS engine semantics (order-independent):
/// 1. Explicit `compatible_versions[]` matches on playable (`!informational`) entries ALWAYS take
///    precedence over the universal entry, regardless of block order in `versions.sii` (official
///    Workshop mods commonly declare `.universal`/`.latest` first followed by older version blocks).
/// 2. Otherwise fall back to the playable universal (`!informational` + empty `compatible_versions`)
///    entry, deferring to its inner `manifest.sii`.
/// 3. Otherwise (no playable entry matches `target_ets2_version`), report the union of all playable
///    entries' `compatible_versions[]` (or an explicit `"no playable version"` sentinel when every
///    entry is `informational: true`) so the mod is accurately flagged `Outdated` / `GameVersionUnknown`
///    instead of false `Universal`, while selecting the `informational: true` entry for display metadata.
pub fn select_workshop_version<'a>(
    entries: &'a [VersionPackageEntry],
    target_ets2_version: Option<&str>,
) -> Option<WorkshopVersionSelection<'a>> {
    if entries.is_empty() {
        return None;
    }
    let target_ver = target_ets2_version.map(str::trim).filter(|s| !s.is_empty());
    if let Some(ver) = target_ver {
        if let Some(exact) = entries.iter().find(|e| {
            !e.informational
                && e.compatible_versions
                    .iter()
                    .any(|p| version_pattern_matches(p, ver))
        }) {
            return Some(WorkshopVersionSelection {
                entry: exact,
                versions_sii_compat: Some(exact.compatible_versions.clone()),
            });
        }
    }
    if let Some(universal) = entries
        .iter()
        .find(|e| !e.informational && e.compatible_versions.is_empty())
    {
        return Some(WorkshopVersionSelection {
            entry: universal,
            versions_sii_compat: None,
        });
    }

    let declared = collect_playable_declared_versions(entries);
    let display_entry = if target_ver.is_some() {
        entries
            .iter()
            .find(|e| e.informational)
            .or_else(|| entries.iter().find(|e| !e.informational))
            .or_else(|| entries.first())?
    } else {
        entries
            .iter()
            .find(|e| !e.informational)
            .or_else(|| entries.first())?
    };

    let compat = if !declared.is_empty() {
        Some(declared)
    } else if entries.iter().all(|e| e.informational) {
        Some(vec!["no playable package (informational only)".to_string()])
    } else {
        None
    };

    Some(WorkshopVersionSelection {
        entry: display_entry,
        versions_sii_compat: compat,
    })
}

#[cfg(test)]
pub fn select_workshop_version_entry<'a>(
    entries: &'a [VersionPackageEntry],
    target_ets2_version: Option<&str>,
) -> Option<&'a VersionPackageEntry> {
    select_workshop_version(entries, target_ets2_version).map(|s| s.entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverses_active_mods_and_rewrites_surgically() {
        let sample = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Driver\"\n company_name: \"HaulCo\"\n active_mods: 2\n active_mods[0]: \"low_map|ProMods\"\n active_mods[1]: \"high_fix|Priority Fix\"\n}\n}";
        let parsed = parse_profile_sii(sample);
        assert_eq!(parsed.profile_name, "Driver");
        assert_eq!(parsed.active_mods[0].package_id, "high_fix");
        assert_eq!(parsed.active_mods[1].package_id, "low_map");

        let rewritten = rewrite_profile_active_mods(
            sample,
            &[
                ProfileActiveMod {
                    package_id: "top".into(),
                    display_name: "Top\nMod".into(),
                },
                ProfileActiveMod {
                    package_id: "bot".into(),
                    display_name: "Bot".into(),
                },
            ],
        )
        .unwrap();

        assert!(rewritten.contains("active_mods: 2"));
        assert!(rewritten.contains("active_mods[0]: \"bot|Bot\""));
        assert!(rewritten.contains("active_mods[1]: \"top|Top Mod\""));
        assert!(rewritten.contains("company_name: \"HaulCo\""));
    }

    #[test]
    fn removes_non_contiguous_stale_active_mods_inside_user_profile() {
        let sample = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Driver\"\n active_mods: 2\n active_mods[0]: \"old0|Old 0\"\n company_name: \"HaulCo\"\n active_mods[5]: \"stale5|Stale 5\"\n}\n}";
        let rewritten = rewrite_profile_active_mods(
            sample,
            &[ProfileActiveMod {
                package_id: "new0".into(),
                display_name: "New 0".into(),
            }],
        )
        .unwrap();
        assert!(rewritten.contains("active_mods: 1"));
        assert!(rewritten.contains("active_mods[0]: \"new0|New 0\""));
        assert!(rewritten.contains("company_name: \"HaulCo\""));
        assert!(!rewritten.contains("stale5"));
        assert!(!rewritten.contains("active_mods[5]"));
    }

    #[test]
    fn parses_single_line_and_multiline_versions_sii() {
        let txt = r#"SiiNunit {
            package_version_info : .latest { package_name: "latest" }
            package_version_info : .v158 { package_name: "158_content" compatible_versions[]: "1.58.*" }
        }"#;
        let entries = parse_versions_sii(txt);
        let picked = select_workshop_version_entry(&entries, Some("1.58.1.4s")).unwrap();
        assert_eq!(picked.package_name, "158_content");
    }

    #[test]
    fn unquote_comments_and_braces_handle_escapes_and_quoted_braces() {
        assert_eq!(unquote(r#""a\\b\"c""#), r#"a\b"c"#);
        assert_eq!(unquote(r#""ends_with_slash\\""#), r#"ends_with_slash\"#);

        let line = r#"profile_name: "Driver\\" // trailing comment"#;
        assert_eq!(
            strip_line_comment(line).trim(),
            r#"profile_name: "Driver\\""#
        );

        let sample = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Driver } Fake\"\n company_name: \"Co { Test\"\n active_mods: 2\n active_mods[0]: \"mod_a|Name } With Brace\"\n active_mods[1]: \"mod_b|Old\"\n}\n}\n";
        let rewritten = rewrite_profile_active_mods(
            sample,
            &[ProfileActiveMod {
                package_id: "mod_new".into(),
                display_name: "New Mod".into(),
            }],
        )
        .unwrap();
        assert!(rewritten.contains("active_mods: 1"));
        assert!(rewritten.contains("active_mods[0]: \"mod_new|New Mod\""));
        assert!(!rewritten.contains("mod_a"));
        assert!(!rewritten.contains("mod_b"));
    }

    #[test]
    fn parses_inline_comments_scoped_user_profile_single_line_versions_and_dlc_deps() {
        let profile = "SiiNunit\n{\nother_block : .x {\n profile_name: \"Wrong\"\n company_name: \"WrongCo\"\n}\nuser_profile : _nameless.1 {\n profile_name: \"RealDriver\"\n company_name: \"RealCo\"\n active_mods: 1 // inline comment\n active_mods[0]: \"m1|Mod 1\"\n}\n}\n";
        let parsed = parse_profile_sii(profile);
        assert_eq!(parsed.profile_name, "RealDriver");
        assert_eq!(parsed.company_name, "RealCo");
        let rewritten = rewrite_profile_active_mods(
            profile,
            &[ProfileActiveMod {
                package_id: "m2".into(),
                display_name: "Mod 2".into(),
            }],
        )
        .unwrap();
        assert!(rewritten.contains("active_mods[0]: \"m2|Mod 2\""));

        let renamed = rewrite_profile_name(profile, "Cloned Driver").unwrap();
        assert!(renamed.contains("profile_name: \"Cloned Driver\""));
        assert!(renamed.contains("profile_name: \"Wrong\""));

        let one_line = r#"SiiNunit { package_version_info : .v158 { package_name: "p158" compatible_versions[]: "1.58.*" } }"#;
        let vers = parse_versions_sii(one_line);
        assert_eq!(vers.len(), 1);
        assert_eq!(vers[0].package_name, "p158");

        let mf = "SiiNunit {\n mod_package : .p {\n dlc_dependencies[]: \"dlc_east\"\n dlc_dependencies[]: \"dlc_north\"\n }\n}\n";
        let pm = parse_manifest_sii(mf);
        assert_eq!(pm.dlc_dependencies, vec!["dlc_east", "dlc_north"]);
    }

    #[test]
    fn version_pattern_matches_respects_segment_boundaries() {
        assert!(version_pattern_matches("*", "1.58.1.4s"));
        assert!(version_pattern_matches("1.*", "1.58.1.4s"));
        assert!(version_pattern_matches("1.x", "1.58.1.4s"));
        assert!(version_pattern_matches("1.58.*", "1.58.1.4s"));
        assert!(version_pattern_matches("1.58.x", "1.58.1.4s"));
        assert!(version_pattern_matches("1.58.X", "1.58.1.4s"));
        assert!(version_pattern_matches("1.58.*", "1.58"));
        assert!(version_pattern_matches("1.58", "1.58.1.4s"));
        assert!(version_pattern_matches("1.58.1", "1.58.1.4s"));
        assert!(!version_pattern_matches("1.50.*", "1.5"));
        assert!(!version_pattern_matches("1.50.x", "1.5"));
        assert!(!version_pattern_matches("1.58", "1.580"));
        assert!(!version_pattern_matches("1.58.*", "1.580.1"));
        assert!(!version_pattern_matches("1.58.1", "1.58.10"));
        assert!(!version_pattern_matches("1.58.1", "1.58.2"));
        assert!(!version_pattern_matches("2.*", "1.58"));
        assert!(!version_pattern_matches("2.x", "1.58"));
    }

    #[test]
    fn rewrite_profile_name_handles_multibyte_unicode_indentation() {
        let profile = "SiiNunit\n{\nuser_profile : _nameless.1 {\n\u{3000}profile_name: \"Old\"\n\u{3000}active_mods: 0\n}\n}\n";
        let renamed = rewrite_profile_name(profile, "New Driver").unwrap();
        assert!(renamed.contains("\u{3000}profile_name: \"New Driver\""));

        let rewritten = rewrite_profile_active_mods(
            profile,
            &[ProfileActiveMod {
                package_id: "mod_1".into(),
                display_name: "Mod 1".into(),
            }],
        )
        .unwrap();
        assert!(rewritten.contains("\u{3000}active_mods: 1"));
    }

    #[test]
    fn scopes_active_mods_parsing_and_rewriting_strictly_to_user_profile_and_normalizes_dup_counts()
    {
        let profile = "SiiNunit\n{\nother_block : .x {\n active_mods: 1\n active_mods[0]: \"unrelated|Unrelated\"\n}\nuser_profile : _nameless.1 {\n profile_name: \"Scoped\"\n active_mods: 1\n active_mods[0]: \"real|Real Mod\"\n active_mods: 1\n}\n}\n";
        let parsed = parse_profile_sii(profile);
        assert_eq!(parsed.active_mods.len(), 1);
        assert_eq!(parsed.active_mods[0].package_id, "real");

        let pre_audit = audit_profile_active_mods_section(profile);
        assert!(
            !pre_audit.is_canonical,
            "Duplicate active_mods count inside user_profile must not be considered canonical"
        );

        let rewritten = rewrite_profile_active_mods(
            profile,
            &[ProfileActiveMod {
                package_id: "real".into(),
                display_name: "Real Mod".into(),
            }],
        )
        .unwrap();
        assert!(
            rewritten.contains("active_mods[0]: \"unrelated|Unrelated\""),
            "Sibling non-user_profile block must remain untouched"
        );
        let post_audit = audit_profile_active_mods_section(&rewritten);
        assert!(post_audit.is_canonical);
        assert_eq!(post_audit.declared_count, Some(1));
        assert_eq!(post_audit.parsed_mods.len(), 1);
        assert_eq!(post_audit.parsed_mods[0].package_id, "real");

        // Inline empty `user_profile : .p {}` followed by a sibling unit MUST be rejected
        // rather than misidentifying `other_block` as `user_profile` — including when preceded
        // by leading comments or a UTF-8 BOM (must NOT activate the lenient snippet fallback).
        let inline_followed_by_sibling = "SiiNunit\n{\nuser_profile : .p {}\nother_block : .x {\n active_mods: 1\n active_mods[0]: \"unrelated|Unrelated\"\n}\n}\n";
        assert!(parse_profile_sii(inline_followed_by_sibling)
            .active_mods
            .is_empty());
        assert!(!audit_profile_active_mods_section(inline_followed_by_sibling).is_canonical);
        assert!(rewrite_profile_active_mods(inline_followed_by_sibling, &[]).is_err());

        for prefixed in [
            format!("# leading comment\n{inline_followed_by_sibling}"),
            format!("// leading comment\n{inline_followed_by_sibling}"),
            format!("\u{feff}# bom + comment\n{inline_followed_by_sibling}"),
        ] {
            assert!(
                parse_profile_sii(&prefixed).active_mods.is_empty(),
                "Leading comment/BOM before SiiNunit must not activate lenient fallback: {prefixed}"
            );
            assert!(!audit_profile_active_mods_section(&prefixed).is_canonical);
            assert!(rewrite_profile_active_mods(&prefixed, &[]).is_err());
        }

        // Closing line containing `} other_block : .x {` drops depth to 1 mid-line and reopens
        // a sibling block on the same line — MUST be rejected across parse, audit, and rewrite.
        let same_line_close_and_reopen = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Scoped\"\n active_mods: 0\n} other_block : .x {\n active_mods: 1\n active_mods[0]: \"evil|Evil\"\n}\n}\n";
        assert!(
            parse_profile_sii(same_line_close_and_reopen)
                .active_mods
                .is_empty(),
            "Same-line close + sibling open must never leak sibling active_mods"
        );
        assert!(!audit_profile_active_mods_section(same_line_close_and_reopen).is_canonical);
        assert!(rewrite_profile_active_mods(same_line_close_and_reopen, &[]).is_err());

        // Closing brace on the same line as an active_mods entry MUST also be rejected
        let inline_close_with_field = "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 1\n active_mods[0]: \"a|A\" }\n}\n";
        assert!(!audit_profile_active_mods_section(inline_close_with_field).is_canonical);
        assert!(rewrite_profile_active_mods(inline_close_with_field, &[]).is_err());

        // Same-line sibling closure concealing a duplicate `user_profile` MUST be rejected
        // across parse, audit, and rewrite (both `} user_profile : .first {` and inline sibling).
        let concealed_dup_from_sibling = "SiiNunit\n{\nother_block : .x {\n} user_profile : .first {\n active_mods: 0\n}\nuser_profile : .second {\n active_mods: 0\n}\n}\n";
        assert!(parse_profile_sii(concealed_dup_from_sibling)
            .active_mods
            .is_empty());
        assert!(!audit_profile_active_mods_section(concealed_dup_from_sibling).is_canonical);
        assert!(rewrite_profile_active_mods(concealed_dup_from_sibling, &[]).is_err());

        let inline_sibling_before_user_profile = "SiiNunit\n{\nother_block : .x {} user_profile : .first {\n active_mods: 0\n}\nuser_profile : .second {\n active_mods: 0\n}\n}\n";
        assert!(
            !audit_profile_active_mods_section(inline_sibling_before_user_profile).is_canonical
        );
        assert!(rewrite_profile_active_mods(inline_sibling_before_user_profile, &[]).is_err());

        // Malformed SiiNunit headers (e.g. `SiiNunit}`, with or without leading comments/BOM)
        // MUST NOT activate the lenient snippet fallback.
        for bad_header in [
            "SiiNunit}\n{\nother_block : .x {\n active_mods: 1\n active_mods[0]: \"evil|Evil\"\n}\n}\n",
            "# comment\nSiiNunit}\n{\nother_block : .x {\n active_mods: 1\n active_mods[0]: \"evil|Evil\"\n}\n}\n",
            "\u{feff}// comment\nSiiNunit}\nactive_mods[0]: \"evil|Evil\"\n",
        ] {
            assert!(
                parse_profile_sii(bad_header).active_mods.is_empty(),
                "Malformed SiiNunit header must not activate lenient fallback: {bad_header}"
            );
            assert!(!audit_profile_active_mods_section(bad_header).is_canonical);
            assert!(rewrite_profile_active_mods(bad_header, &[]).is_err());
        }

        // Malformed `active_mods` declarations carrying structural braces or multi-quote syntax
        // MUST be rejected by rewrite rather than stripped wholesale into unbalanced SII output.
        let malformed_count_with_brace =
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 0 nested : .x {\n }\n}\n}\n";
        assert!(!audit_profile_active_mods_section(malformed_count_with_brace).is_canonical);
        assert!(rewrite_profile_active_mods(malformed_count_with_brace, &[]).is_err());

        let malformed_count_non_numeric =
            "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: bogus\n}\n}\n";
        assert!(!audit_profile_active_mods_section(malformed_count_non_numeric).is_canonical);
        assert!(rewrite_profile_active_mods(malformed_count_non_numeric, &[]).is_err());

        let malformed_indexed_multi_quote = "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 1\n active_mods[0]: \"a|A\" nested : .x { foo: \"bar\"\n }\n}\n}\n";
        assert!(parse_profile_sii(malformed_indexed_multi_quote)
            .active_mods
            .is_empty());
        assert!(!audit_profile_active_mods_section(malformed_indexed_multi_quote).is_canonical);
        assert!(rewrite_profile_active_mods(malformed_indexed_multi_quote, &[]).is_err());

        let malformed_indexed_escaped_close = "SiiNunit\n{\nuser_profile : _nameless.1 {\n active_mods: 1\n active_mods[0]: \"a|A\\\"\n}\n}\n";
        assert!(parse_profile_sii(malformed_indexed_escaped_close)
            .active_mods
            .is_empty());
        assert!(rewrite_profile_active_mods(malformed_indexed_escaped_close, &[]).is_err());

        // Missing opening `{` after SiiNunit MUST be rejected
        let missing_root_brace = "SiiNunit\nuser_profile : _nameless.1 {\n active_mods: 0\n}\n}\n";
        assert!(parse_profile_sii(missing_root_brace).active_mods.is_empty());
        assert!(rewrite_profile_active_mods(missing_root_brace, &[]).is_err());

        // Bare partial snippet WITHOUT SiiNunit (even with leading comment) STILL parses leniently
        let partial_snippet =
            "# pasted from profile.sii\nactive_mods: 1\nactive_mods[0]: \"snip|Snippet\"\n";
        let parsed_snippet = parse_profile_sii(partial_snippet);
        assert_eq!(parsed_snippet.active_mods.len(), 1);
        assert_eq!(parsed_snippet.active_mods[0].package_id, "snip");

        // Pending `user_profile : .p` followed directly by another unit header MUST be rejected
        let dangling_decl = "SiiNunit\n{\nuser_profile : .p\nother_block : .x {\n active_mods: 1\n active_mods[0]: \"unrelated|Unrelated\"\n}\n}\n";
        assert!(rewrite_profile_active_mods(dangling_decl, &[]).is_err());

        // Prefix-colliding unit name `user_profile_extra` MUST NOT match `user_profile`
        let prefix_collision = "SiiNunit\n{\nuser_profile_extra : .p {\n active_mods: 1\n active_mods[0]: \"wrong|Wrong\"\n}\n}\n";
        assert!(rewrite_profile_active_mods(prefix_collision, &[]).is_err());

        // Valid multiline `user_profile : _nameless.1\n{\n...` MUST continue to work cleanly
        let multiline_ok = "SiiNunit\n{\nuser_profile : _nameless.1\n{\n profile_name: \"Multi\"\n active_mods: 0\n}\n}\n";
        let rw_multi = rewrite_profile_active_mods(
            multiline_ok,
            &[ProfileActiveMod {
                package_id: "m1".into(),
                display_name: "M1".into(),
            }],
        )
        .unwrap();
        assert!(rw_multi.contains("active_mods[0]: \"m1|M1\""));
    }

    #[test]
    fn parses_indexed_manifest_arrays_wildcards_and_informational_versions_sii() {
        // Indexed SII array syntax + BOM in manifest.sii
        let mf = "\u{feff}SiiNunit\n{\nmod_package : .p {\n display_name: \"Indexed Mod\"\n compatible_versions: 2\n compatible_versions[0]: \"1.61.*\"\n compatible_versions[1]: \"1.62.X*\"\n category[0]: \"truck\"\n dlc_dependencies[0]: \"dlc_east\"\n}\n}\n";
        let parsed = parse_manifest_sii(mf);
        assert_eq!(parsed.display_name.as_deref(), Some("Indexed Mod"));
        assert_eq!(parsed.compatible_versions, vec!["1.61.*", "1.62.X*"]);
        assert_eq!(parsed.categories, vec!["truck"]);
        assert_eq!(parsed.dlc_dependencies, vec!["dlc_east"]);

        // Wildcard patterns like "1.62.X*" and "1.6*" match 1.62.4.2 without false matches
        assert!(version_pattern_matches("1.62.X*", "1.62.4.2"));
        assert!(version_pattern_matches("1.62.x*", "1.62.4.2s"));
        assert!(version_pattern_matches("1.62.*s", "1.62.4.2"));
        assert!(version_pattern_matches("1.6*", "1.62.4.2"));
        assert!(!version_pattern_matches("1.6*.9", "1.62.1"));
        assert!(version_pattern_matches("1.6*.4", "1.62.4.2"));
        assert!(!version_pattern_matches("1.6*", "1.58.1.0"));
        assert!(!version_pattern_matches("*.62", "1.58.1.0"));
        assert!(version_pattern_matches("*.62", "1.62.4.2"));
        assert!(!version_pattern_matches("1.37.X*", "1.62.4.2"));
        assert!(!version_pattern_matches("1.50.*", "1.5"));
        assert!(!version_pattern_matches("1.58", "1.580"));

        // Real SCS versions.sii with `informational: true` placeholder (like Realistic Rain / Sound Fixes)
        let versions_txt = "\u{feff}SiiNunit\n{\npackage_version_info : .universal {\n package_name: \"universal\"\n informational: true\n}\npackage_version_info : .160_content {\n package_name: \"160_content\"\n compatible_versions[0]: \"1.60.*\"\n compatible_versions[]: \"1.61.*\"\n compatible_versions[]: \"1.62.*\"\n}\n}\n";
        let entries = parse_versions_sii(versions_txt);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].informational);
        assert!(!entries[1].informational);
        assert_eq!(
            entries[1].compatible_versions,
            vec!["1.60.*", "1.61.*", "1.62.*"]
        );

        // Matching version (1.62.4.2) selects playable 160_content with authoritative compat list
        let sel_match = select_workshop_version(&entries, Some("1.62.4.2")).unwrap();
        assert_eq!(sel_match.entry.package_name, "160_content");
        assert_eq!(
            sel_match.versions_sii_compat.as_deref(),
            Some(
                &[
                    "1.60.*".to_string(),
                    "1.61.*".to_string(),
                    "1.62.*".to_string()
                ][..]
            )
        );

        // Newer unsupported game version (1.63.0.0) MUST NOT treat `informational: true` as universal!
        let sel_old = select_workshop_version(&entries, Some("1.63.0.0")).unwrap();
        assert_eq!(sel_old.entry.package_name, "universal");
        assert_eq!(
            sel_old.versions_sii_compat.as_deref(),
            Some(
                &[
                    "1.60.*".to_string(),
                    "1.61.*".to_string(),
                    "1.62.*".to_string()
                ][..]
            )
        );

        // Unknown game version (None or whitespace) still preserves playable declared versions (-> Ver ?)
        let sel_unk = select_workshop_version(&entries, Some("   ")).unwrap();
        assert_eq!(sel_unk.entry.package_name, "160_content");
        assert!(sel_unk.versions_sii_compat.is_some());

        // SCS universal-first order: explicit version match still wins over earlier .universal
        let univ_first = parse_versions_sii(
            "SiiNunit {\n package_version_info : .universal { package_name: \"latest\" }\n package_version_info : .v150 { package_name: \"pkg150\" compatible_versions[]: \"1.50.*\" }\n}\n",
        );
        assert_eq!(
            select_workshop_version(&univ_first, Some("1.50.3.1"))
                .unwrap()
                .entry
                .package_name,
            "pkg150"
        );
        assert_eq!(
            select_workshop_version(&univ_first, Some("1.62.4.2"))
                .unwrap()
                .entry
                .package_name,
            "latest"
        );

        // All-informational versions.sii MUST NOT resolve as Universal (Any Ver)
        let info_only = parse_versions_sii(
            "SiiNunit {\n package_version_info : .info { package_name: \"info\" informational: true }\n}\n",
        );
        let sel_info = select_workshop_version(&info_only, Some("1.62.4.2")).unwrap();
        assert!(sel_info.versions_sii_compat.is_some());
        assert_eq!(
            crate::types::evaluate_mod_compatibility(
                sel_info.versions_sii_compat.as_deref().unwrap(),
                Some("1.62.4.2")
            ),
            crate::types::ModCompatStatus::Outdated
        );
    }
}
