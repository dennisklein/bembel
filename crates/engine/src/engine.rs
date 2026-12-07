//! The engine value that the server, the workers and the helpers share.

use std::sync::Arc;

use bembel_core::id::{ThingId, Ulid, WordName};
use bembel_core::{BranchSel, Clock, Config, IdSource, Problem, Result, SpaceName};
use bembel_core::{SystemClock, SystemIdSource};
use bembel_rules::{CelRules, RuleEngine, RuleLimits};
use bembel_store::landscape::{self, SpaceRow};
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, DbResultExt, Pool};

use crate::access::{Access, DenyAll};
use crate::meter::{Meter, NoMeter};
use crate::pack::PackRegistry;

/// The engine. A clone is cheap; all clones share one pool.
#[derive(Clone)]
pub struct Engine {
    pub pool: Pool,
    pub config: Arc<Config>,
    pub packs: PackRegistry,
    pub rules: Arc<dyn RuleEngine>,
    pub access: Arc<dyn Access>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdSource>,
    /// Counts commands, joins, rule evaluations and observed values.
    pub meter: Arc<dyn Meter>,
}

impl Engine {
    /// An engine with the system clock, the CEL rule engine, an access
    /// check that refuses each call and a meter that counts nothing.
    pub fn new(pool: Pool, config: Config, packs: PackRegistry) -> Self {
        let limits = RuleLimits {
            max_static_cost: config.rules.max_static_cost,
            max_runtime_cost: config.rules.max_runtime_cost,
            eval_timeout: config.rules.eval_timeout,
        };
        Self {
            pool,
            rules: Arc::new(CelRules::new(limits, packs.functions())),
            config: Arc::new(config),
            packs,
            access: Arc::new(DenyAll),
            clock: Arc::new(SystemClock),
            ids: Arc::new(SystemIdSource::default()),
            meter: Arc::new(NoMeter),
        }
    }

    pub fn with_access(mut self, access: Arc<dyn Access>) -> Self {
        self.access = access;
        self
    }

    pub fn with_rules(mut self, rules: Arc<dyn RuleEngine>) -> Self {
        self.rules = rules;
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_ids(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = ids;
        self
    }

    pub fn with_meter(mut self, meter: Arc<dyn Meter>) -> Self {
        self.meter = meter;
        self
    }

    /// The instance name, the first part of each thing id.
    pub fn instance(&self) -> &str {
        &self.config.instance
    }

    /// The full id of a thing of this instance.
    pub fn thing_id(&self, space: &SpaceName, kind: &WordName, ulid: Ulid) -> Result<ThingId> {
        Ok(ThingId::new(
            self.instance(),
            space.clone(),
            kind.alias(),
            ulid,
        )?)
    }

    /// The space row, or `404`.
    pub async fn space(&self, conn: &mut Conn, name: &SpaceName) -> Result<SpaceRow> {
        landscape::space_by_name(conn, name.as_str())
            .await
            .db()?
            .ok_or_else(|| Problem::not_found(format!("no space {name}")))
    }

    /// The branch row of a call path, or `404`. A branch of another space
    /// gives `404` too.
    pub async fn branch(
        &self,
        conn: &mut Conn,
        space: &SpaceRow,
        branch: &BranchSel,
    ) -> Result<BranchRow> {
        let row = match branch {
            BranchSel::Main => Some(state::main_branch(conn, space.id).await.db()?),
            BranchSel::Id(id) => state::branch(conn, id.uuid()).await.db()?,
        };
        row.filter(|row| row.space == space.id)
            .ok_or_else(|| Problem::not_found(format!("no branch {branch} in {}", space.name)))
    }
}
