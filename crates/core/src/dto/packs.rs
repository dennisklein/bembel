//! Request and answer types of the packs: the pack value forms that
//! clients and the schema generator share.
//! See `design/words#field-types` and `design/primitives#packs`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::macros::text_enum;

text_enum! {
    /// The face of a rack: a rack has a unit pool for each face.
    Face, "face" {
        Front => "front",
        Rear => "rear",
    }
}

/// A value of the field type `units` of the Physical pack: the rack units
/// from `from` up to and with `to`. Unit 1 is at the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Units {
    pub from: i64,
    pub to: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<Face>,
}

impl Units {
    /// The count of units.
    pub fn height(&self) -> i64 {
        self.to - self.from + 1
    }
}

/// The SOA settings of a `network/zone`. Absent members take defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Soa {
    /// The primary name server. Default: the first name server of `ns`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    /// The mailbox in name form. Default: `hostmaster.<zone>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailbox: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<u32>,
    /// The default TTL of the zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u32>,
}

/// One port of a `physical/device-type`, by name in its `ports` field.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortTemplate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    /// A `quantity` value, for example `{"value": "25", "unit": "Gbit/s"}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn units_json_form() {
        let units: Units =
            serde_json::from_value(json!({"from": 12, "to": 15, "face": "front"})).unwrap();
        assert_eq!(units.height(), 4);
        assert_eq!(units.face, Some(Face::Front));
        assert!(serde_json::from_value::<Units>(json!({"from": 1, "to": 2, "side": "x"})).is_err());
        let soa: Soa = serde_json::from_value(json!({"refresh": 3600})).unwrap();
        assert_eq!(soa.refresh, Some(3600));
    }
}
