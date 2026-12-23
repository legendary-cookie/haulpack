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
    pub mp_optional: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct VersionPackageEntry {
    pub package_name: String,
    pub compatible_versions: Vec<String>,
}

fn unquote(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

pub fn escape_sii_string(val: &str) -> String {
    val.replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if ch == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
            in_quotes = !in_quotes;
        } else if !in_quotes {
            if ch == b'#' {
                return &line[..i];
            }
            if ch == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                return &line[..i];
            }
        }
        i += 1;
    }
    line
}

pub fn parse_profile_sii(text: &str) -> ParsedProfileSii {
    let mut profile_name = String::new();
    let mut company_name = String::new();
    let mut cached_distance = 0u64;
    let mut indexed_mods: Vec<(usize, ProfileActiveMod)> = Vec::new();

    for raw_line in text.lines() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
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

    indexed_mods.sort_by_key(|(idx, _)| *idx);
    let active_mods = indexed_mods.into_iter().rev().map(|(_, m)| m).collect();

    ParsedProfileSii {
        profile_name,
        company_name,
        cached_distance,
        active_mods,
    }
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
            let t = l.trim();
            t.starts_with("active_mods:")
                && t["active_mods:".len()..]
                    .trim()
                    .chars()
                    .all(|c| c.is_ascii_digit())
                && !t["active_mods:".len()..].trim().is_empty()
        })
        .ok_or_else(|| "Could not find `active_mods: <count>` line in profile.sii".to_string())?;

    let indent_len = lines[count_idx]
        .chars()
        .take_while(|c| c.is_whitespace())
        .count();
    let indent = &lines[count_idx][..indent_len];

    let mut end_idx = count_idx + 1;
    let mut brace_depth: i32 = 1;
    while end_idx < lines.len() {
        let t = lines[end_idx].trim();
        let no_comment = strip_line_comment(t).trim();
        if no_comment.contains('{') {
            brace_depth += no_comment.matches('{').count() as i32;
        }
        if no_comment.contains('}') {
            brace_depth -= no_comment.matches('}').count() as i32;
            if brace_depth <= 0 {
                break;
            }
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

        if line.starts_with("package_version_info") && line.contains(':') {
            let mut entry = VersionPackageEntry {
                package_name: String::new(),
                compatible_versions: Vec::new(),
            };
            if let Some((_, after_brace)) = line.split_once('{') {
                let closed = after_brace.trim_end().ends_with('}');
                let inner = if closed {
                    after_brace.trim_end().trim_end_matches('}').trim()
                } else {
                    after_brace.trim()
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
    // Handle both single-line and multi-line key: "value" pairs
    for part in inner.split("package_name:") {
        let _ = part;
    }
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
        if let Some(end_q) = after_open.find('"') {
            return (after_open[..end_q].to_string(), &after_open[end_q + 1..]);
        }
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (trimmed[..idx].to_string(), &trimmed[idx..]),
        None => (trimmed.to_string(), ""),
    }
}

pub fn select_workshop_version_entry<'a>(
    entries: &'a [VersionPackageEntry],
    target_ets2_version: Option<&str>,
) -> Option<&'a VersionPackageEntry> {
    if entries.is_empty() {
        return None;
    }
    if let Some(ver) = target_ets2_version {
        let parts: Vec<&str> = ver.split('.').collect();
        let major_minor = if parts.len() >= 2 {
            format!("{}.{}", parts[0], parts[1])
        } else {
            ver.to_string()
        };
        if let Some(exact) = entries.iter().find(|e| {
            e.compatible_versions
                .iter()
                .any(|v| v.starts_with(&major_minor))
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
}
