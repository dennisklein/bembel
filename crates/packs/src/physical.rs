//! The Physical pack: sites, rooms, rows, racks, device types, devices,
//! ports and cables. See `design/primitives#physical-pack`.

use async_trait::async_trait;
use bembel_core::id::{FieldPath, Ulid, WordName};
use bembel_core::record::Finding;
use bembel_core::word::Declaration;
use bembel_core::{FieldType, Result};
use bembel_engine::pack::{HoldChange, PoolRequest, RecordChange, SnapshotScope};
use bembel_engine::{Pack, WriteCx};
use bembel_rules::{FunctionDef, Snapshot};
use bembel_store::Conn;
use serde_json::Value;
use uuid::Uuid;

pub mod findings;
pub mod functions;
pub mod pools;
mod project;
pub mod units;

/// The words of the pack, as YAML.
const WORDS: &str = include_str!("../words/physical.yaml");

/// The names of the two unit pools of a rack.
pub const FACES: [&str; 2] = ["front", "rear"];

/// The Physical pack. Its words have the team `physical`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Physical;

#[async_trait]
impl Pack for Physical {
    fn name(&self) -> &'static str {
        "physical"
    }

    fn team(&self) -> &'static str {
        "physical"
    }

    fn words(&self) -> Vec<Declaration> {
        bembel_core::yaml::from_str(WORDS).unwrap_or_else(|e| unreachable!("pack words: {e}"))
    }

    fn field_types(&self) -> &'static [FieldType] {
        &[FieldType::Units]
    }

    fn check_value(&self, ty: FieldType, value: &Value) -> Result<Value, String> {
        match ty {
            FieldType::Units => units::check(value),
            _ => Err(format!("the pack physical has no type {ty}")),
        }
    }

    fn functions(&self) -> Vec<FunctionDef> {
        functions::all()
    }

    fn view_types(&self) -> &'static [&'static str] {
        &["rack", "graph"]
    }

    async fn project(&self, cx: &mut WriteCx<'_>, change: &RecordChange<'_>) -> Result<()> {
        if change.kind.name.team != "physical" {
            return Ok(());
        }
        project::project(cx, change).await
    }

    fn span_field(
        &self,
        pool_kind: &WordName,
        holder_kind: &WordName,
    ) -> Option<(FieldPath, Option<FieldPath>)> {
        match (
            pool_kind.to_string().as_str(),
            holder_kind.to_string().as_str(),
        ) {
            ("physical/rack", "physical/device") => Some((
                "physical/device.position".parse().ok()?,
                "physical/device.rack".parse().ok(),
            )),
            _ => None,
        }
    }

    async fn choose_span(
        &self,
        cx: &mut WriteCx<'_>,
        request: &PoolRequest<'_>,
    ) -> Result<Option<Value>> {
        pools::choose(cx, request).await
    }

    async fn project_hold(&self, cx: &mut WriteCx<'_>, change: &HoldChange<'_>) -> Result<bool> {
        pools::project_hold(cx, change).await
    }

    async fn drop_branch(&self, conn: &mut Conn, space: i16, branch: Uuid) -> Result<()> {
        crate::int_pool::drop_branch(conn, space, branch, &FACES).await
    }

    async fn findings(&self, cx: &mut WriteCx<'_>, things: &[Ulid]) -> Result<Vec<Finding>> {
        findings::findings(cx, things).await
    }

    async fn affected(&self, cx: &mut WriteCx<'_>, changed: &[Ulid]) -> Result<Vec<Ulid>> {
        findings::affected(cx, changed).await
    }

    async fn load_snapshot(
        &self,
        conn: &mut Conn,
        scope: &SnapshotScope<'_>,
        snapshot: &mut Snapshot,
    ) -> Result<()> {
        functions::load(conn, scope, snapshot).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_words_parse() {
        let words = Physical.words();
        assert_eq!(words.len(), 13);
        for word in &words {
            assert_eq!(word.name().team, "physical");
            assert!(word.published(), "{} is published", word.name());
        }
        let Some(Declaration::Kind(device)) = words.iter().find(|w| w.name().name == "device")
        else {
            panic!("no device kind")
        };
        assert_eq!(device.fields["position"].ty, FieldType::Units);
        assert_eq!(device.fields["height"].from.as_deref(), Some("type"));
        let life_cycle = device.life_cycle.as_ref().unwrap();
        assert!(life_cycle.allows("installed", "active"));
        assert!(!life_cycle.allows("planned", "active"));
        for word in words {
            let json = serde_json::to_value(&word).unwrap();
            assert_eq!(serde_json::from_value::<Declaration>(json).unwrap(), word);
        }
    }

    #[test]
    fn canonical_units() {
        assert_eq!(
            Physical.check_value(FieldType::Units, &json!({"to": 4, "from": 1})),
            Ok(json!({"from": 1, "to": 4}))
        );
        assert!(
            Physical
                .check_value(FieldType::Units, &json!({"from": 4, "to": 1}))
                .is_err()
        );
        assert!(Physical.check_value(FieldType::Mac, &json!("x")).is_err());
        assert_eq!(Physical.view_types(), ["rack", "graph"]);
    }
}
