//! Diagnostics collected while building a pack.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Code {
    ManifestInvalid,
    InvalidAlias,
    DepNotFound,
    DepInvalid,
    DepCycle,
    UnknownAlias,
    UnknownPipeline,
    UnknownLookup,
    MalformedRef,
    Collision,
    IncludeFinal,
    LeftoverRef,
    YamlInvalid,
    UnrewrittenName,
    UnknownDepFile,
    DepFetchFailed,
    DepChecksumMismatch,
    PackNameMismatch,
    SchemaMismatch,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::ManifestInvalid => "manifest-invalid",
            Code::InvalidAlias => "invalid-alias",
            Code::DepNotFound => "dep-not-found",
            Code::DepInvalid => "dep-invalid",
            Code::DepCycle => "dep-cycle",
            Code::UnknownAlias => "unknown-alias",
            Code::UnknownPipeline => "unknown-pipeline",
            Code::UnknownLookup => "unknown-lookup",
            Code::MalformedRef => "malformed-ref",
            Code::Collision => "collision",
            Code::IncludeFinal => "include-final",
            Code::LeftoverRef => "leftover-ref",
            Code::YamlInvalid => "yaml-invalid",
            Code::UnrewrittenName => "unrewritten-name",
            Code::UnknownDepFile => "unknown-dep-file",
            Code::DepFetchFailed => "dep-fetch-failed",
            Code::DepChecksumMismatch => "dep-checksum-mismatch",
            Code::PackNameMismatch => "pack-name-mismatch",
            Code::SchemaMismatch => "schema-mismatch",
        }
    }

    pub fn severity(self) -> Severity {
        match self {
            Code::UnrewrittenName
            | Code::UnknownDepFile
            | Code::PackNameMismatch
            | Code::SchemaMismatch => Severity::Warning,
            _ => Severity::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub code: Code,
    pub file: Option<String>,
    pub message: String,
}

impl Diag {
    pub fn new(code: Code, file: Option<&str>, message: impl Into<String>) -> Self {
        Diag {
            code,
            file: file.map(str::to_owned),
            message: message.into(),
        }
    }
}

impl fmt::Display for Diag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.code.severity() {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}[{}]", self.code.as_str())?;
        if let Some(file) = &self.file {
            write!(f, " {file}")?;
        }
        write!(f, ": {}", self.message)
    }
}

#[derive(Debug, Default, Clone)]
pub struct Diagnostics {
    pub items: Vec<Diag>,
}

impl Diagnostics {
    pub fn push(&mut self, d: Diag) {
        self.items.push(d);
    }

    pub fn has_errors(&self) -> bool {
        self.items
            .iter()
            .any(|d| d.code.severity() == Severity::Error)
    }

    pub fn has_warnings(&self) -> bool {
        self.items
            .iter()
            .any(|d| d.code.severity() == Severity::Warning)
    }

    /// Rendered diagnostics, sorted for deterministic output.
    pub fn sorted_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.items.iter().map(Diag::to_string).collect();
        lines.sort();
        lines
    }

    pub fn extend(&mut self, other: Diagnostics) {
        self.items.extend(other.items);
    }
}
