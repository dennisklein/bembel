//! The rule run: impact set, snapshot loader, evaluation and findings.
//! See `design/branch-and-join#rules-step` and `design/rules#rule-snapshot`.

pub(crate) mod compile;
pub(crate) mod impact;
pub(crate) mod loader;
mod standing;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bembel_core::id::{SpaceName, Ulid, WordName};
use bembel_core::record::{Finding, FindingsDelta, Level, Record, finding_rule};
use bembel_core::time::{SignedDuration, days};
use bembel_core::{BranchId, Code, Problem, Result, Timestamp};
use bembel_rules::{EvalError, EvalInput, RuleContext, RuleEngine, Snapshot, Value};
use bembel_store::landscape::SpaceRow;
use bembel_store::state::BranchRow;
use bembel_store::{Conn, DbResultExt};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::engine::Engine;
use crate::findings::{self, NewFinding};
use crate::meter::RuleCounts;
use crate::read::SpaceView;
use crate::wordset::WordSet;
use crate::write::WriteCx;
use compile::Rule;

/// The evaluations that run at one time, over all spaces.
static EVALUATIONS: Semaphore = Semaphore::const_new(8);

/// What a run starts from. The run adds the records that read the changed
/// records through the relation calls of the rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Impact {
    /// The changed records.
    pub things: BTreeSet<Ulid>,
    /// The changed words.
    pub words: BTreeSet<WordName>,
    /// True: run for all records of the space (the nightly run).
    pub full: bool,
}

impl Impact {
    /// The impact of the writes of a transaction up to now.
    pub fn of(cx: &WriteCx<'_>) -> Self {
        Self {
            things: cx.touched.clone(),
            words: cx.words_touched.clone(),
            full: false,
        }
    }

    /// All records of the space.
    pub fn full() -> Self {
        Self {
            full: true,
            ..Self::default()
        }
    }
}

/// What a run reads: one branch of one space, at one time.
pub(crate) struct Scope<'a> {
    pub engine: &'a Engine,
    pub space: &'a SpaceRow,
    pub space_name: &'a SpaceName,
    pub branch: Uuid,
    pub main: Uuid,
    pub words: &'a WordSet,
    pub now: Timestamp,
    pub ctx: RuleContext,
    /// The branch of the run as the snapshot loader reads it.
    pub view: Arc<SpaceView>,
}

impl<'a> Scope<'a> {
    pub fn new(
        engine: &'a Engine,
        space: &'a SpaceRow,
        space_name: &'a SpaceName,
        branch: &BranchRow,
        main: Uuid,
        words: &'a WordSet,
        now: Timestamp,
    ) -> Self {
        Self {
            engine,
            space,
            space_name,
            branch: branch.id,
            main,
            words,
            now,
            ctx: Self::rule_context(space_name, branch.id, main, branch.change_set),
            view: run_view(space, space_name, branch, main, words),
        }
    }

    /// The reader of the snapshot of the run.
    pub fn reader(&self) -> loader::Reader<'a, 'static> {
        loader::Reader::run(self.engine, &self.view, self.now)
    }

    pub fn rule_context(
        space: &SpaceName,
        branch: Uuid,
        main: Uuid,
        change_set: Option<Uuid>,
    ) -> RuleContext {
        RuleContext {
            space: space.clone(),
            branch: if branch == main {
                "main".into()
            } else {
                BranchId::from_uuid(branch).to_string()
            },
            change_set: change_set.map(|c| bembel_core::id::ChangeSetId::from_uuid(c).to_string()),
        }
    }
}

/// The view of a branch of a space for the snapshot of a rule run.
pub(crate) fn run_view(
    space: &SpaceRow,
    name: &SpaceName,
    branch: &BranchRow,
    main: Uuid,
    words: &WordSet,
) -> Arc<SpaceView> {
    Arc::new(SpaceView {
        row: space.clone(),
        name: name.clone(),
        main,
        branch: (!branch.is_main).then(|| branch.clone()),
        as_of_seq: None,
        words: words.clone(),
    })
}

/// The result of one rule for one record.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    /// `when` is false.
    Skip,
    Pass,
    Fail,
    Error(String),
    CostExceeded,
}

/// Evaluates `when` and `check` of a rule for one record.
pub(crate) fn outcome(
    engine: &dyn RuleEngine,
    rule: &Rule,
    this: &Arc<Record>,
    now: Timestamp,
    ctx: &RuleContext,
    snapshot: &Snapshot,
) -> Outcome {
    let input = EvalInput {
        this,
        now,
        ctx,
        params: None,
        snapshot,
    };
    let boolean = |result: std::result::Result<Value, EvalError>, what: &str| match result {
        Ok(Value::Bool(b)) => Ok(b),
        Ok(other) => Err(Outcome::Error(format!(
            "{what} gives {}, not a bool",
            other.to_json()
        ))),
        Err(EvalError::CostExceeded) => Err(Outcome::CostExceeded),
        Err(EvalError::Error(message)) => Err(Outcome::Error(message)),
    };
    if let Some(when) = &rule.when {
        match boolean(engine.eval(when, &input), "when") {
            Ok(true) => {}
            Ok(false) => return Outcome::Skip,
            Err(outcome) => return outcome,
        }
    }
    match boolean(engine.eval(&rule.check, &input), "check") {
        Ok(true) => Outcome::Pass,
        Ok(false) => Outcome::Fail,
        Err(outcome) => outcome,
    }
}

/// The outcomes of the rules for the targets, by thing and rule index.
/// The things that the time limit left out come back as well.
pub(crate) struct Evaluated {
    pub outcomes: Vec<(Ulid, usize, Outcome)>,
    pub unchecked: Vec<Ulid>,
}

impl Evaluated {
    /// The outcomes by result, for the meter. A rule whose `when` is false
    /// passes.
    pub fn counts(&self) -> RuleCounts {
        let mut counts = RuleCounts::default();
        for (_, _, outcome) in &self.outcomes {
            match outcome {
                Outcome::Skip | Outcome::Pass => counts.pass += 1,
                Outcome::Fail => counts.finding += 1,
                Outcome::Error(_) => counts.error += 1,
                Outcome::CostExceeded => counts.cost += 1,
            }
        }
        counts
    }
}

/// Runs CEL evaluations on the bounded blocking pool: off the threads of
/// the runtime, and at most [`EVALUATIONS`] at one time. Rule runs,
/// queries, columns, profiles and computed groups all evaluate here.
pub(crate) async fn blocking<T, F>(work: F) -> Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let _permit = EVALUATIONS
        .acquire()
        .await
        .map_err(|e| Problem::internal(e.to_string()))?;
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Problem::internal(e.to_string()))
}

/// Evaluates the rules for the targets on the blocking pool. A thing that
/// is not in the snapshot has no outcome.
pub(crate) async fn evaluate(
    scope: &Scope<'_>,
    rules: &Arc<Vec<Rule>>,
    snapshot: &Arc<Snapshot>,
    targets: &[Ulid],
    limit: Option<Duration>,
) -> Result<Evaluated> {
    let engine = scope.engine.rules.clone();
    let (rules, snapshot) = (rules.clone(), snapshot.clone());
    let (now, ctx) = (scope.now, scope.ctx.clone());
    let targets = targets.to_vec();
    let started = Instant::now();
    let evaluated = blocking(move || {
        let mut outcomes = Vec::new();
        let mut unchecked = Vec::new();
        for (index, thing) in targets.iter().enumerate() {
            if limit.is_some_and(|limit| started.elapsed() > limit) {
                unchecked.extend_from_slice(&targets[index..]);
                break;
            }
            let Some(record) = snapshot.record(*thing) else {
                continue;
            };
            for (i, rule) in rules.iter().enumerate() {
                if rule.applies_to(record) {
                    let result = outcome(engine.as_ref(), rule, record, now, &ctx, &snapshot);
                    outcomes.push((*thing, i, result));
                }
            }
        }
        Evaluated {
            outcomes,
            unchecked,
        }
    })
    .await?;
    scope.engine.meter.rules(&evaluated.counts());
    Ok(evaluated)
}

/// The names of the words that a branch other than main changed.
async fn overlay_words(conn: &mut Conn, space: i16, branch: Uuid) -> Result<BTreeSet<String>> {
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM word WHERE space = $1 AND branch = $2")
            .bind(space)
            .bind(branch)
            .fetch_all(conn)
            .await
            .db()?;
    Ok(names.into_iter().collect())
}

/// The findings of the outcomes. The errors of one record merge into one
/// `rule.error` and one `rule.cost-exceeded` finding.
fn findings_of(
    scope: &Scope<'_>,
    rules: &[Rule],
    snapshot: &Snapshot,
    evaluated: &Evaluated,
) -> Vec<NewFinding> {
    let mut found = Vec::new();
    let mut errors: BTreeMap<Ulid, Vec<String>> = BTreeMap::new();
    let mut costly: BTreeMap<Ulid, Vec<String>> = BTreeMap::new();
    for (thing, index, result) in &evaluated.outcomes {
        let rule = &rules[*index];
        let Some(record) = snapshot.record(*thing) else {
            continue;
        };
        match result {
            Outcome::Skip | Outcome::Pass => {}
            Outcome::Fail => found.push(NewFinding {
                thing: record.id.clone(),
                rule: rule.key.clone(),
                level: rule.level,
                message: compile::message(rule, scope.words, record),
            }),
            Outcome::Error(message) => errors
                .entry(*thing)
                .or_default()
                .push(format!("{}: {message}", rule.key)),
            Outcome::CostExceeded => costly.entry(*thing).or_default().push(rule.key.clone()),
        }
    }
    for (rule, merged) in [
        (finding_rule::RULE_ERROR, errors),
        (finding_rule::RULE_COST_EXCEEDED, costly),
    ] {
        for (thing, parts) in merged {
            if let Some(record) = snapshot.record(thing) {
                let message = if rule == finding_rule::RULE_ERROR {
                    parts.join("; ")
                } else {
                    format!("the evaluation exceeded its budget: {}", parts.join(", "))
                };
                found.push(NewFinding {
                    thing: record.id.clone(),
                    rule: rule.to_owned(),
                    level: Level::Warning,
                    message,
                });
            }
        }
    }
    found
}

/// Runs the rules for the impact set on the branch of the transaction,
/// stores the findings and returns what changed.
///
/// The time limit is `rules.command_timeout` for a command and
/// `join.rules_timeout` for a join. A command gives `rule.cost-exceeded`
/// for the records that it did not check; a join fails with
/// `409 join.rules-timeout`.
pub async fn run(cx: &mut WriteCx<'_>, impact: &Impact) -> Result<FindingsDelta> {
    let joining = cx.command.is_none() && cx.on_main() && !impact.full;
    let limit = if impact.full {
        None
    } else if joining {
        Some(cx.engine.config.join.rules_timeout)
    } else {
        Some(cx.engine.config.rules.command_timeout)
    };
    let overlay = if cx.on_main() {
        BTreeSet::new()
    } else {
        overlay_words(cx.conn, cx.space.id, cx.branch.id).await?
    };
    let first_seq = cx.events.first().map(|e| e.seq);
    let now = cx.now();
    let packs: Vec<_> = cx.engine.packs.of_space(&cx.space.packs).cloned().collect();
    let mut affected: BTreeSet<Ulid> = BTreeSet::new();
    if !impact.full && !impact.things.is_empty() {
        let changed: Vec<Ulid> = impact.things.iter().copied().collect();
        for pack in &packs {
            affected.extend(pack.affected(cx, &changed).await?);
        }
    }
    let (mut found, checked, gone, closed) = {
        let scope = Scope::new(
            cx.engine,
            cx.space,
            &cx.space_name,
            cx.branch,
            cx.main,
            &*cx.words,
            now,
        );
        let compiled = compile::rules(
            scope.engine.rules.as_ref(),
            scope.words,
            scope.space_name,
            &overlay,
        );
        let rules = Arc::new(compiled.run);
        let mut targets = impact::targets(cx.conn, &scope, &rules, impact, first_seq).await?;
        targets.things.extend(
            affected
                .iter()
                .filter(|thing| !targets.gone.contains(*thing)),
        );
        let calls = rules
            .iter()
            .flat_map(Rule::calls)
            .cloned()
            .collect::<Vec<_>>();
        let things: Vec<Ulid> = targets.things.iter().copied().collect();
        let mut reader = scope.reader();
        let snapshot = loader::load(
            cx.conn,
            &mut reader,
            &scope.view,
            &calls,
            &things,
            vec![],
            0,
        );
        let snapshot = Arc::new(snapshot.await?);
        let evaluated = evaluate(&scope, &rules, &snapshot, &things, limit).await?;
        if joining && !evaluated.unchecked.is_empty() {
            let names: Vec<String> = evaluated
                .unchecked
                .iter()
                .filter_map(|t| snapshot.record(*t).map(|r| r.id.to_string()))
                .collect();
            return Err(Problem::new(Code::JoinRulesTimeout)
                .detail(format!("{} records were not checked", names.len()))
                .with("things", names));
        }
        let mut found = findings_of(&scope, &rules, &snapshot, &evaluated);
        for thing in &evaluated.unchecked {
            if let Some(record) = snapshot.record(*thing) {
                found.push(NewFinding {
                    thing: record.id.clone(),
                    rule: finding_rule::RULE_COST_EXCEEDED.to_owned(),
                    level: Level::Warning,
                    message: "the rule run reached its time limit before this record".into(),
                });
            }
        }
        // A rule that does not pass its check gives a finding for each
        // record that it runs for. A `stop` one fails closed: each change
        // of such a record on main stops, also when main has the finding.
        let mut closed = Vec::new();
        for record in things.iter().filter_map(|t| snapshot.record(*t)) {
            for broken in compiled.broken.iter().filter(|b| b.applies_to(record)) {
                let finding = NewFinding {
                    thing: record.id.clone(),
                    rule: broken.key.clone(),
                    level: broken.level,
                    message: broken.message(),
                };
                if broken.level == Level::Stop && impact.things.contains(&record.id.ulid) {
                    closed.push(finding.clone());
                }
                found.push(finding);
            }
        }
        (found, targets.things, targets.gone, closed)
    };
    let things: Vec<Ulid> = checked.iter().copied().collect();
    for pack in packs {
        for finding in pack.findings(cx, &things).await? {
            found.push(NewFinding {
                thing: finding.thing,
                rule: finding.rule,
                level: finding.level,
                message: finding.message,
            });
        }
    }
    let head = cx.lock.head();
    let mut delta = findings::store(
        cx.conn,
        &findings::Target {
            space: cx.space.id,
            branch: cx.branch.id,
            main: cx.main,
            first_seq: head,
        },
        &checked,
        &gone,
        found,
    )
    .await?;
    if cx.on_main() && !impact.full {
        for finding in closed {
            let known = delta
                .added
                .iter()
                .any(|f| f.thing == finding.thing && f.rule == finding.rule);
            if !known {
                delta.added.push(Finding {
                    thing: finding.thing,
                    rule: finding.rule,
                    level: finding.level,
                    message: finding.message,
                    first_seq: head,
                });
            }
        }
    }
    Ok(delta)
}

/// The problem of a command batch on main whose delta adds a `stop`
/// finding: `422 rule.stop` with the findings. `None` when the delta adds
/// no `stop` finding.
pub fn stop_problem(delta: &FindingsDelta) -> Option<Problem> {
    let stops: Vec<&Finding> = delta
        .added
        .iter()
        .filter(|f| f.level == Level::Stop)
        .collect();
    if stops.is_empty() {
        return None;
    }
    let detail = stops
        .iter()
        .map(|f| format!("{} on {}: {}", f.rule, f.thing, f.message))
        .collect::<Vec<_>>()
        .join("; ");
    Some(
        Problem::new(Code::RuleStop)
            .detail(detail)
            .with("findings", serde_json::to_value(&stops).unwrap_or_default()),
    )
}

/// The time between two full runs of a space.
pub const FULL_RUN_EVERY: Duration = Duration::from_secs(24 * 3600);

impl Engine {
    /// The spaces whose last full rule run is older than
    /// [`FULL_RUN_EVERY`], or that had none.
    pub async fn rules_due(&self) -> Result<Vec<SpaceName>> {
        let mut conn = self.pool.acquire().await.db()?;
        let since = self.clock.now() - SignedDuration::try_from(FULL_RUN_EVERY).unwrap_or(days(1));
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT s.name FROM space s LEFT JOIN rule_run r ON r.space = s.id \
             WHERE r.full_at IS NULL OR r.full_at <= $1 ORDER BY s.name",
        )
        .bind(since)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        names
            .iter()
            .map(|n| {
                n.parse()
                    .map_err(|_| Problem::internal(format!("bad space name {n}")))
            })
            .collect()
    }

    /// The full rule run of main of a space: all rules for all records. It
    /// replaces the findings of main and notes the run in `rule_run`.
    pub async fn rules_full_run(
        &self,
        actor: &bembel_core::Actor,
        space: &SpaceName,
    ) -> Result<FindingsDelta> {
        self.write(actor, space, &bembel_core::BranchSel::Main, false, |cx| {
            Box::pin(async {
                let mut delta = run(cx, &Impact::full()).await?;
                let standing = standing::run(cx).await?;
                delta.added.extend(standing.added);
                delta.cleared.extend(standing.cleared);
                sqlx::query(
                    "INSERT INTO rule_run (space, full_at, seq) VALUES ($1, $2, $3) \
                 ON CONFLICT (space) DO UPDATE SET full_at = EXCLUDED.full_at, seq = EXCLUDED.seq",
                )
                .bind(cx.space.id)
                .bind(cx.engine.clock.now())
                .bind(cx.lock.head())
                .execute(&mut *cx.conn)
                .await
                .db()?;
                Ok(delta)
            })
        })
        .await
    }
}
