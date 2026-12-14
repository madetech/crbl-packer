//! Remote `.crbl` dependencies: HTTP download, sha256 pinning and a content-addressed cache.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig};

/// Overrides the cache directory.
pub const CACHE_ENV: &str = "CRBL_PACKER_CACHE";

/// Downloads larger than this are refused.
const MAX_BODY: u64 = 256 * 1024 * 1024;

/// `$CRBL_PACKER_CACHE`, else the platform cache dir + `crbl-packer`.
pub fn default_cache_dir() -> Option<PathBuf> {
    match std::env::var_os(CACHE_ENV) {
        Some(v) if !v.is_empty() => Some(PathBuf::from(v)),
        _ => dirs::cache_dir().map(|d| d.join("crbl-packer")),
    }
}

/// Lowercase hex sha256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// HTTP agent: OS certificate store, 60s overall timeout, redirects followed,
/// non-2xx statuses returned as responses (not errors).
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(format!("crbl-packer/{}", env!("CARGO_PKG_VERSION")))
        .http_status_as_error(false)
        .build()
        .into()
}

/// GETs `url`. A non-2xx status is `Err("HTTP <status> from <url>")`.
pub fn download(
    agent: &ureq::Agent,
    url: &str,
    bearer: Option<&str>,
    accept: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut req = agent.get(url);
    if let Some(token) = bearer {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    if let Some(a) = accept {
        req = req.header("Accept", a);
    }
    let mut resp = req.call().map_err(|e| format!("{e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {} from {url}", status.as_u16()));
    }
    resp.body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_vec()
        .map_err(|e| format!("reading {url}: {e}"))
}

/// `<cache>/sha256/<hex>.crbl`.
pub fn cache_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir.join("sha256").join(format!("{sha256}.crbl"))
}

/// Stores `bytes` at `cache_path` atomically (temp file + rename).
pub fn store(cache_dir: &Path, sha256: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let dest = cache_path(cache_dir, sha256);
    let dir = dest.parent().expect("cache path has a parent");
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(&dest).map_err(|e| e.error)?;
    Ok(dest)
}

#[derive(Debug, PartialEq)]
pub enum FetchError {
    Failed(String),
    Mismatch { expected: String, actual: String },
}

/// Bytes that hash to `sha256`, from the cache or else downloaded from `url` and cached.
/// A cached file with the wrong hash is deleted and fetched again. The bytes returned are
/// the ones that were verified, so the file is never re-read after its check.
pub fn fetch_cached(
    agent: &ureq::Agent,
    url: &str,
    sha256: &str,
    cache_dir: Option<&Path>,
) -> Result<Vec<u8>, FetchError> {
    let Some(cache_dir) = cache_dir else {
        return Err(FetchError::Failed(format!(
            "no cache directory; set {CACHE_ENV}"
        )));
    };
    let cached = cache_path(cache_dir, sha256);
    if let Ok(bytes) = std::fs::read(&cached) {
        if sha256_hex(&bytes) == sha256 {
            return Ok(bytes);
        }
        let _ = std::fs::remove_file(&cached);
    }
    let bytes = download(agent, url, None, None).map_err(FetchError::Failed)?;
    let actual = sha256_hex(&bytes);
    if actual != sha256 {
        return Err(FetchError::Mismatch {
            expected: sha256.to_owned(),
            actual,
        });
    }
    store(cache_dir, sha256, &bytes)
        .map_err(|e| FetchError::Failed(format!("cache {}: {e}", cache_dir.display())))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_empty_input() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn no_cache_dir_fails_without_network() {
        let r = fetch_cached(&agent(), "https://unused/x", &"a".repeat(64), None);
        assert!(matches!(r, Err(FetchError::Failed(m)) if m.contains(CACHE_ENV)));
    }
}
