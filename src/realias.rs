//! `realias`: change a dependency's alias in one pack, and every reference to it.
//!
//! Files are edited as text, so comments and layout stay. Each edited YAML file is then parsed
//! and compared with the expected result; if they differ, or the old alias is still referenced,
//! nothing is written.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use regex::Regex;
use serde_yaml_ng::Value;

use crate::catalogue::is_identifier;
use crate::layout::{MANIFEST, MANIFEST_MISNAMED, SEP};

/// Can a name continue through `c`? An alias occurrence after one is part of a longer name.
fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

/// `@old/` references and `old__` names (at the start of a name).
fn rewrite_tokens(s: &str, old: &str, new: &str) -> String {
    let mut s = s.replace(&format!("@{old}/"), &format!("@{new}/"));
    let prefix = format!("{old}{SEP}");
    if !is_identifier(new) {
        // `C.vars.new__x` would not parse with a `-` in `new`: use `C.vars['new__x']`.
        let re = Regex::new(&format!(r"C\.vars\.{}([\w$]+)", regex::escape(&prefix)))
            .expect("valid regex");
        s = re
            .replace_all(&s, |c: &regex::Captures| {
                format!("C.vars['{new}{SEP}{}']", &c[1])
            })
            .into_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    for (i, _) in s.match_indices(&prefix) {
        if i < last || s[..i].chars().next_back().is_some_and(name_char) {
            continue;
        }
        out.push_str(&s[last..i]);
        out.push_str(new);
        out.push_str(SEP);
        last = i + prefix.len();
    }
    out.push_str(&s[last..]);
    out
}

/// Does `s` still refer to alias `old`?
fn refers_to(s: &str, old: &str) -> bool {
    rewrite_tokens(s, old, "x") != s
}

/// Rewrites references to alias `old` in raw file text: `@old/` refs, `old__` names and
/// `from: old` (the `@include` placeholder).
pub fn rewrite_text(text: &str, old: &str, new: &str) -> String {
    let s = rewrite_tokens(text, old, new);
    let from = Regex::new(&format!(
        r#"(?m)(\bfrom:[ \t]*)(['"]?){}(['"]?)([ \t]*(?:[,}}#]|$))"#,
        regex::escape(old)
    ))
    .expect("valid regex");
    from.replace_all(&s, |c: &regex::Captures| {
        if c[2] == c[3] {
            format!("{}{}{new}{}{}", &c[1], &c[2], &c[3], &c[4])
        } else {
            c[0].to_owned()
        }
    })
    .into_owned()
}

/// The parsed document `realias` should produce from `v`.
fn expected(v: &Value, old: &str, new: &str) -> Value {
    let mut v = map_strings(v, &|s| rewrite_tokens(s, old, new));
    if let Some(funcs) = v.get_mut("functions").and_then(Value::as_sequence_mut) {
        for f in funcs {
            if f.get("id").and_then(Value::as_str) != Some("@include") {
                continue;
            }
            if let Some(from) = f.get_mut("conf").and_then(|c| c.get_mut("from"))
                && from.as_str() == Some(old)
            {
                *from = Value::String(new.to_owned());
            }
        }
    }
    v
}

fn map_strings(v: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match v {
        Value::String(s) => Value::String(f(s)),
        Value::Sequence(q) => Value::Sequence(q.iter().map(|i| map_strings(i, f)).collect()),
        Value::Mapping(m) => Value::Mapping(
            m.iter()
                .map(|(k, i)| (map_strings(k, f), map_strings(i, f)))
                .collect(),
        ),
        Value::Tagged(t) => {
            let mut t = (**t).clone();
            t.value = map_strings(&t.value, f);
            Value::Tagged(Box::new(t))
        }
        other => other.clone(),
    }
}

/// Is `include from: old` still in the parsed document?
fn includes_from(v: &Value, old: &str) -> bool {
    v.get("functions")
        .and_then(Value::as_sequence)
        .is_some_and(|fs| {
            fs.iter().any(|f| {
                f.get("id").and_then(Value::as_str) == Some("@include")
                    && f.get("conf")
                        .and_then(|c| c.get("from"))
                        .and_then(Value::as_str)
                        == Some(old)
            })
        })
}

fn any_string(v: &Value, p: &dyn Fn(&str) -> bool) -> bool {
    match v {
        Value::String(s) => p(s),
        Value::Sequence(q) => q.iter().any(|i| any_string(i, p)),
        Value::Mapping(m) => m.iter().any(|(k, i)| any_string(k, p) || any_string(i, p)),
        Value::Tagged(t) => any_string(&t.value, p),
        _ => false,
    }
}

/// Every file under `dir`, as (path relative to `dir` with `/`, full path). Skips dot entries.
fn files(dir: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> anyhow::Result<()> {
        for e in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
            let path = e?.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'))
            {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out)?;
            } else {
                let rel = path.strip_prefix(root).expect("under root");
                let rel = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel, path));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// The new text of one pack file, `None` if it does not change. Errors name the file.
fn plan_file(rel: &str, text: &str, old: &str, new: &str) -> anyhow::Result<Option<String>> {
    let out = rewrite_text(text, old, new);
    let yaml = rel.ends_with(".yml") || rel.ends_with(".yaml");
    let by_hand = || format!("{rel}: cannot change every reference to {old}; change it by hand");
    if yaml {
        let parse = |t: &str| serde_yaml_ng::from_str::<Value>(t);
        if let Ok(before) = parse(text) {
            let after = parse(&out).map_err(|_| anyhow::anyhow!(by_hand()))?;
            if after != expected(&before, old, new)
                || includes_from(&after, old)
                || any_string(&after, &|s| refers_to(s, old))
            {
                bail!(by_hand());
            }
        }
    } else if refers_to(&out, old) {
        bail!(by_hand());
    }
    Ok((out != text).then_some(out))
}

/// Writes every (path, text); on failure puts back what was written before it.
fn write_all(writes: &[(PathBuf, String, String)]) -> anyhow::Result<()> {
    for (i, (path, _, new)) in writes.iter().enumerate() {
        if let Err(e) = std::fs::write(path, new) {
            for (p, old, _) in &writes[..i] {
                let _ = std::fs::write(p, old);
            }
            return Err(e).with_context(|| format!("writing {}", path.display()));
        }
    }
    Ok(())
}

/// Renames the `old` dependency of the pack at `src` to `new`, and every reference to it in the
/// pack. Writes nothing on error. Returns the lines to print.
pub fn realias(src: &Path, pack: &str, old: &str, new: &str) -> anyhow::Result<Vec<String>> {
    if src.join(MANIFEST_MISNAMED).exists() {
        bail!("rename {MANIFEST_MISNAMED} to {MANIFEST} first");
    }
    let manifest = src.join(MANIFEST);
    let text = match std::fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("{pack} has no {MANIFEST}"),
        Err(e) => return Err(e).with_context(|| format!("reading {}", manifest.display())),
    };
    let new_manifest =
        crate::manifest_edit::rename_dep(&text, old, new).map_err(anyhow::Error::msg)?;

    let mut writes = Vec::new();
    let mut changed = Vec::new();
    for (rel, path) in files(src)? {
        if rel == MANIFEST {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue; // not text
        };
        if let Some(out) = plan_file(&rel, &text, old, new)? {
            changed.push(rel);
            writes.push((path, text, out));
        }
    }
    writes.push((manifest, text, new_manifest));
    write_all(&writes)?;

    let mut lines = vec![format!("realiased {old} to {new} in {pack}")];
    lines.extend(changed.into_iter().map(|r| format!("  changed {r}")));
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_refs_and_prefixed_names() {
        let t = "processor: \"@my-leaf/normalize\"\nfile: '@my-leaf/hosts.csv'\nvalue: \"C.vars['my-leaf__env_tag']\"\n";
        assert_eq!(
            rewrite_text(t, "my-leaf", "my_leaf"),
            "processor: \"@my_leaf/normalize\"\nfile: '@my_leaf/hosts.csv'\nvalue: \"C.vars['my_leaf__env_tag']\"\n"
        );
    }

    #[test]
    fn rewrites_include_from_in_block_and_flow_style() {
        let t = "- id: \"@include\"\n  conf:\n    from: my-leaf # dep\n    pipeline: tag\n- {id: \"@include\", conf: {from: 'my-leaf', pipeline: tag}}\n";
        assert_eq!(
            rewrite_text(t, "my-leaf", "my_leaf"),
            "- id: \"@include\"\n  conf:\n    from: my_leaf # dep\n    pipeline: tag\n- {id: \"@include\", conf: {from: 'my_leaf', pipeline: tag}}\n"
        );
    }

    #[test]
    fn leaves_longer_names_alone() {
        let t = "a: other_leaf__x my-leafy__x @my-leafy/x\nfrom: my-leafy\n";
        assert_eq!(rewrite_text(t, "leaf", "l2"), t);
        assert_eq!(rewrite_text(t, "my-leaf", "my_leaf"), t);
    }

    #[test]
    fn dotted_var_becomes_bracketed_for_a_dashed_alias() {
        assert_eq!(
            rewrite_text("C.vars.my_leaf__env_tag == 1", "my_leaf", "my-leaf"),
            "C.vars['my-leaf__env_tag'] == 1"
        );
    }
}
