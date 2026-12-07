//! Review: request, approve, reject. See `design/branch-and-join#review`.

use bembel_core::branch::{Approval, Branch, BranchState, Forecast, Visibility};
use bembel_core::dto::branches::{ApproveRequest, Reason, ReviewRequest};
use bembel_core::event::EventType;
use bembel_core::id::{BranchId, SpaceName};
use bembel_core::record::{FindingKey, Level};
use bembel_core::space::JoinPolicy;
use bembel_core::{
    Actor, BranchSel, Code, Permission, Problem, Result, SubjectId, SubjectKind, Timestamp,
};
use bembel_store::DbResultExt;
use bembel_store::state::BranchRow;
use serde_json::json;
use uuid::Uuid;

use crate::branches::{
    agent_owns, branch_in, emit_on, load_branch, not_main, set_state, state_of, wrong_state,
};
use crate::engine::Engine;
use crate::forecast::{overlay_stamp, stored_forecast};
use crate::gates::settings;
use crate::write::WriteCx;

/// Refuses an agent or a service as approver.
pub(crate) fn person_only(actor: &Actor) -> Result<()> {
    if actor.kind() == SubjectKind::Person {
        Ok(())
    } else {
        Err(Problem::new(Code::JoinApproverKind)
            .detail("agents and services never approve and never join"))
    }
}

/// Refuses a forecast with a conflict, a closed gate or a new `stop`
/// finding.
pub(crate) fn require_clean(forecast: &Forecast) -> Result<()> {
    let result = &forecast.result;
    if !result.conflicts.is_empty() {
        return Err(Problem::new(Code::JoinConflicts).detail(format!(
            "the forecast has {} conflicts",
            result.conflicts.len()
        )));
    }
    if result.findings.new.iter().any(|f| f.level == Level::Stop) {
        return Err(Problem::new(Code::JoinStopFindings));
    }
    if result.gates.iter().any(|g| !g.passes) {
        return Err(Problem::new(Code::JoinGateClosed));
    }
    Ok(())
}

/// The new warnings of a forecast.
pub(crate) fn new_warnings(forecast: &Forecast) -> Vec<FindingKey> {
    let mut keys: Vec<FindingKey> = forecast
        .result
        .findings
        .new
        .iter()
        .filter(|f| f.level == Level::Warning)
        .map(|f| f.key())
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Checks that the approver may approve the branch under the policy of
/// the space and of the forecast.
pub(crate) async fn check_approver(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    forecast: &Forecast,
) -> Result<()> {
    person_only(cx.actor)?;
    let four_eyes = forecast.four_eyes || settings(cx)?.join_policy == JoinPolicy::FourEyes;
    if !four_eyes {
        return Ok(());
    }
    let me = cx.actor.subject.uuid();
    let (took_part,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM event WHERE space = $1 AND branch = $2 \
         AND command IS NOT NULL AND (actor = $3 OR acts_for = $3))",
    )
    .bind(cx.space.id)
    .bind(branch.id)
    .bind(me)
    .fetch_one(&mut *cx.conn)
    .await
    .db()?;
    if branch.author == Some(me) || branch.acts_for == Some(me) || took_part {
        return Err(Problem::new(Code::JoinSelfApproval)
            .detail("under four-eyes the approver took no part in the branch"));
    }
    Ok(())
}

/// Checks that the overlay of the branch did not change since the
/// forecast.
pub(crate) async fn check_current(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    forecast: &Forecast,
) -> Result<()> {
    let stamp = overlay_stamp(cx.conn, cx.space.id, branch.id).await?;
    if forecast.read_set.get("branch") == Some(&stamp) {
        Ok(())
    } else {
        Err(Problem::new(Code::JoinStale).detail("the branch changed since the forecast"))
    }
}

/// Loads the stored forecast of a branch with the hash, or `422`.
pub(crate) async fn forecast_of(
    cx: &mut WriteCx<'_>,
    branch: Uuid,
    hash: &str,
) -> Result<Forecast> {
    stored_forecast(cx.conn, branch, hash)
        .await?
        .ok_or_else(|| {
            Problem::validation(
                "/forecast_hash",
                "the branch has no forecast with this hash",
            )
        })?
        .answer(branch)
}

/// Stores the approval of the actor and sets the branch to `approved`.
pub(crate) async fn record_approval(
    cx: &mut WriteCx<'_>,
    branch: &BranchRow,
    forecast: &Forecast,
    accepted: &[FindingKey],
    note: Option<&str>,
) -> Result<Approval> {
    let at: Timestamp = cx.now();
    let hash = hex::decode(&forecast.hash).map_err(Problem::internal)?;
    sqlx::query("DELETE FROM approval WHERE branch = $1")
        .bind(branch.id)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    sqlx::query(
        "INSERT INTO approval (branch, hash, approver, accepted, note, at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(branch.id)
    .bind(hash)
    .bind(cx.actor.subject.uuid())
    .bind(serde_json::to_value(accepted).map_err(Problem::internal)?)
    .bind(note)
    .bind(at)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    set_state(cx.conn, branch.id, BranchState::Approved).await?;
    let payload = json!({"forecast_hash": forecast.hash, "accepted": accepted, "note": note});
    emit_on(cx, branch, EventType::BranchApproved, None, None, payload).await?;
    Ok(Approval {
        branch: BranchId::from_uuid(branch.id),
        forecast_hash: forecast.hash.clone(),
        approver: cx.actor.subject,
        accepted: accepted.to_vec(),
        at,
    })
}

/// The stored approval of a branch.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct ApprovalRow {
    pub hash: Vec<u8>,
    pub approver: Uuid,
    pub approver_kind: Option<String>,
    pub accepted: serde_json::Value,
    pub at: Timestamp,
}

impl ApprovalRow {
    pub fn answer(&self, branch: Uuid) -> Result<Approval> {
        let kind = match &self.approver_kind {
            Some(kind) => kind.parse().map_err(Problem::internal)?,
            None => SubjectKind::Person,
        };
        Ok(Approval {
            branch: BranchId::from_uuid(branch),
            forecast_hash: hex::encode(&self.hash),
            approver: SubjectId::new(kind, bembel_core::id::from_uuid(self.approver)),
            accepted: serde_json::from_value(self.accepted.clone()).map_err(Problem::internal)?,
            at: self.at,
        })
    }
}

/// The approval of a branch, if any.
pub(crate) async fn approval_of(cx: &mut WriteCx<'_>, branch: Uuid) -> Result<Option<ApprovalRow>> {
    sqlx::query_as(
        "SELECT a.hash, a.approver, s.kind AS approver_kind, a.accepted, a.at FROM approval a \
         LEFT JOIN subject s ON s.id = a.approver WHERE a.branch = $1",
    )
    .bind(branch)
    .fetch_optional(&mut *cx.conn)
    .await
    .db()
}

impl Engine {
    /// `branches.request-review`: an open branch goes to `review`. A
    /// private branch becomes visible to the space.
    pub async fn request_review(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: ReviewRequest,
    ) -> Result<Branch> {
        self.require(actor, Some(space), Permission::JoinRequest)
            .await?;
        let id = self
            .write(actor, space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let row = branch_in(cx, branch).await?;
                    not_main(&row, "review")?;
                    agent_owns(cx.actor, &row, Permission::JoinRequest)?;
                    match state_of(&row)? {
                        BranchState::Open => {}
                        BranchState::Review => return Ok(row.id),
                        _ => return Err(wrong_state(&row, "only an open branch goes to review")),
                    }
                    sqlx::query(
                        "UPDATE branch SET state = 'review', visibility = $2 WHERE id = $1",
                    )
                    .bind(row.id)
                    .bind(Visibility::Space.as_str())
                    .execute(&mut *cx.conn)
                    .await
                    .db()?;
                    let payload = json!({"note": input.note});
                    emit_on(
                        cx,
                        &row,
                        EventType::BranchReviewRequested,
                        None,
                        None,
                        payload,
                    )
                    .await?;
                    Ok(row.id)
                })
            })
            .await?;
        self.branch_answer(id).await
    }

    /// `branches.approve`: binds an approval to a forecast hash.
    pub async fn approve(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: ApproveRequest,
    ) -> Result<Approval> {
        person_only(actor)?;
        self.require(actor, Some(space), Permission::JoinApprove)
            .await?;
        self.write(actor, space, &BranchSel::Main, false, |cx| {
            Box::pin(async {
                let row = branch_in(cx, branch).await?;
                not_main(&row, "approval")?;
                let state = state_of(&row)?;
                if state == BranchState::Approved
                    && let Some(approval) = approval_of(cx, row.id).await?
                    && hex::encode(&approval.hash) == input.forecast_hash
                {
                    return approval.answer(row.id);
                }
                if !matches!(state, BranchState::Review | BranchState::Approved) {
                    return Err(wrong_state(&row, "request a review first"));
                }
                let forecast = forecast_of(cx, row.id, &input.forecast_hash).await?;
                check_current(cx, &row, &forecast).await?;
                require_clean(&forecast)?;
                let warnings = new_warnings(&forecast);
                let missing: Vec<String> = warnings
                    .iter()
                    .filter(|w| !input.accept.contains(w))
                    .map(|w| format!("{} {}", w.thing, w.rule))
                    .collect();
                if !missing.is_empty() {
                    return Err(Problem::validation(
                        "/accept",
                        format!("accept each new warning: {}", missing.join(", ")),
                    ));
                }
                check_approver(cx, &row, &forecast).await?;
                record_approval(cx, &row, &forecast, &warnings, input.note.as_deref()).await
            })
        })
        .await
    }

    /// `branches.reject`: a branch in review goes back to `open`.
    pub async fn reject(
        &self,
        actor: &Actor,
        space: &SpaceName,
        branch: &BranchSel,
        input: Reason,
    ) -> Result<Branch> {
        person_only(actor)?;
        self.require(actor, Some(space), Permission::JoinApprove)
            .await?;
        let id = self
            .write(actor, space, &BranchSel::Main, false, |cx| {
                Box::pin(async {
                    let row = branch_in(cx, branch).await?;
                    not_main(&row, "review")?;
                    match state_of(&row)? {
                        BranchState::Review | BranchState::Approved => {}
                        BranchState::Open => return Ok(row.id),
                        _ => return Err(wrong_state(&row, "only a branch in review is rejected")),
                    }
                    sqlx::query("DELETE FROM approval WHERE branch = $1")
                        .bind(row.id)
                        .execute(&mut *cx.conn)
                        .await
                        .db()?;
                    set_state(cx.conn, row.id, BranchState::Open).await?;
                    let payload = json!({"reason": input.reason});
                    emit_on(cx, &row, EventType::BranchRejected, None, None, payload).await?;
                    Ok(row.id)
                })
            })
            .await?;
        self.branch_answer(id).await
    }

    /// The contract form of a branch by id.
    pub(crate) async fn branch_answer(&self, id: Uuid) -> Result<Branch> {
        let mut conn = self.pool.acquire().await.db()?;
        load_branch(&mut conn, id)
            .await?
            .ok_or_else(|| Problem::internal("the branch is gone"))?
            .answer()
    }
}
