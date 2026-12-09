//! The join. See `design/branch-and-join#join-transaction`.
//!
//! The join runs the join steps again under the sequence lock of the
//! space and commits them. When the read set of the approved forecast
//! changed and the new hash differs, the join rolls back with
//! `409 join.stale` and a second transaction sets the branch back to
//! `review`. The same happens when the steps ask for four eyes and the
//! approver took part in the branch.

use bembel_core::branch::{BranchState, JoinResult};
use bembel_core::dto::branches::JoinRequest;
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, SpaceName};
use bembel_core::space::JoinPolicy;
use bembel_core::{Actor, BranchSel, Code, Permission, Problem, Result, limits};
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};

use crate::branches::{
    branch_in, drop_branch_rows, emit_on, not_main, set_state, state_of, wrong_state,
};
use crate::engine::Engine;
use crate::forecast::{RuleRun, RulesStep, run_steps};
use crate::gates::settings;
use crate::review::{
    approval_of, check_approver, check_current, forecast_of, new_warnings, person_only,
    record_approval, require_clean, took_part,
};
use crate::write::WriteCx;

/// The stored result of a joined branch: the payload of `branch.joined`.
async fn joined_result(conn: &mut Conn, branch: &BranchRow) -> Result<JoinResult> {
    let (payload,): (Value,) = sqlx::query_as(
        "SELECT payload FROM event WHERE space = $1 AND branch = $2 AND type = 'branch.joined'",
    )
    .bind(branch.space)
    .bind(branch.id)
    .fetch_one(conn)
    .await
    .db()?;
    let number = |name: &str| {
        payload
            .get(name)
            .and_then(Value::as_i64)
            .ok_or_else(|| Problem::internal(format!("branch.joined without {name}")))
    };
    Ok(JoinResult {
        branch: BranchId::from_uuid(branch.id),
        first_seq: number("first_seq")?,
        last_seq: number("last_seq")?,
        words_version: number("words_version")?,
    })
}

impl Engine {
    /// `branches.join`: writes the merged result of an approved branch into
    /// main. Under the policy `owner` a valid approver approves and joins
    /// in one call.
    pub async fn join(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: JoinRequest,
    ) -> Result<JoinResult> {
        self.join_with(actor, space, branch, input, &RuleRun).await
    }

    /// `branches.join` with a given rules step. The meter counts each
    /// join with its result and its duration.
    pub async fn join_with(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: JoinRequest,
        rules: &dyn RulesStep,
    ) -> Result<JoinResult> {
        let started = std::time::Instant::now();
        let result = self.join_steps(actor, space, branch, input, rules).await;
        self.meter
            .join(space, crate::meter::result_of(&result), started.elapsed());
        result
    }

    async fn join_steps(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: JoinRequest,
        rules: &dyn RulesStep,
    ) -> Result<JoinResult> {
        person_only(actor)?;
        self.require(actor, Some(space), Permission::JoinApprove)
            .await?;
        // A stale join rolls the steps back; then the branch goes back.
        let outcome = self
            .write(actor, space, &BranchSel::Main, false, |cx| {
                Box::pin(async { join_body(cx, branch, &input.forecast_hash, rules).await })
            })
            .await;
        match outcome {
            Err(problem) if problem.code == Code::JoinStale => {
                let four_eyes = problem.extra.get("four_eyes") == Some(&Value::Bool(true));
                let hash = four_eyes.then_some(input.forecast_hash.as_str());
                self.back_to_review(actor, space, branch, hash).await?;
                Err(problem)
            }
            other => other,
        }
    }

    /// Sets a branch with a stale approval back to `review` and voids the
    /// approval. `four_eyes`: the hash of a stored forecast that asks for
    /// four eyes after this call.
    async fn back_to_review(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        four_eyes: Option<&str>,
    ) -> Result<()> {
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let row = branch_in(cx, branch).await?;
                sqlx::query("DELETE FROM approval WHERE branch = $1")
                    .bind(row.id)
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
                if let Some(hash) = four_eyes.and_then(|h| hex::decode(h).ok()) {
                    sqlx::query(
                        "UPDATE forecast SET four_eyes = true WHERE branch = $1 AND hash = $2",
                    )
                    .bind(row.id)
                    .bind(hash)
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
                }
                if state_of(&row)? == BranchState::Approved {
                    set_state(cx.conn, row.id, BranchState::Review).await?;
                }
                Ok(())
            })
        })
        .await
    }
}

/// The body of the join transaction on main.
async fn join_body(
    cx: &mut WriteCx<'_>,
    branch: &BranchSel,
    hash: &str,
    rules: &dyn RulesStep,
) -> Result<JoinResult> {
    let limit = format!("{}ms", cx.engine.config.join.timeout.as_millis());
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(limit)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    let row = branch_in(cx, branch).await?;
    not_main(&row, "join")?;
    match state_of(&row)? {
        BranchState::Joined => return joined_result(cx.conn, &row).await,
        BranchState::Closed => return Err(wrong_state(&row, "a closed branch never joins")),
        _ => {}
    }
    let forecast = forecast_of(cx, row.id, hash).await?;
    let approval = approval_of(cx, row.id).await?;
    match &approval {
        Some(a) if hex::encode(&a.hash) == hash => {}
        Some(a) => {
            // A request for another hash leaves the approval as it is.
            return Err(Problem::validation(
                "/forecast_hash",
                "the approval binds to another forecast hash",
            )
            .with("approved_hash", hex::encode(&a.hash)));
        }
        None => {
            // Approve and join in one call: policy `owner` only.
            let owner = settings(cx)?.join_policy == JoinPolicy::Owner && !forecast.four_eyes;
            if !owner {
                return Err(wrong_state(&row, "the branch needs an approval"));
            }
            check_current(cx, &row, &forecast).await?;
            require_clean(&forecast)?;
            check_approver(cx, &row, &forecast).await?;
            let warnings = new_warnings(&forecast);
            record_approval(cx, &row, &forecast, &warnings, None).await?;
        }
    }

    let first_seq = cx.lock.head() + 1;
    let row = state::branch(cx.conn, row.id)
        .await
        .db()?
        .ok_or_else(|| Problem::internal("the branch is gone"))?;
    let steps = run_steps(cx, &row, rules).await?;
    if steps.hash != hash {
        return Err(Problem::new(Code::JoinStale)
            .detail("main or the branch changed since the approval")
            .with("forecast_hash", steps.hash));
    }
    // Four eyes is not part of the hash: main can gain values of a word
    // that the branch retires.
    let approver = approval
        .as_ref()
        .map_or(cx.actor.subject.uuid(), |a| a.approver);
    if steps.four_eyes && took_part(cx, &row, approver).await? {
        return Err(Problem::new(Code::JoinStale)
            .detail("the join needs four eyes; the approver took part in the branch")
            .with("four_eyes", true));
    }
    let checked = bembel_core::branch::Forecast {
        branch: BranchId::from_uuid(row.id),
        hash: steps.hash.clone(),
        result: steps.result.clone(),
        counts: steps.counts,
        four_eyes: steps.four_eyes,
        read_set: steps.read_set.clone(),
        created_at: cx.now(),
    };
    require_clean(&checked)?;

    // Proposed things without a record on main are gone.
    sqlx::query(
        "UPDATE thing SET state = 'discarded', branch = NULL WHERE branch = $1 AND state = 'proposed'",
    )
    .bind(row.id)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    drop_branch_rows(cx, row.id).await?;
    let words_version = if steps.words_changed {
        let (version,): (i64,) = sqlx::query_as(
            "UPDATE space SET words_version = words_version + 1 WHERE id = $1 RETURNING words_version",
        )
        .bind(cx.space.id)
        .fetch_one(&mut *cx.conn)
        .await
        .db()?;
        version
    } else {
        cx.lock.words_version()
    };
    let last_seq = cx.lock.head() + 1;
    sqlx::query("UPDATE branch SET state = 'joined', joined_seq = $2 WHERE id = $1")
        .bind(row.id)
        .bind(last_seq)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    let (fqdns, fqdns_truncated) = joined_fqdns(cx, first_seq).await?;
    let payload = json!({
        "forecast_hash": steps.hash,
        "first_seq": first_seq,
        "last_seq": last_seq,
        "words_version": words_version,
        "counts": steps.counts,
        "fqdns": fqdns,
        "fqdns_truncated": fqdns_truncated,
    });
    let joined = emit_on(cx, &row, EventType::BranchJoined, None, None, payload).await?;
    cx.events.push(joined);
    write_outbox(cx, first_seq).await?;
    Ok(JoinResult {
        branch: BranchId::from_uuid(row.id),
        first_seq,
        last_seq,
        words_version,
    })
}

/// The `fqdn` keys of the things that the events of the join changed, in
/// order, at most [`limits::JOINED_FQDNS`]. A job that the event starts
/// passes them as `limit`. The flag says that more exist. Only things with
/// their home in the space count: a reader of the event reads them.
async fn joined_fqdns(cx: &mut WriteCx<'_>, first_seq: i64) -> Result<(Vec<String>, bool)> {
    let things: Vec<uuid::Uuid> = cx
        .events
        .iter()
        .filter(|e| e.seq >= first_seq)
        .filter_map(|e| e.thing.as_ref().map(|t| t.uuid()))
        .collect();
    if things.is_empty() {
        return Ok((Vec::new(), false));
    }
    let mut fqdns: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT k.value FROM thing_key k JOIN thing t ON t.ulid = k.thing \
         WHERE k.name = 'fqdn' AND k.thing = ANY($1) AND t.home_space = $3 \
         ORDER BY k.value LIMIT $2",
    )
    .bind(&things)
    .bind(limits::JOINED_FQDNS as i64 + 1)
    .bind(cx.space.id)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let truncated = fqdns.len() > limits::JOINED_FQDNS;
    fqdns.truncate(limits::JOINED_FQDNS);
    Ok((fqdns, truncated))
}

/// Writes the outbox rows of the events of the join.
async fn write_outbox(cx: &mut WriteCx<'_>, first_seq: i64) -> Result<()> {
    let config = &cx.engine.config;
    for event in cx.events.iter().filter(|e| e.seq >= first_seq) {
        let cloud = event.to_cloud_event(&config.instance, &config.public_url);
        let value = serde_json::to_value(&cloud).map_err(Problem::internal)?;
        state::append_outbox(cx.conn, cx.space.id, event.seq, &value)
            .await
            .db()?;
    }
    Ok(())
}
