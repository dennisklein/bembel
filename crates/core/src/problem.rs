//! The error type of the contract: RFC 9457 problems with a stable code.
//! See `design/contract#errors` and `reference/api#problems`.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Defines the problem codes with their status and title.
macro_rules! codes {
    ($($variant:ident => $code:literal, $status:literal, $title:literal;)*) => {
        /// The stable `code` member of a problem. Clients match on it.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        pub enum Code {
            $(#[serde(rename = $code)] $variant,)*
        }

        impl Code {
            /// All codes, in the order of the API reference.
            pub const ALL: &'static [Code] = &[$(Code::$variant,)*];

            pub fn as_str(self) -> &'static str {
                match self { $(Code::$variant => $code,)* }
            }

            /// The HTTP status.
            pub fn status(self) -> u16 {
                match self { $(Code::$variant => $status,)* }
            }

            pub fn title(self) -> &'static str {
                match self { $(Code::$variant => $title,)* }
            }
        }
    };
}

codes! {
    RequestInvalid => "request.invalid", 400, "The request is not valid";
    AuthRequired => "auth.required", 401, "Credentials are required";
    AuthInvalidToken => "auth.invalid-token", 401, "The token is not valid";
    PermissionDenied => "permission.denied", 403, "The permission is missing";
    AuthSessionRequired => "auth.session-required", 403, "The operation needs a session";
    ObserveSource => "observe.source", 403, "The service may not report this source";
    JoinApproverKind => "join.approver-kind", 403, "Only a person can approve or join";
    JoinSelfApproval => "join.self-approval", 403, "The approver took part in the branch";
    NotFound => "not-found", 404, "No such object";
    RecordChanged => "record.changed", 409, "The record changed";
    BranchNotOpen => "branch.not-open", 409, "The branch is not open";
    KeyTaken => "key.taken", 409, "The key or unique value exists";
    PoolOverlap => "pool.overlap", 409, "The span overlaps an allocation or a hold";
    PoolExhausted => "pool.exhausted", 409, "No free span of the requested size";
    GraphEndFull => "graph.end-full", 409, "The edge end is full";
    HoldExpired => "hold.expired", 409, "The hold expired";
    GateCycle => "gate.cycle", 409, "The order gate closes a cycle";
    SpaceBusy => "space.busy", 409, "The space is busy";
    JoinConflicts => "join.conflicts", 409, "The forecast has open conflicts";
    JoinStopFindings => "join.stop-findings", 409, "The forecast has new stop findings";
    JoinGateClosed => "join.gate-closed", 409, "A gate does not pass";
    JoinStale => "join.stale", 409, "The forecast changed since the approval";
    JoinRulesTimeout => "join.rules-timeout", 409, "The rules step reached its time limit";
    IdempotencyInProgress => "idempotency.in-progress", 409, "The first call with this key still runs";
    Gone => "gone", 410, "The object is gone";
    PreconditionFailed => "precondition.failed", 412, "The precondition failed";
    PayloadTooLarge => "payload.too-large", 413, "The body is too large";
    ValidationFailed => "validation.failed", 422, "The content is not valid";
    RefUnknown => "ref.unknown", 422, "The reference target is unknown";
    WordUnknown => "word.unknown", 422, "The word is unknown";
    TreeCycle => "tree.cycle", 422, "The tree rule is broken";
    LifecycleTransition => "lifecycle.transition", 422, "The transition is not allowed";
    CelInvalid => "cel.invalid", 422, "The CEL expression is not valid";
    QueryTooCostly => "query.too-costly", 422, "The query is too costly";
    RuleStop => "rule.stop", 422, "A rule at level stop fails";
    JoinTooLarge => "join.too-large", 422, "The branch changes too many records";
    WordBreaking => "word.breaking", 422, "The word change is breaking";
    IdempotencyMismatch => "idempotency.mismatch", 422, "The key was used with another body";
    RateLimited => "rate.limited", 429, "Too many calls";
    ServerError => "server.error", 500, "Server error";
    ServerUnavailable => "server.unavailable", 503, "The server is not ready";
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One entry of the `errors` member of `validation.failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FieldError {
    /// JSON pointer into the input.
    pub pointer: String,
    pub message: String,
}

/// A problem document (`application/problem+json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Problem {
    /// `urn:bembel:problem:<code>`.
    #[serde(rename = "type")]
    pub type_uri: String,
    pub code: Code,
    pub title: String,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The path of the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// More members of the code, for example `command_index` or `errors`.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Problem {
    pub fn new(code: Code) -> Self {
        Self {
            type_uri: format!("urn:bembel:problem:{code}"),
            code,
            title: code.title().to_owned(),
            status: code.status(),
            detail: None,
            instance: None,
            call_id: None,
            extra: Map::new(),
        }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Adds a member of the code.
    pub fn with(mut self, member: &str, value: impl Into<Value>) -> Self {
        self.extra.insert(member.to_owned(), value.into());
        self
    }

    /// Names the command of a batch that failed.
    pub fn at_command(self, index: usize) -> Self {
        self.with("command_index", index)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(Code::NotFound).detail(detail)
    }

    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::new(Code::RequestInvalid).detail(detail)
    }

    /// `validation.failed` with one error at a JSON pointer.
    pub fn validation(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        Self::validation_errors(vec![FieldError {
            pointer: pointer.into(),
            message: message.into(),
        }])
    }

    pub fn validation_errors(errors: Vec<FieldError>) -> Self {
        let detail = errors.first().map(|e| e.message.clone());
        let mut problem = Self::new(Code::ValidationFailed);
        problem.detail = detail;
        let errors = serde_json::to_value(errors).unwrap_or_default();
        problem.with("errors", errors)
    }

    /// `permission.denied` with the member `required_permission`.
    pub fn denied(permission: crate::access::Permission) -> Self {
        Self::new(Code::PermissionDenied).with("required_permission", permission.as_str())
    }

    /// A fault. The detail goes to the log, never to the client.
    pub fn internal(error: impl fmt::Display) -> Self {
        let mut problem = Self::new(Code::ServerError);
        problem.detail = Some(error.to_string());
        problem
    }

    /// A part without code in this build.
    pub fn not_implemented(what: &str) -> Self {
        Self::internal(format!("{what} is not implemented"))
    }

    pub fn is(&self, code: Code) -> bool {
        self.code == code
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.status, self.code)?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Problem {}

impl From<Code> for Problem {
    fn from(code: Code) -> Self {
        Self::new(code)
    }
}

impl From<crate::id::IdError> for Problem {
    fn from(error: crate::id::IdError) -> Self {
        Self::invalid_request(error.to_string())
    }
}

/// The result type of the engine and the contract.
pub type Result<T, E = Problem> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique_and_have_a_status() {
        let mut seen = std::collections::BTreeSet::new();
        for code in Code::ALL {
            assert!(seen.insert(code.as_str()), "{code} twice");
            assert!((400..600).contains(&code.status()));
            let json = serde_json::to_value(code).unwrap();
            assert_eq!(json, code.as_str());
        }
        assert_eq!(Code::ALL.len(), 41);
    }

    #[test]
    fn problem_json_form() {
        let problem = Problem::new(Code::PoolExhausted)
            .detail("The pool 198.51.100.0/24 has no free /26.")
            .at_command(1)
            .with("largest_free", "198.51.100.224/27");
        let json = serde_json::to_value(&problem).unwrap();
        assert_eq!(json["type"], "urn:bembel:problem:pool.exhausted");
        assert_eq!(json["code"], "pool.exhausted");
        assert_eq!(json["status"], 409);
        assert_eq!(json["command_index"], 1);
        assert_eq!(json["largest_free"], "198.51.100.224/27");
        let back: Problem = serde_json::from_value(json).unwrap();
        assert_eq!(back, problem);
    }

    #[test]
    fn validation_lists_pointers() {
        let problem = Problem::validation("/commands/0/set/a~1b.c", "null is not a value");
        assert_eq!(problem.status, 422);
        assert_eq!(
            problem.extra["errors"][0]["pointer"],
            "/commands/0/set/a~1b.c"
        );
    }
}
