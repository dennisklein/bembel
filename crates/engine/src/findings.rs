//! Findings: store and list. See `design/rules#findings-and-tasks`.
//!
//! Main holds the findings of each of its records. A branch holds the
//! findings of the records that its runs checked, and lists them in
//! `finding_scope`; for the other records it sees the findings of main.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::rules::FindingsQuery;
use bembel_core::id::{SpaceName, ThingId, Ulid, WordName, to_uuid};
use bembel_core::record::{Finding, FindingKey, FindingsDelta, Level, finding_rule};
use bembel_core::value::REDACTED;
use bembel_core::word::WordType;
use bembel_core::{Actor, BranchSel, Page, PageParams, Problem, Result, Values};
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use uuid::Uuid;

use crate::branches;
use crate::engine::Engine;
use crate::read::is_redacted;
use crate::wordset::WordSet;

/// Findings that other code than the rule run makes and clears.
pub const NOT_OWNED: [&str; 3] = [
    finding_rule::DRIFT,
    finding_rule::FACET_ORPHAN,
    finding_rule::REF_RETIRED,
];

/// A finding of a run, before it has its `first_seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFinding {
    pub thing: ThingId,
    pub rule: String,
    pub level: Level,
    pub message: String,
}

/// Where a run stores its findings.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub space: i16,
    pub branch: Uuid,
    pub main: Uuid,
    /// The `seq` of a new finding.
    pub first_seq: i64,
}

type Row = (Uuid, String, String, String, String, i64);

fn finding_of(row: &Row) -> Result<Finding> {
    let (_, id_text, rule, level, message, first_seq) = row;
    let fault = || Problem::internal(format!("finding of {id_text}: bad row"));
    Ok(Finding {
        thing: id_text.parse().map_err(|_| fault())?,
        rule: rule.clone(),
        level: level.parse().map_err(|_| fault())?,
        message: message.clone(),
        first_seq: *first_seq,
    })
}

fn not_owned() -> Vec<String> {
    NOT_OWNED.iter().map(|s| (*s).to_owned()).collect()
}

/// The forms in which a message can show a value: a string as it is and
/// in its JSON form, another value in its JSON form.
pub(crate) fn value_texts(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => {
            let json = value.to_string();
            let quoted = json[1..json.len() - 1].to_owned();
            vec![text.clone(), quoted]
        }
        other => vec![other.to_string()],
    }
}

/// The texts of the `sensitive` and `secret-ref` values of a value map. A
/// field counts when one of the word sets marks it.
pub(crate) fn hidden_texts(values: &Values, sets: &[&WordSet], out: &mut BTreeSet<String>) {
    for (path, value) in values {
        if sets.iter().any(|words| is_redacted(words, path)) {
            out.extend(value_texts(value));
        }
    }
}

/// The texts of the `sensitive` and `secret-ref` values of records, as
/// the branches hold them.
pub(crate) async fn record_texts(
    conn: &mut Conn,
    space: i16,
    branches: &[Uuid],
    things: &[Uuid],
    sets: &[&WordSet],
) -> Result<BTreeSet<String>> {
    let mut texts = BTreeSet::new();
    if things.is_empty() {
        return Ok(texts);
    }
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT vals FROM record WHERE space = $1 AND branch = ANY($2) AND thing = ANY($3)",
    )
    .bind(space)
    .bind(branches)
    .bind(things)
    .fetch_all(conn)
    .await
    .db()?;
    for row in rows {
        let values: Values = serde_json::from_value(row).map_err(Problem::internal)?;
        hidden_texts(&values, sets, &mut texts);
    }
    Ok(texts)
}

/// Replaces each hidden text in the messages with `"[redacted]"`. A message
/// of a rule can quote a value: an evaluation error (`rule.error`) quotes
/// the values that it could not use.
pub(crate) fn redact_messages<'a>(
    messages: impl IntoIterator<Item = &'a mut String>,
    hidden: BTreeSet<String>,
) {
    // The longest text first, so that a text inside another one does not
    // leave a part of the other.
    let mut hidden: Vec<String> = hidden.into_iter().filter(|t| !t.is_empty()).collect();
    hidden.sort_by_key(|text| std::cmp::Reverse(text.len()));
    for message in messages {
        for text in &hidden {
            if message.contains(text.as_str()) {
                *message = message.replace(text.as_str(), REDACTED);
            }
        }
    }
}

/// True when the text is the key `team/name@release` of a rule that one
/// of the word sets holds.
fn is_rule_key(text: &str, sets: &[&WordSet]) -> bool {
    let Some((name, release)) = text.split_once('@') else {
        return false;
    };
    let (Ok(name), Ok(release)) = (name.parse::<WordName>(), release.parse::<u32>()) else {
        return false;
    };
    sets.iter().any(|words| {
        words
            .get(&name)
            .is_some_and(|w| w.wtype == WordType::Rule && w.release == release)
    })
}

/// Replaces the error texts of `rule.error` findings with `"[redacted]"`.
/// An evaluation error can quote a value of each record that the rule
/// reads: a reference, a facet, a parent. The finding does not tell which
/// records these are, so the whole error text goes. The keys of the rules
/// stay; a part that does not start with a known rule key goes as well.
pub(crate) fn redact_errors<'a>(
    findings: impl IntoIterator<Item = &'a mut Finding>,
    sets: &[&WordSet],
) {
    for finding in findings {
        if finding.rule != finding_rule::RULE_ERROR {
            continue;
        }
        // The run joins the errors of a record as `<key>: <error>; ...`.
        let mut keys: Vec<&str> = Vec::new();
        for part in finding.message.split("; ") {
            if let Some((key, _)) = part.split_once(": ")
                && is_rule_key(key, sets)
                && !keys.contains(&key)
            {
                keys.push(key);
            }
        }
        finding.message = if keys.is_empty() {
            REDACTED.to_owned()
        } else {
            keys.iter()
                .map(|key| format!("{key}: {REDACTED}"))
                .collect::<Vec<_>>()
                .join("; ")
        };
    }
}

/// Redacts the messages of findings for an agent: the `sensitive` and
/// `secret-ref` values of the records of the findings, as the branch and
/// main hold them, give `"[redacted]"`, and so does the error text of a
/// `rule.error` finding.
pub(crate) async fn redact_findings(
    conn: &mut Conn,
    space: i16,
    branches: &[Uuid],
    sets: &[&WordSet],
    findings: &mut [Finding],
) -> Result<()> {
    let things: Vec<Uuid> = findings.iter().map(|f| f.thing.uuid()).collect();
    let texts = record_texts(conn, space, branches, &things, sets).await?;
    redact_messages(findings.iter_mut().map(|f| &mut f.message), texts);
    redact_errors(findings.iter_mut(), sets);
    Ok(())
}

/// The things of `things` that the branch checked before.
async fn in_scope(conn: &mut Conn, target: &Target, things: &[Uuid]) -> Result<BTreeSet<Uuid>> {
    if target.branch == target.main {
        return Ok(things.iter().copied().collect());
    }
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT thing FROM finding_scope WHERE space = $1 AND branch = $2 AND thing = ANY($3)",
    )
    .bind(target.space)
    .bind(target.branch)
    .bind(things)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().collect())
}

/// The findings of a run's rules that the branch sees for the things.
async fn baseline(conn: &mut Conn, target: &Target, things: &[Uuid]) -> Result<Vec<Row>> {
    let scoped: Vec<Uuid> = in_scope(conn, target, things).await?.into_iter().collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT f.thing, t.id_text, f.rule, f.level, f.message, f.first_seq \
         FROM finding f JOIN thing t ON t.ulid = f.thing \
         WHERE f.space = $1 AND f.thing = ANY($4) AND NOT (f.rule = ANY($5)) \
         AND ((f.branch = $2 AND f.thing = ANY($6)) \
           OR (f.branch = $3 AND $2 <> $3 AND NOT (f.thing = ANY($6))))",
    )
    .bind(target.space)
    .bind(target.branch)
    .bind(target.main)
    .bind(things)
    .bind(not_owned())
    .bind(&scoped)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows)
}

/// Replaces the findings of the checked and the gone things with the new
/// findings of the run, and returns the delta to what the branch saw.
///
/// On main, a finding of a thing that the run did not check (a pack can
/// give one, for example for the rack of a checked device) replaces only
/// the finding of the same rule. Only a full run clears such a finding.
/// On a branch, the run ignores these findings.
pub async fn store(
    conn: &mut Conn,
    target: &Target,
    checked: &BTreeSet<Ulid>,
    gone: &BTreeSet<Ulid>,
    found: Vec<NewFinding>,
) -> Result<FindingsDelta> {
    let things: Vec<Uuid> = checked.iter().chain(gone).map(|t| to_uuid(*t)).collect();
    let in_run: BTreeSet<Uuid> = things.iter().copied().collect();
    let extra: BTreeSet<(Uuid, String)> = if target.branch == target.main {
        found
            .iter()
            .map(|new| (new.thing.uuid(), new.rule.clone()))
            .filter(|(thing, rule)| !in_run.contains(thing) && !NOT_OWNED.contains(&rule.as_str()))
            .collect()
    } else {
        BTreeSet::new()
    };
    if things.is_empty() && extra.is_empty() {
        return Ok(FindingsDelta::default());
    }
    let extra_things: Vec<Uuid> = extra
        .iter()
        .map(|(thing, _)| *thing)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut before: BTreeMap<(Uuid, String), Finding> = BTreeMap::new();
    for row in baseline(conn, target, &things).await? {
        before.insert((row.0, row.2.clone()), finding_of(&row)?);
    }
    for row in baseline(conn, target, &extra_things).await? {
        let key = (row.0, row.2.clone());
        if extra.contains(&key) {
            before.insert(key, finding_of(&row)?);
        }
    }
    let mut after: BTreeMap<(Uuid, String), Finding> = BTreeMap::new();
    for new in found {
        let key = (new.thing.uuid(), new.rule.clone());
        if !(in_run.contains(&key.0) || extra.contains(&key))
            || NOT_OWNED.contains(&new.rule.as_str())
        {
            continue;
        }
        let first_seq = before.get(&key).map_or(target.first_seq, |f| f.first_seq);
        let finding = Finding {
            thing: new.thing,
            rule: new.rule,
            level: new.level,
            message: new.message,
            first_seq,
        };
        // Two findings of one rule for one thing: the higher level wins.
        match after.get(&key) {
            Some(old) if old.level >= finding.level => {}
            _ => {
                after.insert(key, finding);
            }
        }
    }
    let mut delta = FindingsDelta::default();
    for (key, finding) in &after {
        if !before.contains_key(key) {
            delta.added.push(finding.clone());
        }
    }
    for (key, finding) in &before {
        if !after.contains_key(key) {
            delta.cleared.push(FindingKey {
                thing: finding.thing.clone(),
                rule: finding.rule.clone(),
            });
        }
    }
    sqlx::query(
        "DELETE FROM finding WHERE space = $1 AND branch = $2 AND thing = ANY($3) \
         AND NOT (rule = ANY($4))",
    )
    .bind(target.space)
    .bind(target.branch)
    .bind(&things)
    .bind(not_owned())
    .execute(&mut *conn)
    .await
    .db()?;
    let (extra_col, extra_rules): (Vec<Uuid>, Vec<String>) = extra.into_iter().unzip();
    sqlx::query(
        "DELETE FROM finding f USING unnest($3::uuid[], $4::text[]) AS x(thing, rule) \
         WHERE f.space = $1 AND f.branch = $2 AND f.thing = x.thing AND f.rule = x.rule",
    )
    .bind(target.space)
    .bind(target.branch)
    .bind(&extra_col)
    .bind(&extra_rules)
    .execute(&mut *conn)
    .await
    .db()?;
    let mut things_col: Vec<Uuid> = Vec::new();
    let mut rules: Vec<String> = Vec::new();
    let mut levels: Vec<String> = Vec::new();
    let mut messages: Vec<String> = Vec::new();
    let mut seqs: Vec<i64> = Vec::new();
    for ((thing, rule), finding) in after {
        things_col.push(thing);
        rules.push(rule);
        levels.push(finding.level.to_string());
        messages.push(finding.message);
        seqs.push(finding.first_seq);
    }
    sqlx::query(
        "INSERT INTO finding (space, branch, thing, rule, level, message, first_seq) \
         SELECT $1, $2, * FROM unnest($3::uuid[], $4::text[], $5::text[], $6::text[], $7::bigint[])",
    )
    .bind(target.space)
    .bind(target.branch)
    .bind(&things_col)
    .bind(&rules)
    .bind(&levels)
    .bind(&messages)
    .bind(&seqs)
    .execute(&mut *conn)
    .await
    .db()?;
    if target.branch != target.main {
        sqlx::query(
            "INSERT INTO finding_scope (space, branch, thing) \
             SELECT $1, $2, unnest($3::uuid[]) ON CONFLICT DO NOTHING",
        )
        .bind(target.space)
        .bind(target.branch)
        .bind(&things)
        .execute(&mut *conn)
        .await
        .db()?;
    }
    delta.added.sort_by_key(|a| a.key());
    delta.cleared.sort();
    Ok(delta)
}

/// Drops the findings of a branch, for example when the branch joins or
/// closes.
pub async fn drop_branch(conn: &mut Conn, space: i16, branch: Uuid) -> Result<()> {
    for statement in [
        "DELETE FROM finding WHERE space = $1 AND branch = $2",
        "DELETE FROM finding_scope WHERE space = $1 AND branch = $2",
    ] {
        sqlx::query(statement)
            .bind(space)
            .bind(branch)
            .execute(&mut *conn)
            .await
            .db()?;
    }
    Ok(())
}

/// A page token: the hex form of the key of the last item, with a filter
/// digest so that a token works only with the same filter.
pub(crate) fn token(filter: &str, key: &[&str]) -> String {
    let text = format!("{}\u{1f}{}", digest(filter), key.join("\u{1f}"));
    hex::encode(text)
}

/// The key of a page token, or `400` for a bad token.
pub(crate) fn untoken(filter: &str, token: &str) -> Result<Vec<String>> {
    let bad = || Problem::invalid_request("the page token is not valid");
    let bytes = hex::decode(token).map_err(|_| bad())?;
    let text = String::from_utf8(bytes).map_err(|_| bad())?;
    let mut parts = text.split('\u{1f}').map(str::to_owned);
    if parts.next().as_deref() != Some(digest(filter).as_str()) {
        return Err(bad());
    }
    Ok(parts.collect())
}

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(text.as_bytes())[..6])
}

impl Engine {
    /// `findings.list`: the findings that a branch sees, by thing and rule.
    /// A private branch of another author gives the `404` of an unknown
    /// branch, as `branches.get` does.
    /// An agent gets `[redacted]` for the `sensitive` and `secret-ref`
    /// values in the messages.
    pub async fn findings_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &FindingsQuery,
    ) -> Result<Page<Finding>> {
        let mut conn = self.pool.acquire().await.db()?;
        let space_row = self.space(&mut conn, space).await?;
        let branch = query.branch.unwrap_or(BranchSel::Main);
        let branch_row = self.branch(&mut conn, &space_row, &branch).await?;
        if !branches::sees(actor, &branch_row) {
            // The same answer as for an unknown branch.
            return Err(Problem::not_found(format!("no branch {branch} in {space}")));
        }
        let main = if branch_row.is_main {
            branch_row.id
        } else {
            bembel_store::state::main_branch(&mut conn, space_row.id)
                .await
                .db()?
                .id
        };
        let page = PageParams {
            page_size: query.page_size,
            page_token: query.page_token.clone(),
        };
        let size = page.size()?;
        let filter = format!(
            "{space}|{branch}|{:?}|{:?}",
            query.level.map(|l| l.to_string()),
            query.thing.as_ref().map(ToString::to_string)
        );
        let (after_thing, after_rule) = match &page.page_token {
            Some(token) => {
                let key = untoken(&filter, token)?;
                let [thing, rule] = key.as_slice() else {
                    return Err(Problem::invalid_request("the page token is not valid"));
                };
                let thing: Uuid = thing
                    .parse()
                    .map_err(|_| Problem::invalid_request("the page token is not valid"))?;
                (Some(thing), rule.clone())
            }
            None => (None, String::new()),
        };
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT f.thing, t.id_text, f.rule, f.level, f.message, f.first_seq \
             FROM finding f JOIN thing t ON t.ulid = f.thing \
             WHERE f.space = $1 \
             AND ( \
               (f.branch = $2 AND ($2 = $3 OR EXISTS (SELECT 1 FROM finding_scope s \
                  WHERE s.space = f.space AND s.branch = $2 AND s.thing = f.thing))) \
               OR (f.branch = $3 AND $2 <> $3 AND (f.rule = ANY($9) OR NOT EXISTS ( \
                  SELECT 1 FROM finding_scope s \
                  WHERE s.space = f.space AND s.branch = $2 AND s.thing = f.thing))) \
             ) \
             AND ($4::text IS NULL OR f.level = $4) \
             AND ($5::uuid IS NULL OR f.thing = $5) \
             AND ($6::uuid IS NULL OR (f.thing, f.rule) > ($6, $7)) \
             ORDER BY f.thing, f.rule LIMIT $8",
        )
        .bind(space_row.id)
        .bind(branch_row.id)
        .bind(main)
        .bind(query.level.map(|l| l.to_string()))
        .bind(query.thing.as_ref().map(ThingId::uuid))
        .bind(after_thing)
        .bind(&after_rule)
        .bind(i64::from(size) + 1)
        .bind(not_owned())
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let more = rows.len() > size as usize;
        let rows = &rows[..rows.len().min(size as usize)];
        let mut items = rows.iter().map(finding_of).collect::<Result<Vec<_>>>()?;
        if actor.is_agent() && !items.is_empty() {
            // The words of the branch, and of main for the findings of main.
            let (id, name) = (space_row.id, space);
            let words = WordSet::load(&mut conn, name, id, branch_row.id, main).await?;
            let main_words = WordSet::load(&mut conn, name, id, main, main).await?;
            let sets = [&words, &main_words];
            let branches = [branch_row.id, main];
            redact_findings(&mut conn, id, &branches, &sets, &mut items).await?;
        }
        let next_page_token = match (more, rows.last()) {
            (true, Some(last)) => Some(token(&filter, &[&last.0.to_string(), &last.2])),
            _ => None,
        };
        Ok(Page {
            items,
            next_page_token,
            count: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_tokens_round_trip_and_bind_the_filter() {
        let t = token("a", &["x", "y"]);
        assert_eq!(untoken("a", &t).unwrap(), ["x", "y"]);
        assert_eq!(untoken("b", &t).unwrap_err().status, 400);
        assert_eq!(untoken("a", "zz").unwrap_err().status, 400);
    }
}
