//! The pack interface. A pack specialises primitives for one domain.
//! See `design/primitives#packs`.

use std::sync::Arc;

use async_trait::async_trait;
use bembel_core::branch::Hold;
use bembel_core::command::{PoolSize, Strategy};
use bembel_core::field::FieldType;
use bembel_core::id::{FieldPath, ThingId, Ulid, WordName};
use bembel_core::record::Finding;
use bembel_core::time::SignedDuration;
use bembel_core::word::{Declaration, Word};
use bembel_core::{Problem, Result, Values};
use bembel_rules::{FunctionDef, Snapshot};
use bembel_store::Conn;
use bembel_store::state::RecordRow;
use serde_json::Value;
use uuid::Uuid;

use crate::export::ExportSource;
use crate::write::WriteCx;

/// The state of one record on one branch.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RecordState {
    pub values: Values,
    /// The life-cycle state.
    pub state: Option<String>,
    pub sketch: bool,
    pub estimates: Vec<FieldPath>,
}

impl RecordState {
    /// The state of a stored row. A bad row is a fault.
    pub fn of_row(row: &RecordRow) -> Result<Self> {
        let fault = |what: &str| Problem::internal(format!("record {}: bad {what}", row.thing));
        Ok(Self {
            values: serde_json::from_value(row.vals.clone()).map_err(|_| fault("values"))?,
            state: row.lc_state.clone(),
            sketch: row.sketch,
            estimates: row
                .estimates
                .iter()
                .map(|path| path.parse().map_err(|_| fault("estimates")))
                .collect::<Result<_>>()?,
        })
    }
}

/// One change of a record that a pack projects to its rows.
#[derive(Debug, Clone, Copy)]
pub struct RecordChange<'a> {
    pub id: &'a ThingId,
    /// The kind of the record.
    pub kind: &'a Word,
    /// `None`: the change creates the record on this branch.
    pub before: Option<&'a RecordState>,
    /// `None`: the change removes the record.
    pub after: Option<&'a RecordState>,
}

/// A request for a free span of a pool.
#[derive(Debug, Clone, Copy)]
pub struct PoolRequest<'a> {
    pub pool: &'a ThingId,
    pub pool_kind: &'a WordName,
    /// The pool name of `thing#name`. Empty for the only pool of a thing.
    pub name: &'a str,
    pub size: Option<&'a PoolSize>,
    /// The span of the strategy `exact`, in the form of the pool.
    pub span: Option<&'a Value>,
    pub strategy: Strategy,
    /// Choose inside the span of this hold.
    pub hold: Option<&'a Hold>,
}

/// A hold that a pack projects to its rows.
#[derive(Debug, Clone, Copy)]
pub struct HoldChange<'a> {
    pub hold: &'a Hold,
    pub pool: &'a ThingId,
    pub pool_kind: &'a WordName,
    /// True: the hold ends (release, expiry or use at a join).
    pub ended: bool,
}

/// How a holder keeps its span during the grace of a `pool.release`.
#[derive(Debug, Clone, PartialEq)]
pub struct GraceKeep {
    /// The values that the release sets. The span field stays.
    pub set: Values,
    /// The grace when the command gives none.
    pub default: SignedDuration,
}

/// The records that a pack loads snapshot data for.
#[derive(Debug, Clone, Copy)]
pub struct SnapshotScope<'a> {
    pub space: i16,
    pub branch: Uuid,
    pub main: Uuid,
    pub things: &'a [Ulid],
}

/// A pack: field types, words, pack rows, CEL functions, view types and
/// export sources of one domain. Each method has a default that does
/// nothing.
#[async_trait]
pub trait Pack: Send + Sync + 'static {
    /// The name in `spaces.create`: `network`, `physical`.
    fn name(&self) -> &'static str;

    /// The handle of the team that owns the pack words.
    fn team(&self) -> &'static str;

    /// The words that `spaces.create` loads into a new space, published.
    fn words(&self) -> Vec<Declaration> {
        Vec::new()
    }

    /// The field types of the pack.
    fn field_types(&self) -> &'static [FieldType] {
        &[]
    }

    /// Checks a value of a pack type and returns its canonical form.
    fn check_value(&self, ty: FieldType, _value: &Value) -> Result<Value, String> {
        Err(format!("the pack {} has no type {ty}", self.name()))
    }

    /// The CEL functions of the pack.
    fn functions(&self) -> Vec<FunctionDef> {
        Vec::new()
    }

    /// The view types of the pack, for example `rack`.
    fn view_types(&self) -> &'static [&'static str] {
        &[]
    }

    /// Checks a record change and writes the pack rows of it, in the
    /// transaction of the command or the join. The record value is the
    /// truth; the rows follow it.
    async fn project(&self, _cx: &mut WriteCx<'_>, _change: &RecordChange<'_>) -> Result<()> {
        Ok(())
    }

    /// Chooses a free span of a pool of this pack. `None`: the pool is not
    /// a pool of this pack. The engine then writes the span to the holder.
    async fn choose_span(
        &self,
        _cx: &mut WriteCx<'_>,
        _request: &PoolRequest<'_>,
    ) -> Result<Option<Value>> {
        Ok(None)
    }

    /// The field of a holder kind that takes a span of a pool of this
    /// pack, and the `ref` field of the holder that names the pool thing,
    /// when the kind has one. `None`: the kind holds no span of the pool.
    fn span_field(
        &self,
        _pool_kind: &WordName,
        _holder_kind: &WordName,
    ) -> Option<(FieldPath, Option<FieldPath>)> {
        None
    }

    /// How a holder kind keeps its span of a pool of this pack during the
    /// grace of a release. The reaper retires the holder when the grace
    /// ends and the holder still has the values of the grace. `None`: the
    /// release unsets the span field, and a grace hold keeps the span.
    fn grace_keep(&self, _pool_kind: &WordName, _holder_kind: &WordName) -> Option<GraceKeep> {
        None
    }

    /// Writes or ends the rows of a hold. `false`: the pool is not a pool
    /// of this pack.
    async fn project_hold(&self, _cx: &mut WriteCx<'_>, _change: &HoldChange<'_>) -> Result<bool> {
        Ok(false)
    }

    /// Removes the pack rows of a branch that ended.
    async fn drop_branch(&self, _conn: &mut Conn, _space: i16, _branch: Uuid) -> Result<()> {
        Ok(())
    }

    /// The findings of the pack for the records of a rule run, for example
    /// `dns.no-zone`.
    async fn findings(&self, _cx: &mut WriteCx<'_>, _things: &[Ulid]) -> Result<Vec<Finding>> {
        Ok(Vec::new())
    }

    /// The other things whose findings of the pack a change of the
    /// `changed` records can alter, for example the rack that a device
    /// left. The rule run checks them as well, so that a finding that no
    /// longer holds clears.
    async fn affected(&self, _cx: &mut WriteCx<'_>, _changed: &[Ulid]) -> Result<Vec<Ulid>> {
        Ok(Vec::new())
    }

    /// Loads what the functions of the pack read into the snapshot.
    async fn load_snapshot(
        &self,
        _conn: &mut Conn,
        _scope: &SnapshotScope<'_>,
        _snapshot: &mut Snapshot,
    ) -> Result<()> {
        Ok(())
    }

    /// The export sources of the pack.
    fn export_sources(&self) -> Vec<Arc<dyn ExportSource>> {
        Vec::new()
    }
}

/// The packs of the binary. `bembel` registers them at start.
#[derive(Clone, Default)]
pub struct PackRegistry {
    packs: Vec<Arc<dyn Pack>>,
}

impl std::fmt::Debug for PackRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

impl PackRegistry {
    pub fn new(packs: Vec<Arc<dyn Pack>>) -> Self {
        Self { packs }
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.packs.iter().map(|p| p.name())
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn Pack>> {
        self.packs.iter().find(|p| p.name() == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Pack>> {
        self.packs.iter()
    }

    /// The packs of a space, in the order of the registry.
    pub fn of_space<'a>(&'a self, packs: &'a [String]) -> impl Iterator<Item = &'a Arc<dyn Pack>> {
        self.packs
            .iter()
            .filter(move |p| packs.iter().any(|name| name == p.name()))
    }

    /// The CEL functions of all packs.
    pub fn functions(&self) -> Vec<FunctionDef> {
        self.packs.iter().flat_map(|p| p.functions()).collect()
    }

    /// Checks a value of a pack type with the pack that has the type.
    pub fn check_value(&self, ty: FieldType, value: &Value) -> Result<Value, String> {
        match self.packs.iter().find(|p| p.field_types().contains(&ty)) {
            Some(pack) => pack.check_value(ty, value),
            None => Err(format!("no pack with the type {ty} is loaded")),
        }
    }

    /// The export source for a target kind, for example `bind`.
    pub fn export_source(&self, target_kind: &str) -> Option<Arc<dyn ExportSource>> {
        self.packs
            .iter()
            .flat_map(|p| p.export_sources())
            .find(|s| s.target_kinds().contains(&target_kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Demo;

    impl Pack for Demo {
        fn name(&self) -> &'static str {
            "demo"
        }
        fn team(&self) -> &'static str {
            "demo"
        }
        fn field_types(&self) -> &'static [FieldType] {
            &[FieldType::Mac]
        }
        fn check_value(&self, _: FieldType, value: &Value) -> Result<Value, String> {
            Ok(value.as_str().ok_or("not a string")?.to_lowercase().into())
        }
    }

    #[test]
    fn the_registry_finds_the_pack_of_a_type() {
        let packs = PackRegistry::new(vec![Arc::new(Demo)]);
        assert_eq!(packs.names().collect::<Vec<_>>(), ["demo"]);
        let mac = packs.check_value(FieldType::Mac, &"02:00:5E:00:53:01".into());
        assert_eq!(mac.unwrap(), "02:00:5e:00:53:01");
        assert!(
            packs
                .check_value(FieldType::Cidr, &"192.0.2.0/24".into())
                .is_err()
        );
        assert!(packs.export_source("bind").is_none());
        assert_eq!(packs.of_space(&["demo".into()]).count(), 1);
    }
}
