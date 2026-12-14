//! GitHub release lookup for `crbl-packer install`.

use serde::Deserialize;

use crate::fetch;
use crate::manifest::valid_sha256;

/// Overrides the GitHub API base URL (for tests).
pub const API_ENV: &str = "CRBL_PACKER_GITHUB_API";
pub const DEFAULT_API: &str = "https://api.github.com";

/// `owner/repo@tag`.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoRef {
    pub owner: String,
    pub repo: String,
    pub tag: String,
}

impl std::fmt::Display for RepoRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}@{}", self.owner, self.repo, self.tag)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub name: String,
    /// `browser_download_url`.
    pub url: String,
    /// Lowercase hex from the API's `digest` field when it is `sha256:<hex>`.
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// `OWNER/REPO[@TAG]`.
pub fn parse_repo_spec(s: &str) -> Result<(String, String, Option<String>), String> {
    let bad = || format!("expected OWNER/REPO[@TAG], got `{s}`");
    let (path, tag) = match s.split_once('@') {
        Some((p, t)) => (p, Some(t)),
        None => (s, None),
    };
    let (owner, repo) = path.split_once('/').ok_or_else(bad)?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') || tag == Some("") {
        return Err(bad());
    }
    Ok((owner.into(), repo.into(), tag.map(str::to_owned)))
}

pub fn parse_repo_ref(s: &str) -> Result<RepoRef, String> {
    let bad = || format!("expected OWNER/REPO@TAG, got `{s}`");
    match parse_repo_spec(s) {
        Ok((owner, repo, Some(tag))) => Ok(RepoRef { owner, repo, tag }),
        _ => Err(bad()),
    }
}

/// Parses a GitHub "get a release" response body.
pub fn parse_release(body: &[u8]) -> Result<Release, String> {
    let raw: RawRelease =
        serde_json::from_slice(body).map_err(|e| format!("unexpected GitHub response: {e}"))?;
    Ok(release_from_raw(raw))
}

fn release_from_raw(raw: RawRelease) -> Release {
    let assets = raw
        .assets
        .into_iter()
        .map(|a| Asset {
            digest: a
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|h| valid_sha256(h))
                .map(str::to_ascii_lowercase),
            name: a.name,
            url: a.browser_download_url,
        })
        .collect();
    Release {
        tag: raw.tag_name,
        draft: raw.draft,
        prerelease: raw.prerelease,
        assets,
    }
}

fn release_get(
    agent: &ureq::Agent,
    url: &str,
    token: Option<&str>,
    not_found: String,
) -> Result<Vec<u8>, String> {
    fetch::download(agent, url, token, Some("application/vnd.github+json")).map_err(|e| {
        if e.starts_with("HTTP 404 ") {
            not_found
        } else if e.starts_with("HTTP 403 ") || e.starts_with("HTTP 429 ") {
            format!("{e}; set GITHUB_TOKEN to raise the GitHub API rate limit")
        } else {
            e
        }
    })
}

fn get_release(
    agent: &ureq::Agent,
    url: &str,
    token: Option<&str>,
    not_found: String,
) -> Result<Release, String> {
    parse_release(&release_get(agent, url, token, not_found)?)
}

/// GET `{api}/repos/{owner}/{repo}/releases/tags/{tag}`.
pub fn fetch_release(
    agent: &ureq::Agent,
    api: &str,
    r: &RepoRef,
    token: Option<&str>,
) -> Result<Release, String> {
    let url = format!(
        "{}/repos/{}/{}/releases/tags/{}",
        api.trim_end_matches('/'),
        r.owner,
        r.repo,
        r.tag
    );
    let missing = format!("release {} not found in {}/{}", r.tag, r.owner, r.repo);
    get_release(agent, &url, token, missing)
}

/// GET `{api}/repos/{owner}/{repo}/releases/latest`.
pub fn fetch_latest_release(
    agent: &ureq::Agent,
    api: &str,
    owner: &str,
    repo: &str,
    token: Option<&str>,
) -> Result<Release, String> {
    let url = format!(
        "{}/repos/{owner}/{repo}/releases/latest",
        api.trim_end_matches('/')
    );
    get_release(agent, &url, token, format!("no releases in {owner}/{repo}"))
}

/// Parses a GitHub "list releases" response body.
pub fn parse_release_list(body: &[u8]) -> Result<Vec<Release>, String> {
    let raw: Vec<RawRelease> =
        serde_json::from_slice(body).map_err(|e| format!("unexpected GitHub response: {e}"))?;
    Ok(raw.into_iter().map(release_from_raw).collect())
}

/// GET `{api}/repos/{owner}/{repo}/releases?per_page=100` (the first 100 releases).
pub fn list_releases(
    agent: &ureq::Agent,
    api: &str,
    owner: &str,
    repo: &str,
    token: Option<&str>,
) -> Result<Vec<Release>, String> {
    let url = format!(
        "{}/repos/{owner}/{repo}/releases?per_page=100",
        api.trim_end_matches('/')
    );
    let body = release_get(agent, &url, token, format!("no releases in {owner}/{repo}"))?;
    parse_release_list(&body)
}

/// `wanted` if given (exact name), else the only `.crbl` asset.
pub fn choose_asset<'a>(rel: &'a Release, wanted: Option<&str>) -> Result<&'a Asset, String> {
    let crbls: Vec<&str> = rel
        .assets
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| n.ends_with(".crbl"))
        .collect();
    if let Some(w) = wanted {
        return rel.assets.iter().find(|a| a.name == w).ok_or_else(|| {
            format!(
                "release has no asset `{w}`; .crbl assets: {}",
                crbls.join(", ")
            )
        });
    }
    match crbls.as_slice() {
        [one] => Ok(rel.assets.iter().find(|a| a.name == *one).unwrap()),
        [] => Err("release has no .crbl asset".into()),
        many => Err(format!(
            "release has several .crbl assets ({}); choose one with --asset",
            many.join(", ")
        )),
    }
}

/// A `.sha256` file: its first whitespace-separated token, if it is a sha256.
pub fn parse_sha256_file(text: &str) -> Option<String> {
    text.split_whitespace()
        .next()
        .filter(|h| valid_sha256(h))
        .map(str::to_ascii_lowercase)
}

/// The hash on the `SHA256SUMS` line for `name` (`<hex>  <name>` or `<hex> *<name>`).
pub fn parse_sha256sums(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (h, rest) = line.trim_end().split_once(' ')?;
        let file = rest.trim_start_matches(' ').trim_start_matches('*');
        (file == name && valid_sha256(h)).then(|| h.to_ascii_lowercase())
    })
}

/// Checksums the release publishes for `asset`, as `(source, hex)`: the API `digest`,
/// `<asset>.sha256`, and the `SHA256SUMS` line for it. Absent sources are skipped.
/// Asset downloads never carry the GitHub token: they redirect to another host.
pub fn published_checksums(
    agent: &ureq::Agent,
    rel: &Release,
    asset: &Asset,
) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    if let Some(d) = &asset.digest {
        out.push(("GitHub asset digest".to_owned(), d.clone()));
    }
    let text = |name: &str| -> Result<Option<String>, String> {
        let Some(a) = rel.assets.iter().find(|a| a.name == name) else {
            return Ok(None);
        };
        let bytes = fetch::download(agent, &a.url, None, None)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    };
    let side = format!("{}.sha256", asset.name);
    if let Some(t) = text(&side)? {
        let h = parse_sha256_file(&t).ok_or_else(|| format!("{side} holds no sha256"))?;
        out.push((side, h));
    }
    if let Some(t) = text("SHA256SUMS")?
        && let Some(h) = parse_sha256sums(&t, &asset.name)
    {
        out.push(("SHA256SUMS".to_owned(), h));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            url: format!("https://dl/{name}"),
            digest: None,
        }
    }

    fn release(names: &[&str]) -> Release {
        Release {
            tag: "t".into(),
            draft: false,
            prerelease: false,
            assets: names.iter().map(|n| asset(n)).collect(),
        }
    }

    fn hex() -> String {
        "ab".repeat(32)
    }

    #[test]
    fn release_list_parses() {
        let body = br#"[{"tag_name":"v2","draft":true,"assets":[]},
            {"tag_name":"v1","prerelease":true,"assets":[{"name":"a.crbl","browser_download_url":"https://x/a.crbl"}]}]"#;
        let rels = parse_release_list(body).unwrap();
        assert_eq!(rels.len(), 2);
        assert!(rels[0].draft && !rels[0].prerelease);
        assert!(rels[1].prerelease);
        assert_eq!(rels[1].assets[0].name, "a.crbl");
        assert!(parse_release_list(b"{}").is_err());
    }

    #[test]
    fn repo_ref_parses() {
        let r = parse_repo_ref("madetech/x@alerts-v0.6.1").unwrap();
        assert_eq!(
            (r.owner.as_str(), r.repo.as_str(), r.tag.as_str()),
            ("madetech", "x", "alerts-v0.6.1")
        );
    }

    #[test]
    fn repo_ref_rejects_bad() {
        for s in ["x@t", "o/r", "o/r@", "/r@t", "o/@t", "o/r/s@t"] {
            assert!(parse_repo_ref(s).is_err(), "{s}");
        }
    }

    #[test]
    fn chooses_single_crbl() {
        let rel = release(&["a.crbl", "SHA256SUMS"]);
        assert_eq!(choose_asset(&rel, None).unwrap().name, "a.crbl");
    }

    #[test]
    fn ambiguous_crbl_lists_names() {
        let e = choose_asset(&release(&["a.crbl", "b.crbl"]), None).unwrap_err();
        assert!(
            e.contains("a.crbl") && e.contains("b.crbl") && e.contains("--asset"),
            "{e}"
        );
    }

    #[test]
    fn no_crbl_is_error() {
        assert!(choose_asset(&release(&["SHA256SUMS"]), None).is_err());
    }

    #[test]
    fn explicit_asset_must_exist() {
        let rel = release(&["a.crbl", "b.crbl"]);
        assert!(choose_asset(&rel, Some("c.crbl")).is_err());
        assert_eq!(choose_asset(&rel, Some("b.crbl")).unwrap().name, "b.crbl");
    }

    #[test]
    fn sha256_file_forms() {
        assert_eq!(parse_sha256_file(&format!("{}\n", hex())), Some(hex()));
        assert_eq!(
            parse_sha256_file(&format!("{}  a.crbl\n", hex().to_uppercase())),
            Some(hex())
        );
        assert_eq!(parse_sha256_file("nothex\n"), None);
        assert_eq!(parse_sha256_file(""), None);
    }

    #[test]
    fn sha256sums_finds_line() {
        let other = "cd".repeat(32);
        let text = format!("{other}  b.crbl\n{}  a.crbl\n", hex());
        assert_eq!(parse_sha256sums(&text, "a.crbl"), Some(hex()));
        assert_eq!(
            parse_sha256sums(&format!("{} *a.crbl\n", hex()), "a.crbl"),
            Some(hex())
        );
        assert_eq!(parse_sha256sums(&text, "c.crbl"), None);
        assert_eq!(
            parse_sha256sums(&format!("{}  xa.crbl\n", hex()), "a.crbl"),
            None
        );
    }

    #[test]
    fn release_json_parses_digest() {
        let json = format!(
            r#"{{"tag_name":"t","assets":[
                {{"name":"a.crbl","browser_download_url":"https://dl/a.crbl","digest":"sha256:{}"}},
                {{"name":"b.crbl","browser_download_url":"https://dl/b.crbl","digest":null}},
                {{"name":"c.crbl","browser_download_url":"https://dl/c.crbl","digest":"md5:abc"}},
                {{"name":"d.crbl","browser_download_url":"https://dl/d.crbl"}}]}}"#,
            hex().to_uppercase()
        );
        let rel = parse_release(json.as_bytes()).unwrap();
        let d: Vec<_> = rel.assets.iter().map(|a| a.digest.clone()).collect();
        assert_eq!(d, vec![Some(hex()), None, None, None]);
        assert_eq!(rel.assets[0].url, "https://dl/a.crbl");
    }
}
