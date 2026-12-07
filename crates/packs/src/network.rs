//! The Network pack: prefixes, ranges, addresses, VLANs, DNS zones and
//! records, DHCP scopes. See `design/primitives#network-pack`.

use std::sync::Arc;

use async_trait::async_trait;
use bembel_core::id::{FieldPath, Ulid, WordName};
use bembel_core::record::Finding;
use bembel_core::time::days;
use bembel_core::word::Declaration;
use bembel_core::{Code, FieldType, Problem, Result};
use bembel_engine::export::ExportSource;
use bembel_engine::pack::{GraceKeep, HoldChange, PoolRequest, RecordChange};
use bembel_engine::{Pack, WriteCx};
use bembel_rules::FunctionDef;
use bembel_store::Conn;
use serde_json::Value;
use uuid::Uuid;

pub mod addr;
pub mod dns;
pub mod export;
pub mod findings;
pub mod functions;
pub mod model;
pub mod pools;
mod project;
pub mod rows;

use crate::spans::Interval;

/// The words of the pack, as YAML.
const WORDS: &str = include_str!("../words/network.yaml");

/// The Network pack. Its words have the team `network`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Network;

/// `409 pool.overlap` for a span of a network pool.
pub fn overlap(family: addr::Family, span: Interval) -> Problem {
    let text = addr::span_text(family, span);
    Problem::new(Code::PoolOverlap)
        .detail(format!("{text} overlaps an allocation or a hold"))
        .with("span", text)
}

/// The reserved VIDs of a VLAN domain: `"1,1002-1005"`. Bad parts count
/// for nothing; the field pattern refuses them.
pub fn reserved_vids(text: Option<&str>) -> Vec<(i64, i64)> {
    text.unwrap_or_default()
        .split(',')
        .filter_map(|part| {
            let (lo, hi) = part.split_once('-').unwrap_or((part, part));
            let (lo, hi) = (lo.trim().parse().ok()?, hi.trim().parse().ok()?);
            (lo <= hi).then_some((lo, hi))
        })
        .collect()
}

#[async_trait]
impl Pack for Network {
    fn name(&self) -> &'static str {
        "network"
    }

    fn team(&self) -> &'static str {
        "network"
    }

    fn words(&self) -> Vec<Declaration> {
        bembel_core::yaml::from_str(WORDS).unwrap_or_else(|e| unreachable!("pack words: {e}"))
    }

    fn field_types(&self) -> &'static [FieldType] {
        &[FieldType::Ip, FieldType::Cidr, FieldType::Mac]
    }

    fn check_value(&self, ty: FieldType, value: &Value) -> Result<Value, String> {
        let text = value
            .as_str()
            .ok_or_else(|| format!("expected {ty} as a string"))?;
        match ty {
            FieldType::Ip => addr::parse_ip(text).map(|ip| ip.to_string().into()),
            FieldType::Cidr => addr::parse_cidr(text).map(|net| addr::cidr_text(&net).into()),
            FieldType::Mac => addr::parse_mac(text).map(Value::from),
            _ => Err(format!("the pack network has no type {ty}")),
        }
    }

    fn functions(&self) -> Vec<FunctionDef> {
        functions::all()
    }

    async fn project(&self, cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
        if change.kind.name.team != "network" {
            return Ok(());
        }
        project::project(cx, change).await
    }

    fn span_field(
        &self,
        pool_kind: &WordName,
        holder_kind: &WordName,
    ) -> Option<(FieldPath, Option<FieldPath>)> {
        // A subnet gives addresses; a container gives child prefixes.
        let field = match (
            pool_kind.to_string().as_str(),
            holder_kind.to_string().as_str(),
        ) {
            ("network/prefix", "network/address") => "network/address.ip",
            ("network/prefix", "network/prefix") => "network/prefix.cidr",
            _ => return None,
        };
        Some((field.parse().ok()?, None))
    }

    async fn choose_span(
        &self,
        cx: &mut WriteCx<'_>,
        request: &PoolRequest<'_>,
    ) -> Result<Option<Value>> {
        pools::choose(cx, request).await
    }

    fn grace_keep(&self, pool_kind: &WordName, holder_kind: &WordName) -> Option<GraceKeep> {
        // A released address stays `deprecated` for the grace time.
        if pool_kind.to_string() != "network/prefix" || holder_kind.to_string() != "network/address"
        {
            return None;
        }
        let status: FieldPath = "network/address.status".parse().ok()?;
        Some(GraceKeep {
            set: [(status, Value::from("deprecated"))].into_iter().collect(),
            default: days(7),
        })
    }

    async fn project_hold(&self, cx: &mut WriteCx<'_>, change: &HoldChange<'_>) -> Result<bool> {
        pools::project_hold(cx, change).await
    }

    async fn drop_branch(&self, conn: &mut Conn, space: i16, branch: Uuid) -> Result<()> {
        rows::drop_branch(conn, space, branch).await
    }

    async fn findings(&self, cx: &mut WriteCx<'_>, things: &[Ulid]) -> Result<Vec<Finding>> {
        findings::findings(cx, things).await
    }

    async fn affected(&self, cx: &mut WriteCx<'_>, changed: &[Ulid]) -> Result<Vec<Ulid>> {
        findings::affected(cx, changed).await
    }

    fn export_sources(&self) -> Vec<Arc<dyn ExportSource>> {
        vec![Arc::new(export::Bind), Arc::new(export::Kea)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_words_parse() {
        let words = Network.words();
        assert_eq!(words.len(), 14);
        for word in &words {
            assert_eq!(word.name().team, "network");
            assert!(word.published(), "{} is published", word.name());
        }
        let kinds: Vec<String> = words
            .iter()
            .filter(|w| matches!(w, Declaration::Kind(_)))
            .map(|w| w.name().name.clone())
            .collect();
        assert_eq!(
            kinds,
            [
                "vrf",
                "prefix",
                "range",
                "address",
                "vlan-domain",
                "vlan",
                "zone",
                "dns-record",
                "dhcp-scope"
            ]
        );
        // Each word survives a JSON round trip, as the word table stores it.
        for word in words {
            let json = serde_json::to_value(&word).unwrap();
            assert_eq!(serde_json::from_value::<Declaration>(json).unwrap(), word);
        }
    }

    #[test]
    fn canonical_values() {
        let check = |ty, v: Value| Network.check_value(ty, &v);
        assert_eq!(
            check(FieldType::Ip, json!("2001:DB8::0:1")),
            Ok(json!("2001:db8::1"))
        );
        assert_eq!(
            check(FieldType::Cidr, json!("2001:DB8::/32")),
            Ok(json!("2001:db8::/32"))
        );
        assert!(check(FieldType::Cidr, json!("192.0.2.1/24")).is_err());
        assert_eq!(
            check(FieldType::Mac, json!("02-00-5E-00-53-01")),
            Ok(json!("02:00:5e:00:53:01"))
        );
        assert!(check(FieldType::Ip, json!(17)).is_err());
        assert!(check(FieldType::Units, json!("x")).is_err());
    }

    #[test]
    fn reserved() {
        assert_eq!(reserved_vids(Some("1,1002-1005")), [(1, 1), (1002, 1005)]);
        assert_eq!(reserved_vids(None), []);
        assert_eq!(reserved_vids(Some("9-3,x")), []);
    }
}
