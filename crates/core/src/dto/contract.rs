//! Request and answer types of the long-running operations and the generated
//! documents, and the page token of list calls.
//! See `design/contract#conventions` and `design/contract#pagination`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::id::OperationId;
use crate::macros::text_enum;
use crate::problem::Problem;
use crate::time::{SignedDuration, Timestamp};

/// The path of `operations.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OperationPath {
    /// The id of the operation.
    pub op: OperationId,
}

text_enum! {
    /// The state of a long-running operation.
    OperationState, "operation state" {
        Pending => "pending",
        Running => "running",
        Done => "done",
        Failed => "failed",
    }
}

impl OperationState {
    /// True when the operation has ended.
    pub fn is_final(self) -> bool {
        matches!(self, OperationState::Done | OperationState::Failed)
    }
}

/// The answer of `operations.get`, and the body of a `202` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OperationStatus {
    pub id: OperationId,
    pub state: OperationState,
    /// Free progress data of the operation, for example `{"done": 3, "total": 9}`.
    pub progress: Value,
    /// The result when the state is `done`.
    pub result: Option<Value>,
    /// The problem when the state is `failed`.
    pub problem: Option<Problem>,
}

/// The answer of `openapi.get`: an OpenAPI 3.1 document.
pub type OpenApiDocument = Map<String, Value>;

/// How long a page token is valid.
pub const PAGE_TOKEN_LIFE: SignedDuration = SignedDuration::from_hours(24);

/// The opaque `page_token` of a list: the last sort key, the last id and a
/// hash of the filter. It is valid 24 hours. A token of another filter gives
/// `400`. The text form is base64url of a small JSON object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageToken {
    /// The sort key of the last item. `null` when the list sorts by id.
    #[serde(rename = "k")]
    pub key: Value,
    /// The id of the last item.
    #[serde(rename = "i")]
    pub id: String,
    #[serde(rename = "f")]
    filter: String,
    /// Unix seconds of the call that made the token.
    #[serde(rename = "t")]
    issued: i64,
}

impl PageToken {
    /// A token after the item with `key` and `id`, for the call with `filter`.
    pub fn new(key: Value, id: impl Into<String>, filter: &impl Serialize, now: Timestamp) -> Self {
        Self {
            key,
            id: id.into(),
            filter: filter_hash(filter),
            issued: now.as_second(),
        }
    }

    /// The text form.
    pub fn encode(&self) -> String {
        base64url::encode(&serde_json::to_vec(self).unwrap_or_default())
    }

    /// Reads a token of a call with `filter`. A bad token, a token of
    /// another filter and an old token give `400 request.invalid`.
    pub fn decode(text: &str, filter: &impl Serialize, now: Timestamp) -> Result<Self, Problem> {
        let bad = || Problem::invalid_request("page_token is not valid");
        let bytes = base64url::decode(text).ok_or_else(bad)?;
        let token: Self = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if token.filter != filter_hash(filter) {
            return Err(Problem::invalid_request(
                "page_token belongs to another filter",
            ));
        }
        let age = now.as_second() - token.issued;
        if !(0..=PAGE_TOKEN_LIFE.as_secs()).contains(&age) {
            return Err(Problem::invalid_request(
                "page_token is older than 24 hours",
            ));
        }
        Ok(token)
    }
}

/// A short hash of the canonical JSON of a filter. It finds a token of
/// another filter; it is no protection against forgery.
fn filter_hash(filter: &impl Serialize) -> String {
    let value = serde_json::to_value(filter).unwrap_or(Value::Null);
    let text = canonical(&value);
    // FNV-1a, 64 bit.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// JSON text with sorted object keys.
pub fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let members: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical(&map[k])))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

/// Base64url without padding (RFC 4648 §5).
mod base64url {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    pub fn encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..=chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }

    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(text.len() * 3 / 4);
        for chunk in text.as_bytes().chunks(4) {
            if chunk.len() == 1 {
                return None;
            }
            let mut n = 0u32;
            for (i, c) in chunk.iter().enumerate() {
                let v = ALPHABET.iter().position(|a| a == c)? as u32;
                n |= v << (18 - 6 * i);
            }
            for i in 0..chunk.len() - 1 {
                out.push((n >> (16 - 8 * i)) as u8);
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_893_456_000 + seconds).unwrap()
    }

    #[test]
    fn base64url_round_trip() {
        for n in 0..40 {
            let bytes: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            let text = base64url::encode(&bytes);
            assert!(!text.contains(['=', '+', '/']));
            assert_eq!(base64url::decode(&text).unwrap(), bytes);
        }
        assert_eq!(base64url::encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64url::encode(b"fo"), "Zm8");
        assert!(base64url::decode("Zm9vY").is_none());
        assert!(base64url::decode("Zm9*").is_none());
    }

    #[test]
    fn page_token_round_trip() {
        let filter = json!({"of": "config/host", "where": "self.cores > 4"});
        let token = PageToken::new(json!(17), "01JF3Z7T5K8M2Q9W4X6Y1B0C3D", &filter, at(0));
        let text = token.encode();
        let back = PageToken::decode(&text, &filter, at(3600)).unwrap();
        assert_eq!(back, token);
        assert_eq!(back.key, json!(17));

        // The key order of the filter does not count.
        let same = json!({"where": "self.cores > 4", "of": "config/host"});
        assert!(PageToken::decode(&text, &same, at(1)).is_ok());
    }

    #[test]
    fn page_token_refusals() {
        let filter = json!({"of": "config/host"});
        let text = PageToken::new(Value::Null, "a", &filter, at(0)).encode();
        let other = json!({"of": "config/group"});
        let status = |r: Result<PageToken, Problem>| r.unwrap_err().status;
        assert_eq!(status(PageToken::decode(&text, &other, at(1))), 400);
        assert_eq!(status(PageToken::decode(&text, &filter, at(86_401))), 400);
        assert_eq!(status(PageToken::decode("nonsense!", &filter, at(1))), 400);
        assert_eq!(status(PageToken::decode("bm8", &filter, at(1))), 400);
    }

    #[test]
    fn operation_status_form() {
        let status = OperationStatus {
            id: "op_01JF3Z7T5K8M2Q9W4X6Y1B0C3D".parse().unwrap(),
            state: OperationState::Running,
            progress: json!({"done": 1}),
            result: None,
            problem: None,
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(
            json,
            json!({"id": "op_01JF3Z7T5K8M2Q9W4X6Y1B0C3D", "state": "running",
                   "progress": {"done": 1}, "result": null, "problem": null})
        );
        assert!(!OperationState::Running.is_final());
        assert!(OperationState::Failed.is_final());
    }

    #[test]
    fn canonical_sorts_keys() {
        assert_eq!(
            canonical(&json!({"b": [1, {"d": 1, "c": "x"}], "a": null})),
            r#"{"a":null,"b":[1,{"c":"x","d":1}]}"#
        );
    }
}
