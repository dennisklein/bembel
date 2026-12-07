//! YAML in and out. Plain scalars follow the YAML 1.2 core schema:
//! `yes`, `no`, `on` and `off` stay text, as in JSON.

use serde::Serialize;
use serde::de::DeserializeOwned;

pub use serde_saphyr::Error;
pub use serde_saphyr::SerializeError;

/// Reads one YAML document. An error names the line and the column.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
    let options = serde_saphyr::options! {
        strict_booleans: true,
        with_snippet: false,
    };
    serde_saphyr::from_str_with_options(text, options)
}

/// Writes one YAML document.
pub fn to_string<T: Serialize>(value: &T) -> Result<String, SerializeError> {
    serde_saphyr::to_string(value)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    #[test]
    fn plain_scalars_follow_the_core_schema() {
        let value: Value = super::from_str("a: [yes, on, true, 'x', 8]\nb: ~\n").unwrap();
        assert_eq!(value, json!({"a": ["yes", "on", true, "x", 8], "b": null}));
        assert!(super::from_str::<Value>("a: 1\na: 2\n").is_err());
        let text = super::to_string(&json!({"a": "yes", "b": [1]})).unwrap();
        assert_eq!(
            super::from_str::<Value>(&text).unwrap(),
            json!({"a": "yes", "b": [1]})
        );
    }
}
