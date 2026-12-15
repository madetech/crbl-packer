//! Replays the corpus of cases a real Cribl rejected; needs no Docker.

#[path = "fuzz/corpus.rs"]
mod corpus;

use std::path::Path;

use crbl_packer::diag::{Code, Diagnostics};
use crbl_packer::schema::check_tree;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fuzz");

#[test]
fn every_corpus_case_gets_a_schema_warning() {
    for (path, c) in corpus::read_all(Path::new(DIR)) {
        let mut diags = Diagnostics::default();
        check_tree(&corpus::tree_for(&c), &mut diags);
        let file = corpus::file_of(&c);
        assert!(
            diags
                .items
                .iter()
                .any(|d| d.code == Code::SchemaMismatch && d.file.as_deref() == Some(file)),
            "{} (Cribl said: {}) got no schema-mismatch on {file}: {:?}",
            path.display(),
            c.reason,
            diags.sorted_lines()
        );
    }
}

#[test]
fn the_corpus_is_not_empty() {
    assert!(!corpus::read_all(Path::new(DIR)).is_empty());
}
