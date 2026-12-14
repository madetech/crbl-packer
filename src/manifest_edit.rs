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

/// Facts about the `deps:` block mapping that starts at line `d`.
struct Section {
    indent: String,
    /// Extra indent of the first nested line, if any entry has children.
    child: Option<String>,
    /// (key, first line, last non-blank line) for each entry.
    entries: Vec<(String, usize, usize)>,
    /// `deps: {}`: what follows the `{}` on that line (blank or a comment).
    empty_flow: Option<String>,
}

/// What follows `deps:` (and `{}` if `flow`): "" or a comment with its leading space;
/// `None` if anything else follows.
fn deps_comment(line: &str, flow: bool) -> Option<&str> {
    let rest = &line["deps:".len()..];
    let rest = if flow {
        rest.trim_start().strip_prefix("{}")?
    } else {
        rest
    };
    let t = rest.trim();
    (t.is_empty() || (t.starts_with('#') && rest.starts_with([' ', '\t'])))
        .then_some(rest.trim_end())
}

/// Scans the `deps:` section at `lines[d]`, refusing what cannot be edited at text level.
fn scan_deps(lines: &[String], d: usize, by_hand: &dyn Fn() -> String) -> Result<Section, String> {
    let empty_flow = deps_comment(&lines[d], true).map(str::to_owned);
    let rest = lines[d]["deps:".len()..].trim();
    if empty_flow.is_none() && !rest.is_empty() && !rest.starts_with('#') {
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
    if empty_flow.is_some() && !entries.is_empty() {
        return Err(format!("`deps:` is not a block mapping; {}", by_hand()));
    }
    Ok(Section {
        indent,
        child,
        entries,
        empty_flow,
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
            let Section {
                indent,
                child,
                entries,
                empty_flow,
            } = scan_deps(&lines, d, &by_hand)?;
            if let Some(comment) = empty_flow {
                lines[d] = format!("deps:{comment}");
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
/// removing the last entry leaves `deps: {}` (keeping a comment on the `deps:` line).
pub fn remove_dep(text: &str, alias: &str) -> Result<String, String> {
    let by_hand = || format!("remove `{alias}` from crbl-packer.yml by hand");
    let before =
        parse(text).map_err(|why| format!("crbl-packer.yml is invalid ({why}); fix it first"))?;
    let unknown = || format!("no dependency named {alias}");
    if !before.deps.iter().any(|x| x.alias == alias) {
        return Err(unknown());
    }
    let crlf = text.contains("\r\n");
    let norm = text.replace("\r\n", "\n");
    let mut lines: Vec<String> = norm.lines().map(str::to_owned).collect();
    let d = lines
        .iter()
        .position(|l| l.starts_with("deps:"))
        .ok_or_else(unknown)?;
    let entries = scan_deps(&lines, d, &by_hand)?.entries;
    let &(_, first, last) = entries.iter().find(|e| e.0 == alias).ok_or_else(unknown)?;
    let only = entries.len() == 1;
    lines.drain(first..=last);
    if only {
        let comment = deps_comment(&lines[d], false).unwrap_or_default();
        lines[d] = format!("deps: {{}}{comment}");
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

type Deps = Vec<(String, DepSource)>;

/// Applies `edit` to the lines of the `alias` entry (first line, last line) and checks that the
/// parsed result is `expect(before)`. Keeps CRLF line ends.
fn edit_entry(
    text: &str,
    alias: &str,
    by_hand: &dyn Fn() -> String,
    edit: &dyn Fn(&mut [String]) -> Result<(), String>,
    expect: &dyn Fn(Deps) -> Deps,
) -> Result<String, String> {
    let before =
        parse(text).map_err(|why| format!("crbl-packer.yml is invalid ({why}); fix it first"))?;
    let unknown = || format!("no dependency named {alias}");
    if !before.deps.iter().any(|x| x.alias == alias) {
        return Err(unknown());
    }
    let crlf = text.contains("\r\n");
    let norm = text.replace("\r\n", "\n");
    let mut lines: Vec<String> = norm.lines().map(str::to_owned).collect();
    let d = lines
        .iter()
        .position(|l| l.starts_with("deps:"))
        .ok_or_else(unknown)?;
    let entries = scan_deps(&lines, d, by_hand)?.entries;
    let &(_, first, last) = entries.iter().find(|e| e.0 == alias).ok_or_else(unknown)?;
    edit(&mut lines[first..=last])?;

    let mut out = lines.join("\n") + "\n";
    let after = parse(&out)
        .map_err(|why| format!("edit produced an invalid manifest ({why}); {}", by_hand()))?;
    let pairs = |m: Manifest| -> Deps {
        let mut v: Deps = m.deps.into_iter().map(|x| (x.alias, x.source)).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    let mut want = expect(pairs(before));
    want.sort_by(|a, b| a.0.cmp(&b.0));
    if pairs(after) != want {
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

/// Changes the key of the `old` dependency to `new`. Everything else is kept.
pub fn rename_dep(text: &str, old: &str, new: &str) -> Result<String, String> {
    if !crate::manifest::valid_alias(new) {
        return Err(format!("invalid alias {new:?}"));
    }
    let taken = parse(text).is_ok_and(|m| m.deps.iter().any(|x| x.alias == new));
    if taken {
        return Err(format!(
            "a dependency named {new} is already in crbl-packer.yml"
        ));
    }
    let by_hand = || format!("rename `{old}` in crbl-packer.yml by hand");
    edit_entry(
        text,
        old,
        &by_hand,
        &|lines| {
            let line = &mut lines[0];
            let ind = indent_of(line).len();
            // scan_deps checked that the entry starts with the plain key `old:`.
            line.replace_range(ind..ind + old.len(), new);
            Ok(())
        },
        &|deps| {
            deps.into_iter()
                .map(|(a, s)| (if a == old { new.to_owned() } else { a }, s))
                .collect()
        },
    )
}

/// Changes the `path` of the `alias` dependency to `path`, keeping quotes and comments.
pub fn set_dep_path(text: &str, alias: &str, path: &str) -> Result<String, String> {
    let by_hand = || format!("change the path of `{alias}` in crbl-packer.yml by hand");
    edit_entry(
        text,
        alias,
        &by_hand,
        &|lines| {
            let i = lines
                .iter()
                .position(|l| l.trim_start().starts_with("path:"))
                .ok_or_else(by_hand)?;
            let line = &lines[i];
            let start = line.find("path:").expect("found above") + "path:".len();
            let rest = &line[start..];
            let value_at = start + (rest.len() - rest.trim_start().len());
            let value = &line[value_at..];
            let (open, body_end) = match value.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let close = value[1..].find(q).ok_or_else(by_hand)? + 1;
                    (1, close)
                }
                _ => {
                    let end = value.find(" #").unwrap_or(value.trim_end().len());
                    (0, end)
                }
            };
            let mut l = line.clone();
            l.replace_range(value_at + open..value_at + body_end, path);
            lines[i] = l;
            Ok(())
        },
        &|deps| {
            deps.into_iter()
                .map(|(a, s)| {
                    if a == alias {
                        (a, DepSource::Path(std::path::Path::new(".").join(path)))
                    } else {
                        (a, s)
                    }
                })
                .collect()
        },
    )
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
        let e = up(Some("deps: {a: {path: x}}\n")).unwrap_err();
        assert!(e.contains(&format!("url: {URL}")), "{e}");
    }

    #[test]
    fn adds_to_empty_flow_map() {
        let (t, u) = up(Some("# top\ndeps: {}\n# end\n")).unwrap();
        assert_eq!(t, format!("# top\ndeps:\n{}# end\n", entry("  ", "  ")));
        assert_eq!(u, Upsert::Added);
    }

    #[test]
    fn adds_to_empty_flow_map_keeping_comment() {
        let (t, _) = up(Some("deps: {}  # note\n")).unwrap();
        assert_eq!(t, format!("deps:  # note\n{}", entry("  ", "  ")));
    }

    #[test]
    fn remove_last_then_add_again() {
        let empty = remove_dep("deps:\n  a:\n    path: ../a\n", "a").unwrap();
        let (t, _) = up(Some(&empty)).unwrap();
        assert_eq!(t, format!("deps:\n{}", entry("  ", "  ")));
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
    fn remove_from_empty_flow_map_is_unknown() {
        assert_eq!(
            remove_dep("deps: {}\n", "a").unwrap_err(),
            "no dependency named a"
        );
        assert_eq!(
            remove_dep("deps: {a: {path: ../a}}\n", "zz").unwrap_err(),
            "no dependency named zz"
        );
    }

    #[test]
    fn remove_last_keeps_comment_on_deps_line() {
        let out = remove_dep("deps: # note\n  a:\n    path: ../a\n", "a").unwrap();
        assert_eq!(out, "deps: {} # note\n");
    }

    #[test]
    fn remove_refuses_flow_style() {
        let err = remove_dep("deps: {a: {path: ../a}}\n", "a").unwrap_err();
        assert!(err.contains("not a block mapping"), "{err}");
    }

    #[test]
    fn rename_dep_changes_only_the_key() {
        let old = "# top\ndeps:\n  common: # shared\n    path: ../common\n  github-ocsf:\n    url: https://h/x.crbl\n    sha256: aa\n";
        let want = "# top\ndeps:\n  common: # shared\n    path: ../common\n  github_ocsf:\n    url: https://h/x.crbl\n    sha256: aa\n";
        // sha256 is not checked by the text-level editor's parse; use a valid one.
        let old = old.replace("aa", &h());
        let want = want.replace("aa", &h());
        assert_eq!(
            rename_dep(&old, "github-ocsf", "github_ocsf").unwrap(),
            want
        );
    }

    #[test]
    fn rename_dep_keeps_comment_on_key_line() {
        let t = "deps:\n  a: # note\n    path: x\n";
        assert_eq!(
            rename_dep(t, "a", "b").unwrap(),
            "deps:\n  b: # note\n    path: x\n"
        );
    }

    #[test]
    fn rename_dep_refuses_unknown_taken_and_invalid() {
        let t = "deps:\n  a:\n    path: x\n  b:\n    path: y\n";
        assert!(
            rename_dep(t, "zz", "c")
                .unwrap_err()
                .contains("no dependency named zz")
        );
        assert!(rename_dep(t, "a", "b").unwrap_err().contains("already"));
        assert!(
            rename_dep(t, "a", "Bad")
                .unwrap_err()
                .contains("invalid alias")
        );
    }

    #[test]
    fn set_dep_path_changes_only_the_path() {
        let t = "deps:\n  a: # note\n    path: ../old-pack # sibling\n  b:\n    path: ../other\n";
        assert_eq!(
            set_dep_path(t, "a", "../new_pack").unwrap(),
            "deps:\n  a: # note\n    path: ../new_pack # sibling\n  b:\n    path: ../other\n"
        );
    }

    #[test]
    fn set_dep_path_handles_quoted_values() {
        let t = "deps:\n  a:\n    path: \"../old\"\n";
        assert_eq!(
            set_dep_path(t, "a", "../new").unwrap(),
            "deps:\n  a:\n    path: \"../new\"\n"
        );
    }
}
