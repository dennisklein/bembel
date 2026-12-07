//! The findings of the full run that other code than the rules gives:
//! `drift`, `facet.orphan` and `ref.retired`. Each also opens a task.
//! See `design/rules#findings-and-tasks`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::Result;
use bembel_core::field::FieldType;
use bembel_core::id::{FieldPath, ThingId};
use bembel_core::record::{Finding, FindingKey, FindingsDelta, Level, finding_rule};
use bembel_store::{Conn, DbResultExt};
use uuid::Uuid;

use crate::findings::NOT_OWNED;
use crate::observations::{self, owner_team};
use crate::tasks::{self, NewTask};
use crate::write::WriteCx;

/// The findings of the rules in [`NOT_OWNED`] on main of the space.
async fn standing(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
) -> Result<BTreeMap<(Uuid, String), Finding>> {
    let rules: Vec<String> = NOT_OWNED.iter().map(|r| (*r).to_owned()).collect();
    let rows: Vec<(Uuid, String, String, String, String, i64)> = sqlx::query_as(
        "SELECT f.thing, t.id_text, f.rule, f.level, f.message, f.first_seq \
         FROM finding f JOIN thing t ON t.ulid = f.thing \
         WHERE f.space = $1 AND f.branch = $2 AND f.rule = ANY($3)",
    )
    .bind(space)
    .bind(main)
    .bind(&rules)
    .fetch_all(conn)
    .await
    .db()?;
    let mut out = BTreeMap::new();
    for (thing, id_text, rule, level, message, first_seq) in rows {
        let (Ok(id), Ok(level)) = (id_text.parse(), level.parse()) else {
            continue;
        };
        out.insert(
            (thing, rule.clone()),
            Finding {
                thing: id,
                rule,
                level,
                message,
                first_seq,
            },
        );
    }
    Ok(out)
}

/// Writes one finding of main. An existing finding keeps its `first_seq`.
async fn put(
    cx: &mut WriteCx<'_>,
    thing: Uuid,
    rule: &str,
    level: Level,
    message: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO finding (space, branch, thing, rule, level, message, first_seq) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (space, branch, thing, rule) \
         DO UPDATE SET level = EXCLUDED.level, message = EXCLUDED.message",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(thing)
    .bind(rule)
    .bind(level.to_string())
    .bind(message)
    .bind(cx.lock.head())
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

/// Deletes the findings of a rule on main for the things not in `keep`.
async fn clear_others(cx: &mut WriteCx<'_>, rule: &str, keep: &BTreeSet<Uuid>) -> Result<()> {
    let keep: Vec<Uuid> = keep.iter().copied().collect();
    sqlx::query(
        "DELETE FROM finding WHERE space = $1 AND branch = $2 AND rule = $3 \
         AND NOT (thing = ANY($4))",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(rule)
    .bind(&keep)
    .execute(&mut *cx.conn)
    .await
    .db()?;
    Ok(())
}

/// Drift: the drift rows come up to date, and the finding `drift` of each
/// thing names its reported fields.
async fn drift(cx: &mut WriteCx<'_>) -> Result<()> {
    let pairs: Vec<(Uuid, FieldPath)> = observations::drift_pairs(cx.conn, cx.space.id, cx.words)
        .await?
        .into_iter()
        .collect();
    let changed = observations::apply_drift(cx, &pairs).await?;
    let things: Vec<Uuid> = sqlx::query_scalar(
        "SELECT thing FROM drift WHERE space = $1 AND reported \
         UNION SELECT thing FROM finding WHERE space = $1 AND branch = $2 AND rule = $3",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(finding_rule::DRIFT)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let head = cx.lock.head();
    for thing in things {
        let seq = changed.get(&thing).copied().unwrap_or(head);
        observations::put_drift_finding(cx.conn, cx.space.id, cx.main, cx.words, thing, seq)
            .await?;
    }
    Ok(())
}

/// Facets of things that their home retired: the finding `facet.orphan`
/// and a task for the owner of the space.
async fn orphans(cx: &mut WriteCx<'_>) -> Result<()> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT r.thing, t.id_text FROM record r JOIN thing t ON t.ulid = r.thing \
         WHERE r.space = $1 AND r.branch = $2 AND NOT r.is_home AND NOT r.deleted \
         AND t.state = 'retired' ORDER BY r.thing",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let mut keep = BTreeSet::new();
    for (thing, id_text) in rows {
        let Ok(id) = id_text.parse::<ThingId>() else {
            continue;
        };
        keep.insert(thing);
        let message =
            format!("The home space retired {id}. The facet stays until its team deletes it.");
        put(
            cx,
            thing,
            finding_rule::FACET_ORPHAN,
            Level::Warning,
            &message,
        )
        .await?;
        let title = format!("Orphan facet of {id}");
        let dedupe = format!("{}:{}", finding_rule::FACET_ORPHAN, id.ulid);
        let task = NewTask {
            space: cx.space.id,
            thing: Some(thing),
            cause: finding_rule::FACET_ORPHAN,
            owner_team: cx.space.owner_team,
            title: &title,
            dedupe: &dedupe,
            due: None,
        };
        tasks::open_in(cx, &task, Some(&id)).await?;
    }
    clear_others(cx, finding_rule::FACET_ORPHAN, &keep).await
}

/// Records whose `ref` field points to a retired thing: the finding
/// `ref.retired` and a task for the owner team of each field.
async fn retired_refs(cx: &mut WriteCx<'_>) -> Result<()> {
    let mut paths: Vec<String> = Vec::new();
    for word in cx.words.iter() {
        for (name, def) in word.declaration.fields().into_iter().flatten() {
            if def.ty == FieldType::Ref
                && let Ok(path) = FieldPath::new(word.name.clone(), name)
            {
                paths.push(path.to_string());
            }
        }
    }
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT r.thing, t.id_text, kv.key, x.id_text FROM record r \
         JOIN thing t ON t.ulid = r.thing \
         CROSS JOIN LATERAL jsonb_each(r.vals) kv \
         JOIN thing x ON x.id_text = kv.value #>> '{}' \
         WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted AND kv.key = ANY($3) \
         AND jsonb_typeof(kv.value) = 'string' AND x.state = 'retired' \
         ORDER BY r.thing, kv.key",
    )
    .bind(cx.space.id)
    .bind(cx.main)
    .bind(&paths)
    .fetch_all(&mut *cx.conn)
    .await
    .db()?;
    let mut by_thing: BTreeMap<Uuid, (String, Vec<(String, String)>)> = BTreeMap::new();
    for (thing, id_text, path, target) in rows {
        by_thing
            .entry(thing)
            .or_insert_with(|| (id_text, Vec::new()))
            .1
            .push((path, target));
    }
    let mut keep = BTreeSet::new();
    for (thing, (id_text, refs)) in by_thing {
        let Ok(id) = id_text.parse::<ThingId>() else {
            continue;
        };
        keep.insert(thing);
        let message = refs
            .iter()
            .map(|(path, target)| format!("{path} points to the retired thing {target}"))
            .collect::<Vec<_>>()
            .join("; ");
        put(
            cx,
            thing,
            finding_rule::REF_RETIRED,
            Level::Warning,
            &message,
        )
        .await?;
        for (path, _) in &refs {
            let Ok(field) = path.parse::<FieldPath>() else {
                continue;
            };
            let owner = owner_team(cx.conn, &field.word, cx.space).await?;
            let title = format!("Retired reference in {path} of {id}");
            let dedupe = format!("{}:{}:{path}", finding_rule::REF_RETIRED, id.ulid);
            let task = NewTask {
                space: cx.space.id,
                thing: Some(thing),
                cause: finding_rule::REF_RETIRED,
                owner_team: owner,
                title: &title,
                dedupe: &dedupe,
                due: None,
            };
            tasks::open_in(cx, &task, Some(&id)).await?;
        }
    }
    clear_others(cx, finding_rule::REF_RETIRED, &keep).await
}

/// The step of the full run for the findings in [`NOT_OWNED`]: drift,
/// orphan facets and retired references of main. It returns what changed.
pub(crate) async fn run(cx: &mut WriteCx<'_>) -> Result<FindingsDelta> {
    let before = standing(cx.conn, cx.space.id, cx.main).await?;
    drift(cx).await?;
    orphans(cx).await?;
    retired_refs(cx).await?;
    let after = standing(cx.conn, cx.space.id, cx.main).await?;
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
    Ok(delta)
}
