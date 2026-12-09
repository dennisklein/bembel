//! Request and answer types of the webhook operations.
//! See `design/contract#webhooks` and `reference/api#webhooks`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::access::SubjectId;
use crate::id::{DeliveryId, EventId, SpaceName, WebhookId};
use crate::macros::text_enum;
use crate::time::Timestamp;

text_enum! {
    /// The branches whose events a webhook sends.
    WebhookBranches, "webhook branches" {
        Main => "main",
        All => "all",
    }
}

#[allow(
    clippy::derivable_impls,
    reason = "text_enum! puts no attribute on a variant"
)]
impl Default for WebhookBranches {
    fn default() -> Self {
        WebhookBranches::Main
    }
}

text_enum! {
    /// The signature of a delivery. `standard`: the Standard Webhooks
    /// headers. `body-hmac`: also an HMAC of the body alone, which has no
    /// replay protection.
    SignatureScheme, "signature scheme" {
        Standard => "standard",
        BodyHmac => "body-hmac",
    }
}

#[allow(
    clippy::derivable_impls,
    reason = "text_enum! puts no attribute on a variant"
)]
impl Default for SignatureScheme {
    fn default() -> Self {
        SignatureScheme::Standard
    }
}

text_enum! {
    /// The state of a delivery.
    DeliveryState, "delivery state" {
        Pending => "pending",
        Delivered => "delivered",
        Dead => "dead",
    }
}

/// The body of `webhooks.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewWebhook {
    /// The `https` URL of the receiver.
    pub url: String,
    /// The spaces whose events the webhook sends. At least one.
    pub spaces: Vec<SpaceName>,
    /// Event types without the prefix `bembel.`; a trailing `*` matches a
    /// prefix. Empty: all types.
    #[serde(default)]
    pub types: Vec<String>,
    /// `main` (default) or `all`: the branches that the owner can read.
    #[serde(default)]
    pub branches: WebhookBranches,
    /// `standard` (default) or `body-hmac`.
    #[serde(default)]
    pub signature: SignatureScheme,
}

/// The body of `webhooks.update`. An absent member keeps its value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookPatch {
    /// A new `https` URL of the receiver. From another subject, it makes
    /// that subject the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// New event types; an empty list is all types.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
    /// `true` resumes a disabled webhook at its failed event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// A webhook in an answer. It never holds the secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Webhook {
    pub id: WebhookId,
    /// The subject whose read rights each delivery checks.
    pub owner: SubjectId,
    pub url: String,
    pub spaces: Vec<SpaceName>,
    pub types: Vec<String>,
    pub branches: WebhookBranches,
    pub signature: SignatureScheme,
    pub enabled: bool,
    /// Why the server disabled the webhook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
    /// Until this time each delivery also signs with the secret before
    /// the last rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_secret_until: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The answer of `webhooks.create`: the webhook and its secret. The
/// secret is shown only once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreatedWebhook {
    #[serde(flatten)]
    pub webhook: Webhook,
    /// `whsec_` and 32 random bytes in base64.
    pub secret: String,
}

/// The answer of `webhooks.rotate-secret`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RotatedSecret {
    /// The new secret, shown only once.
    pub secret: String,
    /// Until this time each delivery also signs with the old secret.
    pub old_secret_until: Timestamp,
}

/// The path of an operation of one webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WebhookPath {
    pub hook: WebhookId,
}

/// The path of an operation of one delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeliveryPath {
    pub hook: WebhookId,
    pub delivery: DeliveryId,
}

/// The query of `webhooks.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhooksQuery {
    /// Only the webhooks of this space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceName>,
}

/// One attempt of a delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Attempt {
    /// 1 for the first attempt.
    pub n: u16,
    pub at: Timestamp,
    /// The HTTP status of the answer. Absent: no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub duration_ms: u32,
}

/// One delivery of an event to a webhook, with its attempts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Delivery {
    pub id: DeliveryId,
    /// The event id. The header `webhook-id` carries it.
    pub event: EventId,
    /// The event type without the prefix.
    #[serde(rename = "type")]
    pub etype: String,
    pub state: DeliveryState,
    /// True for a delivery of `webhooks.redeliver`.
    pub manual: bool,
    pub attempts: Vec<Attempt>,
    /// The time of the next attempt of a pending delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at: Option<Timestamp>,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<Timestamp>,
}
