//! `crbl-packer upgrade`: move GitHub-release `url` dependencies to the newest release in
//! their tag series.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::diag::Diagnostics;
use crate::github::{self, Release, RepoRef};
use crate::install::{PinCtx, pin_release};
use crate::layout::MANIFEST;
use crate::manifest::{DepSource, parse_manifest};
use crate::workspace::Member;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagVersion {
    pub prefix: String,
    pub nums: Vec<u64>,
    pub pre: Option<String>,
    /// The dotted numeric part, e.g. `0.6.1`.
    pub text: String,
}

/// Splits `alerts-v0.6.1` into series prefix `alerts-` and version `0.6.1`. The optional
/// `v` belongs to the version, so `v1.0.0` has prefix `""`. A version starts at the start
/// of the tag or after `-`/`_`; the rightmost start without a `-<pre>` suffix wins, else
/// the leftmost start.
pub fn split_tag(tag: &str) -> Option<TagVersion> {
    let starts = std::iter::once(0).chain(
        tag.char_indices()
            .filter(|(_, c)| matches!(c, '-' | '_'))
            .map(|(i, _)| i + 1),
    );
    let candidates: Vec<TagVersion> = starts
        .filter_map(|i| {
            let (nums, text, pre) = version_at(&tag[i..])?;
            Some(TagVersion {
                prefix: tag[..i].to_owned(),
                nums,
                pre,
                text,
            })
        })
        .collect();
    let stable = candidates.iter().rposition(|c| c.pre.is_none());
    let pick = stable.unwrap_or(0);
    candidates.into_iter().nth(pick)
}

/// `v?<digits>(.<digits>)*(-<pre>)?` spanning all of `s`.
fn version_at(s: &str) -> Option<(Vec<u64>, String, Option<String>)> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let (numeric, pre) = match s.split_once('-') {
        Some((n, p)) if !p.is_empty() => (n, Some(p.to_owned())),
        Some(_) => return None,
        None => (s, None),
    };
    let nums = numeric
        .split('.')
        .map(|c| {
            if c.is_empty() || !c.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            c.parse::<u64>().ok()
        })
        .collect::<Option<Vec<_>>>()?;
    Some((nums, numeric.to_owned(), pre))
}

/// Numeric compare with missing components as 0.
fn cmp_nums(a: &[u64], b: &[u64]) -> Ordering {
    (0..a.len().max(b.len()))
        .map(|i| {
            let x = a.get(i).copied().unwrap_or(0);
            let y = b.get(i).copied().unwrap_or(0);
            x.cmp(&y)
        })
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// The newest stable release in `current`'s tag series that is strictly newer than it.
pub fn newest_in_series<'a>(current: &TagVersion, releases: &'a [Release]) -> Option<&'a Release> {
    releases
        .iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| Some((r, split_tag(&r.tag)?)))
        .filter(|(_, v)| v.prefix == current.prefix && v.pre.is_none())
        .filter(|(_, v)| match cmp_nums(&v.nums, &current.nums) {
            Ordering::Greater => true,
            Ordering::Equal => current.pre.is_some(),
            Ordering::Less => false,
        })
        .max_by(|(_, a), (_, b)| cmp_nums(&a.nums, &b.nums))
        .map(|(r, _)| r)
}

/// `old_asset` with the single occurrence of the old version text replaced by the new one.
pub fn next_asset_name(old_asset: &str, old: &TagVersion, new: &TagVersion) -> Option<String> {
    (old_asset.matches(&old.text).count() == 1).then(|| old_asset.replace(&old.text, &new.text))
}

/// `/<owner>/<repo>/releases/download/<tag>/<asset>` on github.com (https) or a loopback
/// host (the test seam, same rule as `manifest::url_allowed`).
pub fn parse_release_url(url: &str) -> Option<(RepoRef, String)> {
    let uri: ureq::http::Uri = url.parse().ok()?;
    let ok = match (uri.scheme_str()?, uri.host()?) {
        ("https", "github.com") => true,
        ("http" | "https", h) => matches!(h, "127.0.0.1" | "localhost" | "[::1]" | "::1"),
        _ => false,
    };
    if !ok {
        return None;
    }
    let parts: Vec<&str> = uri.path().strip_prefix('/')?.split('/').collect();
    match parts.as_slice() {
        [owner, repo, "releases", "download", tag, asset]
            if [owner, repo, tag, asset].iter().all(|p| !p.is_empty()) =>
        {
            Some((
                RepoRef {
                    owner: (*owner).into(),
                    repo: (*repo).into(),
                    tag: (*tag).into(),
                },
                (*asset).into(),
            ))
        }
        _ => None,
    }
}

/// Upgrades the `url` dependencies of `packs` (only `alias` if given). Returns the lines
/// to print (`error:` lines belong on stderr) and whether any error occurred.
pub fn upgrade(
    ctx: &PinCtx,
    api: &str,
    token: Option<&str>,
    packs: &[Member],
    alias: Option<&str>,
) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let mut failed = false;
    let mut found = false;
    let mut listings: HashMap<(String, String), Result<Vec<Release>, String>> = HashMap::new();
    for pack in packs {
        let path = pack.dir.join(MANIFEST);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                lines.push(format!("error: {}: reading {MANIFEST}: {e}", pack.name));
                failed = true;
                continue;
            }
        };
        let mut diags = Diagnostics::default();
        let Some(manifest) = parse_manifest(&bytes, &pack.dir, &mut diags) else {
            let why = diags.sorted_lines().into_iter().next().unwrap_or_default();
            lines.push(format!("error: {}: {why}", pack.name));
            failed = true;
            continue;
        };
        for dep in &manifest.deps {
            if alias.is_some_and(|a| a != dep.alias) {
                continue;
            }
            found = true;
            let DepSource::Url { url, .. } = &dep.source else {
                continue;
            };
            let label = format!("{}/{}", pack.name, dep.alias);
            let out = upgrade_dep(
                ctx,
                api,
                token,
                pack,
                &dep.alias,
                url,
                &label,
                &mut listings,
            );
            match out {
                Ok(mut l) => lines.append(&mut l),
                Err(e) => {
                    lines.push(format!("error: {label}: {e}"));
                    failed = true;
                }
            }
        }
    }
    if let Some(a) = alias
        && !found
        && !failed
    {
        lines.push(format!("error: no pack has a dependency named {a}"));
        failed = true;
    }
    (lines, failed)
}

#[allow(clippy::too_many_arguments)]
fn upgrade_dep(
    ctx: &PinCtx,
    api: &str,
    token: Option<&str>,
    pack: &Member,
    alias: &str,
    url: &str,
    label: &str,
    listings: &mut HashMap<(String, String), Result<Vec<Release>, String>>,
) -> Result<Vec<String>, String> {
    let Some((repo, old_asset)) = parse_release_url(url) else {
        return Ok(vec![format!(
            "note: {label} is not a GitHub release, skipped"
        )]);
    };
    let Some(current) = split_tag(&repo.tag) else {
        return Ok(vec![format!(
            "note: {label}: tag {} has no version, skipped",
            repo.tag
        )]);
    };
    let releases = listings
        .entry((repo.owner.clone(), repo.repo.clone()))
        .or_insert_with(|| github::list_releases(&ctx.agent, api, &repo.owner, &repo.repo, token))
        .as_ref()
        .map_err(Clone::clone)?;
    let Some(newest) = newest_in_series(&current, releases) else {
        return Ok(vec![format!("{label}: up to date ({})", repo.tag)]);
    };
    let new = split_tag(&newest.tag).ok_or("release tag lost its version")?;
    let wanted = next_asset_name(&old_asset, &current, &new)
        .filter(|n| newest.assets.iter().any(|a| &a.name == n));
    let crbls: Vec<&str> = newest
        .assets
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| n.ends_with(".crbl"))
        .collect();
    if wanted.is_none() && crbls.len() > 1 {
        return Err(format!(
            "release {} has several .crbl assets ({}); pin one with: crbl-packer add {alias} {}/{}@{} --pack {} --asset <name>",
            newest.tag,
            crbls.join(", "),
            repo.owner,
            repo.repo,
            newest.tag,
            pack.name
        ));
    }
    let new_repo = RepoRef {
        tag: newest.tag.clone(),
        ..repo.clone()
    };
    let mut lines = pin_release(ctx, &pack.dir, alias, &new_repo, newest, wanted.as_deref())
        .map_err(|e| format!("{e:#}"))?;
    lines.retain(|l| l.starts_with("note:"));
    lines.push(format!("upgraded {label}: {} -> {}", repo.tag, newest.tag));
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tv(tag: &str) -> TagVersion {
        split_tag(tag).unwrap()
    }

    fn rel(tag: &str, draft: bool, prerelease: bool) -> Release {
        Release {
            tag: tag.into(),
            draft,
            prerelease,
            assets: vec![],
        }
    }

    #[test]
    fn split_tag_forms() {
        let t = tv("v1.0.0");
        assert_eq!(
            (
                t.prefix.as_str(),
                t.nums.clone(),
                t.pre.clone(),
                t.text.as_str()
            ),
            ("", vec![1, 0, 0], None, "1.0.0")
        );
        let t = tv("alerts-v0.6.1");
        assert_eq!(
            (
                t.prefix.as_str(),
                t.nums.clone(),
                t.pre.clone(),
                t.text.as_str()
            ),
            ("alerts-", vec![0, 6, 1], None, "0.6.1")
        );
        let t = tv("v1.0.0-rc.1");
        assert_eq!(t.pre.as_deref(), Some("rc.1"));
        assert_eq!(t.nums, vec![1, 0, 0]);
        assert_eq!(tv("1.2").prefix, "");
        assert_eq!(tv("1.2").nums, vec![1, 2]);
        assert_eq!(split_tag("latest"), None);
        assert_eq!(split_tag("t"), None);
    }

    #[test]
    fn split_tag_digit_in_prefix() {
        let cases: [(&str, &str, Vec<u64>, Option<&str>); 6] = [
            ("pack2-v1.0.0", "pack2-", vec![1, 0, 0], None),
            ("s3-v1.2.0", "s3-", vec![1, 2, 0], None),
            ("ocsf-1.1-v0.2.0", "ocsf-1.1-", vec![0, 2, 0], None),
            ("2024-release-v1.0.0", "2024-release-", vec![1, 0, 0], None),
            ("alerts-v0.6.1-rc.1", "alerts-", vec![0, 6, 1], Some("rc.1")),
            ("v1.0.0-rc.1", "", vec![1, 0, 0], Some("rc.1")),
        ];
        for (tag, prefix, nums, pre) in cases {
            let t = tv(tag);
            assert_eq!(
                (t.prefix.as_str(), t.nums.clone(), t.pre.as_deref()),
                (prefix, nums, pre),
                "{tag}"
            );
        }
    }

    #[test]
    fn newest_with_digit_in_prefix() {
        let rels = vec![
            rel("pack3-v9.0.0", false, false),
            rel("pack2-v1.1.0", false, false),
        ];
        assert_eq!(
            newest_in_series(&tv("pack2-v1.0.0"), &rels).unwrap().tag,
            "pack2-v1.1.0"
        );
    }

    #[test]
    fn newest_stays_in_series() {
        let rels = vec![
            rel("v9.0.0", false, false),
            rel("alerts-v0.6.1", false, false),
            rel("alerts-v0.7.0", false, false),
            rel("alerts-v0.8.0", true, false),
            rel("alerts-v0.9.0", false, true),
            rel("alerts-v1.0.0-rc.1", false, false),
        ];
        let got = newest_in_series(&tv("alerts-v0.6.1"), &rels).unwrap();
        assert_eq!(got.tag, "alerts-v0.7.0");
    }

    #[test]
    fn newest_rc_to_final_and_equal() {
        let rels = vec![
            rel("v1.0.0", false, false),
            rel("v1.0.0-rc.1", false, false),
        ];
        assert_eq!(
            newest_in_series(&tv("v1.0.0-rc.1"), &rels).unwrap().tag,
            "v1.0.0"
        );
        assert!(newest_in_series(&tv("v1.0.0"), &rels).is_none());
    }

    #[test]
    fn newest_missing_components_are_zero() {
        let rels = vec![rel("v1.0", false, false)];
        assert!(newest_in_series(&tv("v1.0.0"), &rels).is_none());
        let rels = vec![rel("v1.0.1", false, false)];
        assert!(newest_in_series(&tv("v1.0"), &rels).is_some());
    }

    #[test]
    fn next_asset_replaces_version() {
        assert_eq!(
            next_asset_name(
                "cc-jamf-protect-alerts-ocsf-0.6.1.crbl",
                &tv("alerts-v0.6.1"),
                &tv("alerts-v0.7.0")
            )
            .as_deref(),
            Some("cc-jamf-protect-alerts-ocsf-0.7.0.crbl")
        );
        assert_eq!(
            next_asset_name("p.crbl", &tv("v1.0.0"), &tv("v1.1.0")),
            None
        );
    }

    #[test]
    fn release_url_forms() {
        let (r, asset) = parse_release_url(
            "https://github.com/o/r/releases/download/alerts-v0.6.1/a-0.6.1.crbl",
        )
        .unwrap();
        assert_eq!(
            (
                r.owner.as_str(),
                r.repo.as_str(),
                r.tag.as_str(),
                asset.as_str()
            ),
            ("o", "r", "alerts-v0.6.1", "a-0.6.1.crbl")
        );
        assert!(parse_release_url("http://github.com/o/r/releases/download/t/a.crbl").is_none());
        assert!(parse_release_url("https://example.com/o/r/releases/download/t/a.crbl").is_none());
        assert!(parse_release_url("https://github.com/o/r/archive/t/a.crbl").is_none());
        assert!(parse_release_url("https://github.com/o/r/releases/download/t").is_none());
        let (r, _) =
            parse_release_url("http://127.0.0.1:8080/o/r/releases/download/t/a.crbl").unwrap();
        assert_eq!(r.tag, "t");
    }
}
