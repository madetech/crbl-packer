//! Text-level edits to `crbl-packer.yml` that keep comments and layout.

use std::path::Path;

use crate::diag::Diagnostics;
use crate::manifest::{DepSource, Manifest, parse_manifest};

#[derive(Debug, PartialEq)]
pub enum Upsert {
    /// There was no manifest; a new one was written.
    Created,
    /// The alias was not in the manifest.
    Added,
    /// The alias's entry was replaced.
    Replaced { was_path: bool },
}

fn entry(alias: &str, url: &str, sha256: &str, indent: &str, child: &str) -> Vec<String> {
    vec![
        format!("{indent}{alias}:"),
        format!("{indent}{child}url: {url}"),
        format!("{indent}{child}sha256: {sha256}"),
    ]
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim_start();
    t.is_empty() || t.starts_with('#')
}

/// `name` if `line` (already de-indented) is a plain `name:` mapping key.
fn plain_key(line: &str) -> Option<&str> {
    let (k, rest) = line.split_once(':')?;
    let plain = !k.is_empty()
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    (plain && (rest.is_empty() || rest.starts_with([' ', '\t']))).then_some(k)
}

fn parse(text: &str) -> Result<Manifest, String> {
    let mut d = Diagnostics::default();
    parse_manifest(text.as_bytes(), Path::new("."), &mut d).ok_or_else(|| {
        let why: Vec<String> = d.items.iter().map(|i| i.message.clone()).collect();
        why.join("; ")
    })
}

/// Adds or replaces `alias` as a `url` + `sha256` dependency in the manifest text
/// `existing` (`None`: no manifest yet). Everything else in the text is kept.
pub fn upsert_url_dep(
    existing: Option<&str>,
    alias: &str,
    url: &str,
    sha256: &str,
) -> Result<(String, Upsert), String> {
    let Some(text) = existing else {
        let mut lines = vec!["deps:".to_owned()];
        lines.extend(entry(alias, url, sha256, "  ", "  "));
        return Ok((lines.join("\n") + "\n", Upsert::Created));
    };
    let by_hand = || {
        format!(
            "add this to crbl-packer.yml by hand:\ndeps:\n{}",
            entry(alias, url, sha256, "  ", "  ").join("\n")
        )
    };
    let before =
        parse(text).map_err(|why| format!("crbl-packer.yml is invalid ({why}); fix it first"))?;
    let crlf = text.contains("\r\n");
    let norm = text.replace("\r\n", "\n");
    let mut lines: Vec<String> = norm.lines().map(str::to_owned).collect();

    let upsert = match lines.iter().position(|l| l.starts_with("deps:")) {
        None => {
            lines.push("deps:".to_owned());
            lines.extend(entry(alias, url, sha256, "  ", "  "));
            Upsert::Added
        }
        Some(d) => {
            let rest = lines[d]["deps:".len()..].trim();
            if !rest.is_empty() && !rest.starts_with('#') {
                return Err(format!("`deps:` is not a block mapping; {}", by_hand()));
            }
            // The section runs to the next column-0 line that is not blank or a comment.
            let end = (d + 1..lines.len())
                .find(|&i| !is_blank_or_comment(&lines[i]) && indent_of(&lines[i]).is_empty())
                .unwrap_or(lines.len());
            let body: Vec<usize> = (d + 1..end)
                .filter(|&i| !is_blank_or_comment(&lines[i]))
                .collect();
            let indent = body
                .first()
                .map_or("  ".to_owned(), |&i| indent_of(&lines[i]).to_owned());
            if indent.contains('\t') {
                return Err(format!("tabs in `deps:`; {}", by_hand()));
            }
            // (key, first line, last non-blank line) for each entry.
            let mut entries: Vec<(String, usize, usize)> = Vec::new();
            let mut child = None;
            for &i in &body {
                let ind = indent_of(&lines[i]);
                if ind.len() > indent.len() {
                    if let Some(e) = entries.last_mut() {
                        e.2 = i;
                    }
                    child.get_or_insert_with(|| " ".repeat(ind.len() - indent.len()));
                    continue;
                }
                let key = (ind == indent)
                    .then(|| plain_key(&lines[i][ind.len()..]))
                    .flatten()
                    .ok_or_else(|| format!("cannot edit line `{}`; {}", lines[i], by_hand()))?;
                entries.push((key.to_owned(), i, i));
            }
            let child = child.unwrap_or_else(|| "  ".to_owned());
            let new = entry(alias, url, sha256, &indent, &child);
            match entries.iter().find(|e| e.0 == alias) {
                Some(&(_, first, last)) => {
                    lines.splice(first..=last, new);
                    let was_path = before
                        .deps
                        .iter()
                        .any(|x| x.alias == alias && matches!(x.source, DepSource::Path(_)));
                    Upsert::Replaced { was_path }
                }
                None => {
                    let at = entries.last().map_or(d, |e| e.2) + 1;
                    lines.splice(at..at, new);
                    Upsert::Added
                }
            }
        }
    };

    let mut out = lines.join("\n") + "\n";
    let after = parse(&out)
        .map_err(|why| format!("edit produced an invalid manifest ({why}); {}", by_hand()))?;
    let want = DepSource::Url {
        url: url.to_owned(),
        sha256: sha256.to_ascii_lowercase(),
    };
    let others = |m: &Manifest| -> Vec<(String, DepSource)> {
        m.deps
            .iter()
            .filter(|x| x.alias != alias)
            .map(|x| (x.alias.clone(), x.source.clone()))
            .collect()
    };
    let got = after
        .deps
        .iter()
        .find(|x| x.alias == alias)
        .map(|x| &x.source);
    if got != Some(&want) || others(&after) != others(&before) {
        return Err(format!(
            "edit did not produce the expected manifest; {}",
            by_hand()
        ));
    }
    if crlf {
        out = out.replace('\n', "\r\n");
    }
    Ok((out, upsert))
}

/// Removes the `alias` dependency from the manifest text `text`. Everything else is kept;
/// removing the last entry leaves `deps: {}`.
pub fn remove_dep(text: &str, alias: &str) -> Result<String, String> {
    let by_hand = || format!("remove `{alias}` from crbl-packer.yml by hand");
    let before =
        parse(text).map_err(|why| format!("crbl-packer.yml is invalid ({why}); fix it first"))?;
    let unknown = || format!("no dependency named {alias}");
    let crlf = text.contains("\r\n");
    let norm = text.replace("\r\n", "\n");
    let mut lines: Vec<String> = norm.lines().map(str::to_owned).collect();
    let d = lines
        .iter()
        .position(|l| l.starts_with("deps:"))
        .ok_or_else(unknown)?;
    let rest = lines[d]["deps:".len()..].trim();
    if !rest.is_empty() && !rest.starts_with('#') {
        return Err(format!("`deps:` is not a block mapping; {}", by_hand()));
    }
    let end = (d + 1..lines.len())
        .find(|&i| !is_blank_or_comment(&lines[i]) && indent_of(&lines[i]).is_empty())
        .unwrap_or(lines.len());
    let body: Vec<usize> = (d + 1..end)
        .filter(|&i| !is_blank_or_comment(&lines[i]))
        .collect();
    let indent = body
        .first()
        .map_or("  ".to_owned(), |&i| indent_of(&lines[i]).to_owned());
    if indent.contains('\t') {
        return Err(format!("tabs in `deps:`; {}", by_hand()));
    }
    // (key, first line, last non-blank line) for each entry.
    let mut entries: Vec<(String, usize, usize)> = Vec::new();
    for &i in &body {
        let ind = indent_of(&lines[i]);
        if ind.len() > indent.len() {
            if let Some(e) = entries.last_mut() {
                e.2 = i;
            }
            continue;
        }
        let key = (ind == indent)
            .then(|| plain_key(&lines[i][ind.len()..]))
            .flatten()
            .ok_or_else(|| format!("cannot edit line `{}`; {}", lines[i], by_hand()))?;
        entries.push((key.to_owned(), i, i));
    }
    let &(_, first, last) = entries.iter().find(|e| e.0 == alias).ok_or_else(unknown)?;
    let only = entries.len() == 1;
    lines.drain(first..=last);
    if only {
        lines[d] = "deps: {}".to_owned();
    }

    let mut out = lines.join("\n") + "\n";
    let after = parse(&out)
        .map_err(|why| format!("edit produced an invalid manifest ({why}); {}", by_hand()))?;
    let others = |m: &Manifest| -> Vec<(String, DepSource)> {
        m.deps
            .iter()
            .filter(|x| x.alias != alias)
            .map(|x| (x.alias.clone(), x.source.clone()))
            .collect()
    };
    if after.deps.iter().any(|x| x.alias == alias) || others(&after) != others(&before) {
        return Err(format!(
            "edit did not produce the expected manifest; {}",
            by_hand()
        ));
    }
    if crlf {
        out = out.replace('\n', "\r\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://h/x.crbl";

    fn h() -> String {
        "ab".repeat(32)
    }

    fn entry(indent: &str, child: &str) -> String {
        format!(
            "{indent}gh:\n{indent}{child}url: {URL}\n{indent}{child}sha256: {}\n",
            h()
        )
    }

    fn up(existing: Option<&str>) -> Result<(String, Upsert), String> {
        upsert_url_dep(existing, "gh", URL, &h())
    }

    #[test]
    fn creates_new_manifest() {
        let (t, u) = up(None).unwrap();
        assert_eq!(t, format!("deps:\n{}", entry("  ", "  ")));
        assert_eq!(u, Upsert::Created);
    }

    #[test]
    fn appends_and_keeps_comments_and_order() {
        let old = "# top\ndeps:\n  zeta: # z\n    path: z\n";
        let (t, u) = up(Some(old)).unwrap();
        assert_eq!(t, format!("{old}{}", entry("  ", "  ")));
        assert_eq!(u, Upsert::Added);
    }

    #[test]
    fn appends_before_trailing_comment() {
        let (t, _) = up(Some("deps:\n  a:\n    path: a\n\n# end\n")).unwrap();
        assert_eq!(
            t,
            format!("deps:\n  a:\n    path: a\n{}\n# end\n", entry("  ", "  "))
        );
    }

    #[test]
    fn replaces_url_entry_in_place() {
        let old = format!(
            "deps:\n  a:\n    path: a\n  gh:\n    # pinned\n    url: https://old/x.crbl\n    sha256: {}\n  z:\n    path: z\n",
            "cd".repeat(32)
        );
        let (t, u) = up(Some(&old)).unwrap();
        assert_eq!(
            t,
            format!(
                "deps:\n  a:\n    path: a\n{}  z:\n    path: z\n",
                entry("  ", "  ")
            )
        );
        assert_eq!(u, Upsert::Replaced { was_path: false });
    }

    #[test]
    fn replaces_path_entry_reports_was_path() {
        let (t, u) = up(Some("deps:\n  gh: {path: ../gh}\n")).unwrap();
        assert_eq!(t, format!("deps:\n{}", entry("  ", "  ")));
        assert_eq!(u, Upsert::Replaced { was_path: true });
    }

    #[test]
    fn respects_four_space_indent() {
        let (t, _) = up(Some("deps:\n    a:\n        path: a\n")).unwrap();
        assert_eq!(
            t,
            format!("deps:\n    a:\n        path: a\n{}", entry("    ", "    "))
        );
    }

    #[test]
    fn adds_deps_section_when_missing() {
        let (t, u) = up(Some("# nothing")).unwrap();
        assert_eq!(t, format!("# nothing\ndeps:\n{}", entry("  ", "  ")));
        assert_eq!(u, Upsert::Added);
    }

    #[test]
    fn refuses_flow_style() {
        for old in ["deps: {a: {path: x}}\n", "deps: {}\n"] {
            let e = up(Some(old)).unwrap_err();
            assert!(e.contains(&format!("url: {URL}")), "{e}");
        }
    }

    #[test]
    fn refuses_invalid_existing() {
        let e = up(Some("deps:\n  a:\n    nope: 1\n")).unwrap_err();
        assert!(e.contains("fix"), "{e}");
    }

    #[test]
    fn refuses_quoted_key() {
        assert!(up(Some("deps:\n  \"a\":\n    path: x\n")).is_err());
    }

    #[test]
    fn keeps_crlf() {
        let (t, _) = up(Some("deps:\r\n  a:\r\n    path: a\r\n")).unwrap();
        assert!(!t.replace("\r\n", "").contains('\n'), "{t:?}");
        assert_eq!(
            t.replace("\r\n", "\n"),
            format!("deps:\n  a:\n    path: a\n{}", entry("  ", "  "))
        );
    }

    fn dep3() -> String {
        format!(
            "# top\ndeps:\n  a:\n    path: ../a\n  # about b\n  b:\n    url: {URL}\n    sha256: {}\n  # about c\n  c:\n    path: ../c\n# end\n",
            h()
        )
    }

    #[test]
    fn remove_middle_entry() {
        let out = remove_dep(&dep3(), "b").unwrap();
        assert_eq!(
            out,
            "# top\ndeps:\n  a:\n    path: ../a\n  # about b\n  # about c\n  c:\n    path: ../c\n# end\n"
        );
    }

    #[test]
    fn remove_first_keeps_comment_above_next() {
        let out = remove_dep(&dep3(), "a").unwrap();
        assert!(
            out.starts_with("# top\ndeps:\n  # about b\n  b:\n"),
            "{out}"
        );
        assert!(!out.contains("../a"));
    }

    #[test]
    fn remove_last_remaining_becomes_empty_map() {
        let out = remove_dep("deps:\n  a:\n    path: ../a\n# end\n", "a").unwrap();
        assert_eq!(out, "deps: {}\n# end\n");
    }

    #[test]
    fn remove_keeps_crlf() {
        let t = "deps:\r\n  a:\r\n    path: ../a\r\n  b:\r\n    path: ../b\r\n";
        assert_eq!(
            remove_dep(t, "a").unwrap(),
            "deps:\r\n  b:\r\n    path: ../b\r\n"
        );
    }

    #[test]
    fn remove_unknown_alias() {
        assert_eq!(
            remove_dep(&dep3(), "zz").unwrap_err(),
            "no dependency named zz"
        );
        assert_eq!(
            remove_dep("# end\n", "zz").unwrap_err(),
            "no dependency named zz"
        );
    }

    #[test]
    fn remove_refuses_flow_style() {
        let err = remove_dep("deps: {a: {path: ../a}}\n", "a").unwrap_err();
        assert!(err.contains("not a block mapping"), "{err}");
    }
}
