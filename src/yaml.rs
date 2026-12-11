//! YAML helpers that report problems as diagnostics.

use crate::diag::{Code, Diag, Diagnostics};
use serde_yaml_ng::Value;

pub fn parse(bytes: &[u8], file: &str, diags: &mut Diagnostics) -> Option<Value> {
    match serde_yaml_ng::from_slice::<Value>(bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            diags.push(Diag::new(Code::YamlInvalid, Some(file), e.to_string()));
            None
        }
    }
}

/// Serialise preserving mapping key order.
pub fn to_bytes(v: &Value) -> Vec<u8> {
    serde_yaml_ng::to_string(v)
        .expect("a YAML Value always serialises")
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_failure_is_yaml_invalid() {
        let mut d = Diagnostics::default();
        assert!(parse(b"a: [", "x.yml", &mut d).is_none());
        assert_eq!(d.items[0].code, Code::YamlInvalid);
        assert_eq!(d.items[0].file.as_deref(), Some("x.yml"));
    }

    #[test]
    fn round_trip_preserves_key_order() {
        let mut d = Diagnostics::default();
        let v = parse(b"z: 1\na: 2\nm: [1, 2]\n", "x.yml", &mut d).unwrap();
        assert_eq!(to_bytes(&v), b"z: 1\na: 2\nm:\n- 1\n- 2\n");
    }
}
