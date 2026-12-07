//! The word commands: `word.put`, `word.deprecate`, `word.retire`,
//! `word.publish`. See `design/words` and
//! `design/branch-and-join#command-catalogue`.

use bembel_core::event::EventType;
use bembel_core::id::{SpaceName, WordName};
use bembel_core::problem::FieldError;
use bembel_core::word::{Declaration, Word, WordState};
use bembel_core::{Code, Command, Problem, Result, limits};
use bembel_store::state::{self, WordRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::declare::{self, Change, ChangeItem};
use crate::write::WriteCx;

/// Runs one word command of a batch. `index` is its place in the batch.
/// The first word change of a transaction on main moves `words_version`.
pub async fn apply(cx: &mut WriteCx<'_>, index: usize, command: &Command) -> Result<()> {
    let first = cx.words_touched.is_empty();
    let at = format!("/commands/{index}");
    let result = match command {
        Command::WordPut(c) => put(cx, &at, &c.declaration).await,
        Command::WordDeprecate(c) => deprecate(cx, &at, &c.name).await,
        Command::WordRetire(c) => retire(cx, &at, &c.name).await,
        Command::WordPublish(c) => publish(cx, &at, &c.name, c.published).await,
        other => Err(Problem::internal(format!(
            "{} is not a word command",
            other.op()
        ))),
    };
    result.map_err(|p| p.at_command(index))?;
    if cx.on_main() && first && !cx.words_touched.is_empty() {
        sqlx::query("UPDATE space SET words_version = words_version + 1 WHERE id = $1")
            .bind(cx.space.id)
            .execute(&mut *cx.conn)
            .await
            .db()?;
    }
    Ok(())
}

/// The word of a command, or `422 word.unknown`.
fn known(cx: &WriteCx<'_>, at: &str, name: &WordName) -> Result<Word> {
    cx.words.get(name).cloned().ok_or_else(|| {
        Problem::new(Code::WordUnknown)
            .detail(format!("no word {name} in {}", cx.space_name))
            .with(
                "errors",
                json!([{"pointer": format!("{at}/name"), "message": "no such word"}]),
            )
    })
}

/// `422 word.breaking` with the pointer of each breaking change under `at`.
pub(crate) fn breaking(at: &str, name: &WordName, items: &[ChangeItem]) -> Problem {
    let first = items.first().map_or("", |i| i.reason.as_str());
    let changes: Vec<Value> = items
        .iter()
        .map(|i| json!({"pointer": format!("{at}{}", i.pointer), "reason": i.reason}))
        .collect();
    Problem::new(Code::WordBreaking)
        .detail(format!(
            "the change of {name} is breaking ({first}); a breaking change needs a new \
             release with a translation, which is not yet supported"
        ))
        .with("changes", changes)
}

/// `word.put`: creates a word or changes it in its release.
async fn put(cx: &mut WriteCx<'_>, at: &str, declaration: &Declaration) -> Result<()> {
    let p = format!("{at}/declaration");
    let name = declaration.name().clone();
    let old = cx.words.get(&name).cloned();
    if old.as_ref().is_some_and(|w| w.state == WordState::Retired) {
        return Err(Problem::validation(
            format!("{p}/name"),
            format!("the word {name} is retired"),
        ));
    }
    let release = old.as_ref().map_or(1, |w| w.release);
    if let Some(declared) = declare::declared_release(declaration)
        && declared != release
    {
        if old.is_some() && declared > release {
            let item = ChangeItem {
                pointer: "/release".into(),
                reason: format!("release {declared} after release {release}"),
            };
            return Err(breaking(&p, &name, &[item]));
        }
        return Err(Problem::validation(
            format!("{p}/release"),
            format!("the release of {name} is {release}"),
        ));
    }
    if old.is_none() && cx.words.len() >= limits::WORDS_PER_SPACE {
        return Err(Problem::validation(&p, "a space has at most 5000 words"));
    }
    let declaration = declare::without_release(declaration.clone());
    let pins = cx.words.pins_of(&declaration);
    cx.words.load_pins(cx.conn, pins).await?;

    let state = match &old {
        Some(w) => w.state,
        None if cx.on_main() => WordState::Active,
        None => WordState::Draft,
    };
    let mut word = Word {
        name: name.clone(),
        wtype: declaration.word_type(),
        release,
        revision: old.as_ref().map_or(1, |w| w.revision),
        state,
        published: declaration.published(),
        seq: 0,
        declaration,
    };

    // The check sees the new word in place of the old one.
    let saved = cx.words.take(&name);
    cx.words.put(word.clone());
    let report = declare::check(
        cx.words,
        &word.declaration,
        cx.engine.rules.as_ref(),
        cx.actor.is_agent(),
    );
    cx.words.take(&name);
    if let Some(saved) = saved {
        cx.words.put(saved);
    }
    if !report.ok {
        return Err(report.problem(&p));
    }

    let change = old
        .as_ref()
        .map(|old| declare::classify(&old.declaration, &word.declaration));
    match (&old, change) {
        (_, Some(Change::Breaking(items))) => return Err(breaking(&p, &name, &items)),
        (Some(old), Some(Change::Same)) => {
            if old.published == word.published {
                return Ok(());
            }
            return front_door(cx, &p, old.clone(), word.published).await;
        }
        (_, Some(Change::Additive(_))) => word.revision += 1,
        _ => {}
    }
    let payload = changed_payload(&word, old.is_some())?;
    word.seq = cx
        .emit(EventType::WordChanged, None, Some(&name), payload)
        .await?;
    put_word(cx, word).await
}

/// The payload of `word.changed`.
pub fn changed_payload(word: &Word, changed: bool) -> Result<Value> {
    Ok(json!({
        "name": word.name.to_string(),
        "type": word.wtype,
        "change": if changed { "changed" } else { "added" },
        "release": word.release,
        "revision": word.revision,
        "state": word.state,
        "published": word.published,
        "declaration": serde_json::to_value(&word.declaration).map_err(Problem::internal)?,
    }))
}

/// `word.deprecate`: the word stays in use and warns on write.
async fn deprecate(cx: &mut WriteCx<'_>, at: &str, name: &WordName) -> Result<()> {
    let word = known(cx, at, name)?;
    let refuse = |message: String| Err(Problem::validation(format!("{at}/name"), message));
    match word.state {
        WordState::Active => {}
        WordState::Deprecated => return refuse(format!("{name} is already deprecated")),
        WordState::Draft => {
            return refuse(format!(
                "{name} is a draft and not in use; change it or retire it"
            ));
        }
        WordState::Retired => return refuse(format!("{name} is retired")),
    }
    set_state(cx, word, WordState::Deprecated, EventType::WordDeprecated).await
}

/// `word.retire`: no new values. The join removes the current values.
async fn retire(cx: &mut WriteCx<'_>, at: &str, name: &WordName) -> Result<()> {
    let word = known(cx, at, name)?;
    if word.state == WordState::Retired {
        return Err(Problem::validation(
            format!("{at}/name"),
            format!("{name} is already retired"),
        ));
    }
    let users: Vec<String> = cx
        .words
        .iter()
        .filter(|w| w.name != *name && w.state != WordState::Retired)
        .filter(|w| declare::uses_word(&w.declaration, cx.words.space(), name))
        .map(|w| w.name.to_string())
        .collect();
    if !users.is_empty() {
        return Err(Problem::validation(
            format!("{at}/name"),
            format!("{name} is in use by {}", users.join(", ")),
        )
        .with("users", users));
    }
    if word.published {
        refuse_pins(cx, at, name).await?;
    }
    set_state(cx, word, WordState::Retired, EventType::WordRetired).await
}

/// `word.publish`: adds the word to the front door, or removes it.
async fn publish(cx: &mut WriteCx<'_>, at: &str, name: &WordName, published: bool) -> Result<()> {
    let word = known(cx, at, name)?;
    let refuse = |message: String| Err(Problem::validation(format!("{at}/published"), message));
    if word.state == WordState::Retired {
        return refuse(format!("{name} is retired"));
    }
    if word.published == published {
        return refuse(if published {
            format!("{name} is already published")
        } else {
            format!("{name} is not published")
        });
    }
    front_door(cx, at, word, published).await
}

/// Sets the member `published` of a word with the event
/// `word.published`.
async fn front_door(cx: &mut WriteCx<'_>, at: &str, mut word: Word, published: bool) -> Result<()> {
    if !published {
        refuse_pins(cx, at, &word.name).await?;
    }
    word.published = published;
    declare::set_published(&mut word.declaration, published);
    let payload = json!({"name": word.name.to_string(), "published": published});
    word.seq = cx
        .emit(EventType::WordPublished, None, Some(&word.name), payload)
        .await?;
    put_word(cx, word).await
}

async fn set_state(
    cx: &mut WriteCx<'_>,
    mut word: Word,
    state: WordState,
    etype: EventType,
) -> Result<()> {
    word.state = state;
    let payload = json!({"name": word.name.to_string(), "state": state});
    word.seq = cx.emit(etype, None, Some(&word.name), payload).await?;
    put_word(cx, word).await
}

/// Refuses a change that takes a word out of the front door while words
/// of other spaces pin it.
async fn refuse_pins(cx: &mut WriteCx<'_>, at: &str, name: &WordName) -> Result<()> {
    let users = pinned_by(cx.conn, &cx.space_name, name).await?;
    if users.is_empty() {
        return Ok(());
    }
    Err(Problem::validation_errors(vec![FieldError {
        pointer: format!("{at}/name"),
        message: format!("{}:{name} is pinned by {}", cx.space_name, users.join(", ")),
    }])
    .with("users", users))
}

/// The words of other spaces that pin a word of `space`, in main and in
/// open branches: `space:team/name`, at most 20.
pub async fn pinned_by(conn: &mut Conn, space: &SpaceName, name: &WordName) -> Result<Vec<String>> {
    let pin = format!("{space}:{name}@");
    let pattern = format!(
        "%{}%",
        pin.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT s.name || ':' || w.name FROM word w \
         JOIN space s ON s.id = w.space JOIN branch b ON b.id = w.branch \
         WHERE s.name <> $1 AND w.state <> 'retired' \
         AND (b.is_main OR b.state IN ('open', 'review', 'approved')) \
         AND w.body::text LIKE $2 ORDER BY 1 LIMIT 20",
    )
    .bind(space.as_str())
    .bind(pattern)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(|(name,)| name).collect())
}

/// Writes a word on the branch of the transaction. `word.seq` is the
/// number of the event. The join uses it for merged words.
///
/// On a branch the first change of a word stores the main body in `base`
/// and its `seq` in `base_seq`; later changes keep them. On main a word
/// is never a draft, and each release goes to `word_release`.
pub async fn put_word(cx: &mut WriteCx<'_>, word: Word) -> Result<()> {
    let (base, base_seq) = if cx.on_main() {
        (None, None)
    } else {
        overlay_base(cx.conn, cx.space.id, &word.name, cx.branch.id, cx.main).await?
    };
    put_word_with_base(cx, word, base, base_seq).await
}

/// [`put_word`] with a given `base` and `base_seq`, for example after a
/// conflict resolution.
pub async fn put_word_with_base(
    cx: &mut WriteCx<'_>,
    mut word: Word,
    base: Option<Value>,
    base_seq: Option<i64>,
) -> Result<()> {
    if cx.on_main() && word.state == WordState::Draft {
        word.state = WordState::Active;
    }
    let row = WordRow {
        space: cx.space.id,
        branch: cx.branch.id,
        name: word.name.to_string(),
        wtype: word.wtype.to_string(),
        release: i32::try_from(word.release).map_err(Problem::internal)?,
        revision: i32::try_from(word.revision).map_err(Problem::internal)?,
        state: word.state.to_string(),
        published: word.published,
        body: serde_json::to_value(&word.declaration).map_err(Problem::internal)?,
        base,
        base_seq,
        seq: word.seq,
    };
    state::put_word(cx.conn, &row).await.db()?;
    if cx.on_main() {
        sqlx::query(
            "INSERT INTO word_release (space, name, release, body) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (space, name, release) DO UPDATE SET body = EXCLUDED.body",
        )
        .bind(row.space)
        .bind(&row.name)
        .bind(row.release)
        .bind(&row.body)
        .execute(&mut *cx.conn)
        .await
        .db()?;
    }
    cx.words_touched.insert(word.name.clone());
    cx.words.put(word);
    Ok(())
}

/// A word row of a branch or of main, for [`overlay_base`].
#[derive(sqlx::FromRow)]
struct BaseRow {
    own: bool,
    body: Value,
    base: Option<Value>,
    base_seq: Option<i64>,
    seq: i64,
}

/// The `base` and `base_seq` of a word row on a branch: those of the
/// overlay row, else the body and `seq` of the main row.
async fn overlay_base(
    conn: &mut Conn,
    space: i16,
    name: &WordName,
    branch: Uuid,
    main: Uuid,
) -> Result<(Option<Value>, Option<i64>)> {
    let rows: Vec<BaseRow> = sqlx::query_as(
        "SELECT branch = $3 AS own, body, base, base_seq, seq FROM word \
         WHERE space = $1 AND name = $2 AND branch IN ($3, $4)",
    )
    .bind(space)
    .bind(name.to_string())
    .bind(branch)
    .bind(main)
    .fetch_all(conn)
    .await
    .db()?;
    if let Some(own) = rows.iter().find(|r| r.own) {
        return Ok((own.base.clone(), own.base_seq));
    }
    Ok(rows
        .into_iter()
        .next()
        .map_or((None, None), |r| (Some(r.body), Some(r.seq))))
}
