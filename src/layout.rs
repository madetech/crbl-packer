//! All pack path constants (see docs/cribl-format-notes.md sections 1 and 2).

pub const MANIFEST: &str = "crbl-packer.yml";
/// A misnamed manifest: reported as an error, never copied.
pub const MANIFEST_MISNAMED: &str = "crbl-packer.yaml";
pub const SEP: &str = "__";
pub const PIPELINES_DIR: &str = "default/pipelines/";
pub const ROUTES: &str = "default/pipelines/route.yml";
pub const VARS: &str = "default/vars.yml";
pub const LOOKUPS_DIR: &str = "data/lookups/";
pub const PREFIXED_FILE_DIRS: &[&str] = &[
    "data/lookups/",
    "data/samples/",
    "default/grok-patterns/",
    "default/schemas/",
];
pub const KEYED_YML: &[&str] = &[
    "default/vars.yml",
    "default/parsers.yml",
    "default/regexes.yml",
    "default/schemas.yml",
    "default/samples.yml",
];
pub const NOT_VENDORED: &[&str] = &[
    "package.json",
    "README.md",
    "default/pack.yml",
    ROUTES,
    MANIFEST,
];

const CONF_FILE: &str = "/conf.yml";

/// `default/pipelines/<id>/conf.yml`
pub fn pipeline_conf(id: &str) -> String {
    format!("{PIPELINES_DIR}{id}{CONF_FILE}")
}

/// Inverse of [`pipeline_conf`]; `None` for route.yml and any other path.
pub fn pipeline_id_of(path: &str) -> Option<&str> {
    let id = path.strip_prefix(PIPELINES_DIR)?.strip_suffix(CONF_FILE)?;
    (!id.is_empty() && !id.contains('/')).then_some(id)
}
