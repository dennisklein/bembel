//! YAML in and out. Plain scalars follow the YAML 1.2 core schema:
//! `yes`, `no`, `on` and `off` stay text, as in JSON. A number with a
//! leading zero (`0001`), with an underscore (`1_000`) or with an upper
//! case radix prefix (`0XFF`) also stays text, so an id such as a key id
//! keeps its digits.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_saphyr::DuplicateKeyPolicy;

pub use serde_saphyr::Error;
pub use serde_saphyr::SerializeError;

/// Reads one YAML document. An error names the line and the column. A key
/// that comes twice in one map is an error.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
    read(text, DuplicateKeyPolicy::Error)
}

/// Reads a configuration file or the value of a variable of the
/// environment. A key that comes twice in one map keeps its last value; a
/// struct still refuses a field that comes twice.
pub fn config_from_str<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
    read(text, DuplicateKeyPolicy::PassThrough)
}

fn read<T: DeserializeOwned>(text: &str, duplicate_keys: DuplicateKeyPolicy) -> Result<T, Error> {
    let options = serde_saphyr::options! {
        strict_booleans: true,
        leading_zero_numbers_as_strings: true,
        allow_numeric_underscores: false,
        lowercase_radix_prefixes_only: true,
        duplicate_keys: duplicate_keys,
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

    #[test]
    fn numbers_with_a_leading_zero_stay_text() {
        let value: Value =
            super::from_str("[0001, -007, 1_000, 0XFF, 0, 10, 0.5, 0x1f, 1e3]").unwrap();
        assert_eq!(
            value,
            json!(["0001", "-007", "1_000", "0XFF", 0, 10, 0.5, 31, 1000.0])
        );
    }

    #[test]
    fn a_configuration_keeps_the_last_of_two_keys() {
        let text = "limits: {a: 1}\nkey_id: 0001\nlimits: {b: 2}\n";
        let value: Value = super::config_from_str(text).unwrap();
        assert_eq!(value, json!({"limits": {"b": 2}, "key_id": "0001"}));
        assert!(super::from_str::<Value>(text).is_err());
    }
}
