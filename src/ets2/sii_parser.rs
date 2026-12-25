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

pub fn parse_profile_sii(text: &str) -> ParsedProfileSii {
    let mut profile_name = String::new();
    let mut company_name = String::new();
    let mut cached_distance = 0u64;
    let mut indexed_mods: Vec<(usize, ProfileActiveMod)> = Vec::new();
    let mut in_user_profile = false;
    let mut user_profile_depth: i32 = 0;

    for raw_line in text.lines() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if !in_user_profile {
            if line.starts_with("user_profile") && line.contains(':') {
                let delta = brace_delta_outside_quotes(line);
                if delta > 0 {
                    in_user_profile = true;
                    user_profile_depth = delta;
                }
            }
        } else {
            user_profile_depth += brace_delta_outside_quotes(line);
        }

        if let Some(rest) = line.strip_prefix("active_mods[") {
            if let Some((idx_str, rhs)) = rest.split_once("]:") {
                if let Ok(idx) = idx_str.trim().parse::<usize>() {
                    let val = unquote(rhs);
                    let (package_id, display_name) = match val.split_once('|') {
                        Some((p, d)) => (p.to_string(), d.to_string()),
                        None => (val.clone(), val),
                    };
                    indexed_mods.push((
                        idx,
                        ProfileActiveMod {
                            package_id,
                            display_name,
                        },
                    ));
                    continue;
                }
            }
        }

        if in_user_profile {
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
            if user_profile_depth <= 0 {
                in_user_profile = false;
                user_profile_depth = 0;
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

    let count_idx = lines
        .iter()
        .position(|l| {
            let t = strip_line_comment(l).trim();
            t.starts_with("active_mods:")
                && t["active_mods:".len()..]
                    .trim()
                    .chars()
                    .all(|c| c.is_ascii_digit())
                && !t["active_mods:".len()..].trim().is_empty()
        })
        .ok_or_else(|| "Could not find `active_mods: <count>` line in profile.sii".to_string())?;

    let indent_bytes = lines[count_idx].len() - lines[count_idx].trim_start().len();
    let indent = &lines[count_idx][..indent_bytes];

    let mut end_idx = count_idx + 1;
    let mut brace_depth: i32 = 1;
    while end_idx < lines.len() {
        let t = lines[end_idx].trim();
        let no_comment = strip_line_comment(t).trim();
        brace_depth += brace_delta_outside_quotes(no_comment);
        if brace_depth <= 0 {
            break;
        }
        end_idx += 1;
    }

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
    out.extend(lines[..count_idx].iter().map(|s| (*s).to_string()));
    out.extend(replacement);
    for line in &lines[count_idx + 1..end_idx] {
        let t = line.trim();
        if !t.starts_with("active_mods[") {
            out.push((*line).to_string());
        }
    }
    out.extend(lines[end_idx..].iter().map(|s| (*s).to_string()));

    Ok(out.join(eol))
}

pub fn parse_manifest_sii(text: &str) -> ParsedManifestSii {
    let mut result = ParsedManifestSii::default();
    for raw_line in text.lines() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once("[]") {
            if let Some((_, rhs)) = v.split_once(':') {
                let val = unquote(rhs);
                if val.is_empty() {
                    continue;
                }
                match k.trim() {
                    "category" => result.categories.push(val),
                    "compatible_versions" => result.compatible_versions.push(val),
                    "dlc_dependencies" => result.dlc_dependencies.push(val),
                    _ => {}
                }
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let val = unquote(v);
            match k.trim() {
                "display_name" => result.display_name = Some(val),
                "package_version" => result.package_version = Some(val),
                "author" => result.author = Some(val),
                "icon" => result.icon = Some(val),
                "description_file" => result.description_file = Some(val),
                "mp_mod_optional" => result.mp_optional = Some(val == "true"),
                _ => {}
            }
        }
    }
    result
}

pub fn parse_versions_sii(text: &str) -> Vec<VersionPackageEntry> {
    let mut entries = Vec::new();
    let mut current: Option<VersionPackageEntry> = None;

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
        if let Some(after) = rest.strip_prefix("compatible_versions[]") {
            if let Some(rhs) = after.trim_start().strip_prefix(':') {
                let (val, rem) = take_sii_value(rhs);
                if !val.is_empty() {
                    entry.compatible_versions.push(val);
                }
                rest = rem;
                continue;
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

/// Boundary-aware SCS `compatible_versions` matcher.
/// Supports `"*"`, `"1.*"`, `"1.58.*"`, `"1.58"`, and `"1.58.1"` without false
/// prefix collisions (e.g. `"1.50.*"` never matches `"1.5"`, and `"1.58"` never
/// matches `"1.580"`).
pub fn version_pattern_matches(pattern: &str, game_ver: &str) -> bool {
    let pat = pattern.trim().trim_start_matches(['v', 'V']);
    let ver = game_ver.trim().trim_start_matches(['v', 'V']);
    if pat.is_empty() || ver.is_empty() {
        return false;
    }
    if pat == "*" {
        return true;
    }
    let pat_segs = version_segments(pat);
    let ver_segs = version_segments(ver);
    if pat_segs.is_empty() || ver_segs.is_empty() {
        return false;
    }

    for (idx, p_seg) in pat_segs.iter().enumerate() {
        if *p_seg == "*" || p_seg.eq_ignore_ascii_case("x") {
            return true;
        }
        match ver_segs.get(idx) {
            Some(v_seg) if v_seg == p_seg => continue,
            _ => return false,
        }
    }
    true
}

pub fn select_workshop_version_entry<'a>(
    entries: &'a [VersionPackageEntry],
    target_ets2_version: Option<&str>,
) -> Option<&'a VersionPackageEntry> {
    if entries.is_empty() {
        return None;
    }
    if let Some(ver) = target_ets2_version {
        if let Some(exact) = entries.iter().find(|e| {
            e.compatible_versions
                .iter()
                .any(|p| version_pattern_matches(p, ver))
        }) {
            return Some(exact);
        }
    }
    entries
        .iter()
        .find(|e| e.compatible_versions.is_empty())
        .or_else(|| entries.first())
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
}
