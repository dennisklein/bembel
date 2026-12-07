//! Reads of words: list, get, use counts, schema, search. See `design/words`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::words::{
    DeclarationCheck, DeclarationError, DeclarationReport, SchemaDocument, SchemaQuery,
    WordGetQuery, WordHit, WordSearch, WordsQuery,
};
use bembel_core::field::{FieldDef, FieldType, LocalText, Max, Mode};
use bembel_core::id::{FieldPath, SpaceName, WordName, WordRef};
use bembel_core::page::{Page, PageParams};
use bembel_core::value::{ValueContext, escape_pointer};
use bembel_core::word::{Declaration, KindDecl, Word, WordState, WordType, WordUse};
use bembel_core::{Actor, Code, Context, Permission, Problem, Result, SpaceSettings, units};
use bembel_rules::{CheckEnv, Usage};
use bembel_store::landscape::{self, SpaceRow};
use bembel_store::state::{self, BranchRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::declare;
use crate::engine::Engine;
use crate::wordset::{WordSet, word_of_row};

/// The pattern of a thing id in a schema.
const THING_ID: &str =
    "^[a-z][a-z0-9-]{0,15}/[a-z][a-z0-9-]{0,15}:[a-z][a-z0-9-]{0,47}/[0-9A-HJKMNP-TV-Z]{26}$";
/// The most hits of `words.search`.
const SEARCH_MAX: u32 = 200;
const SEARCH_DEFAULT: u32 = 50;

impl Engine {
    /// The branch that a context reads in a space, and the words that it
    /// sees. A private branch of another author gives `404`.
    pub async fn context_words(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: &SpaceRow,
        context: Option<Context>,
    ) -> Result<(WordSet, BranchRow)> {
        let main = state::main_branch(conn, space.id).await.db()?;
        let branch = match context.unwrap_or_default() {
            Context::Main => main.clone(),
            Context::Branch(id) => {
                let row = state::branch(conn, id.uuid()).await.db()?;
                row.filter(|b| b.space == space.id).ok_or_else(|| {
                    Problem::not_found(format!("no branch {id} in {}", space.name))
                })?
            }
            Context::ChangeSet(id) => {
                let row: Option<(uuid::Uuid,)> =
                    sqlx::query_as("SELECT id FROM branch WHERE space = $1 AND change_set = $2")
                        .bind(space.id)
                        .bind(id.uuid())
                        .fetch_optional(&mut *conn)
                        .await
                        .db()?;
                match row {
                    Some((branch,)) => state::branch(conn, branch)
                        .await
                        .db()?
                        .ok_or_else(|| Problem::internal("the branch went away"))?,
                    None => main.clone(),
                }
            }
        };
        if branch.visibility == "private" {
            let actor_ids = [Some(actor.subject.uuid()), actor.person().map(|p| p.uuid())];
            let own = [branch.author, branch.acts_for]
                .iter()
                .flatten()
                .any(|id| actor_ids.contains(&Some(*id)));
            if !own {
                return Err(Problem::not_found(format!(
                    "no branch in {} for this context",
                    space.name
                )));
            }
        }
        let name: SpaceName = space.name.parse().map_err(Problem::internal)?;
        let words = WordSet::load(conn, &name, space.id, branch.id, main.id)
            .await?
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        Ok((words, branch))
    }

    /// `words.list`: the words of a space in a context, in name order.
    pub async fn words_list(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &WordsQuery,
    ) -> Result<Page<Word>> {
        let size = PageParams {
            page_size: query.page_size,
            page_token: None,
        }
        .size()? as usize;
        let filter = format!(
            "{}|{:?}|{:?}|{:?}",
            query.context.unwrap_or_default(),
            query.wtype,
            query.state,
            query.published
        );
        let after = query
            .page_token
            .as_deref()
            .map(|t| read_token(t, &filter))
            .transpose()?;
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, space).await?;
        let (words, _) = self
            .context_words(&mut conn, actor, &row, query.context)
            .await?;
        let mut items: Vec<Word> = words
            .iter()
            .filter(|w| query.wtype.is_none_or(|t| w.wtype == t))
            .filter(|w| query.state.is_none_or(|s| w.state == s))
            .filter(|w| query.published.is_none_or(|p| w.published == p))
            .filter(|w| after.as_ref().is_none_or(|a| w.name.to_string() > *a))
            .take(size + 1)
            .cloned()
            .collect();
        let next = if items.len() > size {
            items.truncate(size);
            items
                .last()
                .map(|w| page_token(&w.name.to_string(), &filter))
        } else {
            None
        };
        Ok(Page {
            items,
            next_page_token: next,
            count: None,
        })
    }

    /// `words.get`: one word in a context, or a joined release of main.
    pub async fn words_get(
        &self,
        actor: &Actor,
        space: &SpaceName,
        name: &WordName,
        query: &WordGetQuery,
    ) -> Result<Word> {
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, space).await?;
        let (words, _) = self
            .context_words(&mut conn, actor, &row, query.context)
            .await?;
        let word = words
            .get(name)
            .cloned()
            .ok_or_else(|| Problem::not_found(format!("no word {name} in {space}")))?;
        match query.release {
            Some(release) if release != word.release => {
                release_of(&mut conn, &row, name, release).await
            }
            _ => Ok(word),
        }
    }

    /// `words.use`: use counts of a word in main. See
    /// `design/words#properties-of-every-word`.
    pub async fn words_use(
        &self,
        actor: &Actor,
        space: &SpaceName,
        name: &WordName,
    ) -> Result<WordUse> {
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, space).await?;
        let (words, main) = self.context_words(&mut conn, actor, &row, None).await?;
        let word = words
            .get(name)
            .ok_or_else(|| Problem::not_found(format!("no word {name} in {space}")))?;
        let scope = use_scope(&mut conn, &words, &row, word).await?;
        let mut usage = WordUse::default();
        if !scope.kinds.is_empty() {
            let (homes, kinds): (Vec<i16>, Vec<String>) = scope.kinds.iter().cloned().unzip();
            let (applicable, records, last): (i64, i64, Option<i64>) = sqlx::query_as(
                "SELECT count(*), count(*) FILTER (WHERE r.vals ?| $5::text[]), \
                 max(r.seq) FILTER (WHERE r.vals ?| $5::text[]) \
                 FROM record r JOIN thing t ON t.ulid = r.thing \
                 WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted \
                 AND (t.home_space, t.kind) IN (SELECT * FROM unnest($3::smallint[], $4::text[]))",
            )
            .bind(row.id)
            .bind(main.id)
            .bind(&homes)
            .bind(&kinds)
            .bind(&scope.paths)
            .fetch_one(&mut *conn)
            .await
            .db()?;
            usage.applicable = u64::try_from(applicable).unwrap_or_default();
            usage.records = u64::try_from(records).unwrap_or_default();
            if let Some(seq) = last {
                let at: Option<(bembel_core::Timestamp,)> =
                    sqlx::query_as("SELECT at FROM event WHERE space = $1 AND seq = $2")
                        .bind(row.id)
                        .bind(seq)
                        .fetch_optional(&mut *conn)
                        .await
                        .db()?;
                usage.last_value_at = at.map(|(at,)| at);
            }
            if !scope.paths.is_empty() {
                let counts: Vec<(String, i64)> = sqlx::query_as(
                    "WITH r AS (SELECT r.vals FROM record r JOIN thing t ON t.ulid = r.thing \
                     WHERE r.space = $1 AND r.branch = $2 AND NOT r.deleted \
                     AND (t.home_space, t.kind) IN \
                     (SELECT * FROM unnest($3::smallint[], $4::text[]))) \
                     SELECT p.path, (SELECT count(*) FROM r WHERE r.vals ? p.path) \
                     FROM unnest($5::text[]) AS p(path)",
                )
                .bind(row.id)
                .bind(main.id)
                .bind(&homes)
                .bind(&kinds)
                .bind(&scope.paths)
                .fetch_all(&mut *conn)
                .await
                .db()?;
                for (path, count) in counts {
                    let key = scope.keys.get(&path).cloned().unwrap_or(path);
                    usage.fields.insert(key, rate(count, applicable));
                }
            }
            usage.fill_rate = rate(records, applicable);
        }
        usage.rules = self.rules_using(&words, word);
        let pattern = format!("[\":]{}[\"@.]", regex_escape(&name.to_string()));
        let (screens,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM screen WHERE body::text ~ $1")
                .bind(pattern)
                .fetch_one(&mut *conn)
                .await
                .db()?;
        usage.screens = u64::try_from(screens).unwrap_or_default();
        Ok(usage)
    }

    /// The rules and profiles that use a word: by a reference, by a field
    /// path, by the rule list of the word, or by a field in a checked
    /// expression.
    fn rules_using(&self, words: &WordSet, word: &Word) -> Vec<String> {
        let mut names = BTreeSet::new();
        if let Declaration::Kind(KindDecl { rules, .. }) = &word.declaration {
            names.extend(rules.iter().map(|r| r.name.to_string()));
        }
        if let Declaration::Aspect(aspect) = &word.declaration {
            names.extend(aspect.rules.iter().map(|r| r.name.to_string()));
        }
        let params = BTreeMap::new();
        for other in words.iter() {
            if !matches!(other.wtype, WordType::Rule | WordType::Profile) || other.name == word.name
            {
                continue;
            }
            if crate::declare::uses_word(&other.declaration, words.space(), &word.name) {
                names.insert(other.name.to_string());
                continue;
            }
            if let Declaration::Rule(rule) = &other.declaration {
                let env = CheckEnv {
                    words,
                    on: &rule.on,
                    usage: Usage::RuleCheck,
                    uses: &rule.uses,
                    params: &params,
                    agent: false,
                };
                let named = [Some(&rule.check), rule.when.as_ref()]
                    .into_iter()
                    .flatten()
                    .filter_map(|source| self.rules.check(source, &env).ok())
                    .any(|checked| checked.fields.iter().any(|f| f.word == word.name));
                if named {
                    names.insert(other.name.to_string());
                }
            }
        }
        names.into_iter().collect()
    }

    /// `words.schema`: the JSON Schema 2020-12 of the records of a space
    /// in a context, with its `ETag`.
    pub async fn words_schema(
        &self,
        actor: &Actor,
        space: &SpaceName,
        query: &SchemaQuery,
    ) -> Result<SchemaDocument> {
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, space).await?;
        let (words, _) = self
            .context_words(&mut conn, actor, &row, query.context)
            .await?;
        let settings: SpaceSettings =
            serde_json::from_value(row.settings.clone()).map_err(Problem::internal)?;
        Ok(SchemaDocument {
            schema: schema(&words, &row.title, &settings.languages),
            etag: etag(row.words_version, &words),
        })
    }

    /// `declarations.check`: checks a word declaration against the words
    /// of a space in a context, as `word.put` would. Each fault is an
    /// entry in `errors`; the call itself fails only when the space or the
    /// context is not there.
    pub async fn check_declarations(
        &self,
        actor: &Actor,
        check: &DeclarationCheck,
    ) -> Result<DeclarationReport> {
        let mut conn = self.pool.acquire().await.db()?;
        let row = self.space(&mut conn, &check.space).await?;
        let (mut words, _) = self
            .context_words(&mut conn, actor, &row, check.context)
            .await?;
        if check.declaration.get("word").is_none() {
            return Ok(DeclarationReport {
                ok: false,
                errors: vec![DeclarationError {
                    pointer: String::new(),
                    code: Code::ValidationFailed,
                    message: "only word declarations (with a `word` member) are checked".into(),
                    position: None,
                }],
                cost: 0,
            });
        }
        let declaration = match declare::parse(&check.declaration) {
            Ok(declaration) => declaration,
            Err(report) => return Ok(report),
        };
        let name = declaration.name().clone();
        let old = words.get(&name).cloned();
        let candidate = declare::without_release(declaration.clone());
        let pins = words.pins_of(&candidate);
        words.load_pins(&mut conn, pins).await?;
        words.put(Word {
            name,
            wtype: candidate.word_type(),
            release: old.as_ref().map_or(1, |w| w.release),
            revision: old.as_ref().map_or(1, |w| w.revision),
            state: old.as_ref().map_or(WordState::Active, |w| w.state),
            published: candidate.published(),
            seq: 0,
            declaration: candidate,
        });
        Ok(declare::check(
            &words,
            &declaration,
            self.rules.as_ref(),
            actor.is_agent(),
        ))
    }

    /// `words.search`: words of the readable spaces, and the front doors
    /// of the other spaces.
    pub async fn words_search(&self, actor: &Actor, search: &WordSearch) -> Result<Page<WordHit>> {
        let q = search.q.trim();
        if q.is_empty() || q.chars().count() > 200 {
            return Err(Problem::validation("/q", "q has 1 to 200 characters"));
        }
        let limit = search.limit.unwrap_or(SEARCH_DEFAULT);
        if !(1..=SEARCH_MAX).contains(&limit) {
            return Err(Problem::validation("/limit", "limit is from 1 to 200"));
        }
        let spaces: Vec<String> = search.spaces.iter().map(ToString::to_string).collect();
        let types: Vec<String> = search.types.iter().map(ToString::to_string).collect();
        let pattern = format!("%{}%", like_escape(q));
        let mut conn = self.pool.acquire().await.db()?;
        let rows: Vec<SearchRow> = sqlx::query_as(
            "SELECT s.name AS space_name, w.space, w.branch, w.name, w.wtype, w.release, \
             w.revision, w.state, w.published, w.body, w.base, w.base_seq, w.seq \
             FROM word w JOIN space s ON s.id = w.space \
             JOIN branch b ON b.id = w.branch AND b.is_main \
             WHERE w.state <> 'retired' \
             AND (cardinality($1::text[]) = 0 OR s.name = ANY($1)) \
             AND (cardinality($2::text[]) = 0 OR w.wtype = ANY($2)) \
             AND (w.name ILIKE $3 OR w.body::text ILIKE $3) \
             ORDER BY s.name, w.name LIMIT 5000",
        )
        .bind(&spaces)
        .bind(&types)
        .bind(&pattern)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let mut readable: BTreeMap<String, bool> = BTreeMap::new();
        let needle = q.to_lowercase();
        let mut hits = Vec::new();
        for row in rows {
            let word = word_of_row(&row.row)?;
            if !readable.contains_key(&row.space_name) {
                let name: SpaceName = row.space_name.parse().map_err(Problem::internal)?;
                let can = self
                    .access
                    .can(&mut conn, actor, Some(&name), Permission::SpaceRead)
                    .await?;
                readable.insert(row.space_name.clone(), can);
            }
            if !readable[&row.space_name] && !word.published {
                continue;
            }
            let matched = matches(&word, &needle);
            if matched.is_empty() {
                continue;
            }
            let space: SpaceName = row.space_name.parse().map_err(Problem::internal)?;
            hits.push(WordHit {
                pin: WordRef {
                    space: Some(space.clone()),
                    name: word.name.clone(),
                    release: Some(word.release),
                },
                space,
                description: word.declaration.description().to_owned(),
                name: word.name,
                wtype: word.wtype,
                release: word.release,
                state: word.state,
                published: word.published,
                matched,
            });
        }
        let score = |hit: &WordHit| {
            let name = hit.name.to_string();
            match () {
                _ if name == needle || hit.name.name == needle => 0,
                _ if hit.matched.iter().any(|m| m == "name") => 1,
                _ if hit.matched.iter().any(|m| m == "description") => 2,
                _ => 3,
            }
        };
        hits.sort_by(|a, b| (score(a), &a.space, &a.name).cmp(&(score(b), &b.space, &b.name)));
        hits.truncate(limit as usize);
        Ok(Page::complete(hits))
    }
}

/// A word row of main with the name of its space.
#[derive(sqlx::FromRow)]
struct SearchRow {
    space_name: String,
    #[sqlx(flatten)]
    row: bembel_store::state::WordRow,
}

/// What of a word holds the text: name, description, field, label, value.
fn matches(word: &Word, needle: &str) -> Vec<String> {
    let has = |text: &str| text.to_lowercase().contains(needle);
    let label = |text: &Option<LocalText>| match text {
        Some(LocalText::Plain(t)) => has(t),
        Some(LocalText::ByLanguage(map)) => map.values().any(|t| has(t)),
        None => false,
    };
    let mut out = Vec::new();
    if has(&word.name.to_string()) {
        out.push("name");
    }
    if has(word.declaration.description()) {
        out.push("description");
    }
    if let Some(fields) = word.declaration.fields() {
        if fields.keys().any(|f| has(f)) {
            out.push("field");
        }
        if fields
            .values()
            .any(|f| label(&f.label) || label(&f.description))
        {
            out.push("label");
        }
    }
    if let Declaration::List(list) = &word.declaration {
        if list.values.iter().any(|v| has(&v.value)) {
            out.push("value");
        }
        if list.values.iter().any(|v| label(&v.label)) {
            out.push("label");
        }
    }
    out.dedup();
    out.into_iter().map(str::to_owned).collect()
}

fn like_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn regex_escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let special = "\\.+*?()|[]{}^$".contains(c);
            special.then_some('\\').into_iter().chain([c])
        })
        .collect()
}

fn rate(count: i64, of: i64) -> f64 {
    if of <= 0 {
        0.0
    } else {
        count as f64 / of as f64
    }
}

/// The records that a word applies to, and the field paths that count
/// as a value of the word.
struct UseScope {
    /// (home space, kind name) of the applicable records.
    kinds: Vec<(i16, String)>,
    /// Field paths of the values.
    paths: Vec<String>,
    /// The key in `fields` for each path.
    keys: BTreeMap<String, String>,
}

async fn kind_key(
    conn: &mut Conn,
    words: &WordSet,
    space: &SpaceRow,
    kind: &WordRef,
) -> Result<Option<(i16, String)>> {
    match &kind.space {
        Some(other) if other != words.space() => Ok(landscape::space_by_name(conn, other.as_str())
            .await
            .db()?
            .map(|s| (s.id, kind.name.to_string()))),
        _ => Ok(Some((space.id, kind.name.to_string()))),
    }
}

async fn use_scope(
    conn: &mut Conn,
    words: &WordSet,
    space: &SpaceRow,
    word: &Word,
) -> Result<UseScope> {
    let mut scope = UseScope {
        kinds: Vec::new(),
        paths: Vec::new(),
        keys: BTreeMap::new(),
    };
    let stored = |def: &FieldDef| def.mode != Mode::Observed && def.compute.is_none();
    let mut kinds: Vec<WordRef> = Vec::new();
    match &word.declaration {
        Declaration::Kind(d) => {
            kinds.push(WordRef::local(d.name.clone()));
            for (field, _) in d.fields.iter().filter(|(_, d)| stored(d)) {
                let path = format!("{}.{field}", d.name);
                scope.keys.insert(path.clone(), field.clone());
                scope.paths.push(path);
            }
        }
        Declaration::Aspect(d) => {
            kinds.extend(d.applies_to.iter().cloned());
            for (field, _) in d.fields.iter().filter(|(_, d)| stored(d)) {
                let path = format!("{}.{field}", d.name);
                scope.keys.insert(path.clone(), field.clone());
                scope.paths.push(path);
            }
        }
        Declaration::List(_) => {
            let list = WordRef::local(word.name.clone());
            for other in words.iter().filter(|w| w.state != WordState::Retired) {
                let Some(fields) = other.declaration.fields() else {
                    continue;
                };
                let using: Vec<&String> = fields
                    .iter()
                    .filter(|(_, d)| d.list.as_ref().is_some_and(|l| l.name == list.name))
                    .filter(|(_, d)| stored(d))
                    .map(|(n, _)| n)
                    .collect();
                if using.is_empty() {
                    continue;
                }
                kinds.extend(applies_to(&other.declaration));
                scope
                    .paths
                    .extend(using.iter().map(|f| format!("{}.{f}", other.name)));
            }
        }
        Declaration::Rule(d) => match words.resolve(&d.on) {
            Some(on) => kinds.extend(applies_to(&on.declaration)),
            None => kinds.push(d.on.clone()),
        },
        Declaration::Profile(d) => kinds.extend(d.applies_to.iter().cloned()),
        Declaration::Template(d) => kinds.push(d.kind.clone()),
    }
    let mut seen = BTreeSet::new();
    for kind in kinds {
        if let Some(key) = kind_key(conn, words, space, &kind).await?
            && seen.insert(key.clone())
        {
            scope.kinds.push(key);
        }
    }
    Ok(scope)
}

/// The kinds of a kind or an aspect.
fn applies_to(declaration: &Declaration) -> Vec<WordRef> {
    match declaration {
        Declaration::Kind(d) => vec![WordRef::local(d.name.clone())],
        Declaration::Aspect(d) => d.applies_to.clone(),
        _ => Vec::new(),
    }
}

/// A joined release of a word in main, from the history.
async fn release_of(
    conn: &mut Conn,
    space: &SpaceRow,
    name: &WordName,
    release: u32,
) -> Result<Word> {
    let main = state::main_branch(conn, space.id).await.db()?;
    let row: Option<bembel_store::state::WordRow> = sqlx::query_as(
        "SELECT space, branch, name, wtype, release, revision, state, published, body, \
         NULL::jsonb AS base, NULL::bigint AS base_seq, lower(seqs) AS seq FROM word_history \
         WHERE space = $1 AND branch = $2 AND name = $3 AND release = $4 \
         ORDER BY lower(seqs) DESC LIMIT 1",
    )
    .bind(space.id)
    .bind(main.id)
    .bind(name.to_string())
    .bind(i32::try_from(release).unwrap_or(i32::MAX))
    .fetch_optional(conn)
    .await
    .db()?;
    row.as_ref()
        .map(word_of_row)
        .transpose()?
        .ok_or_else(|| Problem::not_found(format!("no release {release} of {name}")))
}

fn filter_hash(filter: &str) -> String {
    hex::encode(&Sha256::digest(filter.as_bytes())[..8])
}

/// An opaque page token: the last name and a hash of the filter.
fn page_token(last: &str, filter: &str) -> String {
    format!("{}.{}", hex::encode(last), filter_hash(filter))
}

fn read_token(token: &str, filter: &str) -> Result<String> {
    let bad = || Problem::invalid_request("the page_token is not valid for this filter");
    let (last, hash) = token.split_once('.').ok_or_else(bad)?;
    if hash != filter_hash(filter) {
        return Err(bad());
    }
    let bytes = hex::decode(last).map_err(|_| bad())?;
    String::from_utf8(bytes).map_err(|_| bad())
}

/// The `ETag` of a schema: the words version and the last word `seq` of
/// the branch.
pub fn etag(words_version: i64, words: &WordSet) -> String {
    format!("\"{words_version}-{}\"", words.max_seq())
}

/// The JSON pointer of a definition.
fn def_ref(key: &str) -> String {
    format!("#/$defs/{}", escape_pointer(key))
}

fn text(local: &Option<LocalText>, languages: &[String]) -> Option<String> {
    local
        .as_ref()
        .and_then(|t| t.pick(languages))
        .map(str::to_owned)
}

/// The JSON Schema 2020-12 of the records of a word set. Each kind gives a
/// record schema in `$defs`; each list gives an `enum`. Retired words and
/// observed fields are left out; `compute` fields are `readOnly`;
/// `required` applies when `sketch` is not true.
pub fn schema(words: &WordSet, title: &str, languages: &[String]) -> Value {
    let mut defs = Map::new();
    let mut kinds = Vec::new();
    let live = |w: &&Word| w.state != WordState::Retired;
    for word in words.iter().filter(live) {
        match &word.declaration {
            Declaration::Kind(kind) => {
                let key = kind.name.to_string();
                kinds.push(json!({"$ref": def_ref(&key)}));
                defs.insert(key, kind_schema(words, kind, languages));
            }
            Declaration::List(_) => {
                let key = word.name.to_string();
                defs.insert(key, list_schema(word, languages));
            }
            _ => {}
        }
    }
    // Facets: kinds of other spaces that aspects of this space apply to.
    let mut facets = BTreeSet::new();
    for word in words.iter().filter(live) {
        if let Declaration::Aspect(aspect) = &word.declaration {
            for kind in &aspect.applies_to {
                if kind.space.as_ref().is_some_and(|s| s != words.space()) {
                    facets.insert(kind.clone());
                }
            }
        }
    }
    for kind in facets {
        let key = kind.to_string();
        kinds.push(json!({"$ref": def_ref(&key)}));
        defs.insert(key, facet_schema(words, &kind, languages));
    }
    // Lists of other spaces that fields name.
    for (pin, word) in words.pins() {
        if word.wtype == WordType::List {
            defs.insert(pin.to_string(), list_schema(word, languages));
        }
    }
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": format!("Records of {title}"),
        "description": format!("The records that the words of the space {} accept.", words.space()),
        "anyOf": kinds,
        "$defs": Value::Object(defs),
    })
}

fn list_schema(word: &Word, languages: &[String]) -> Value {
    let Declaration::List(list) = &word.declaration else {
        return json!({"type": "string"});
    };
    let values: Vec<&str> = list.values.iter().map(|v| v.value.as_str()).collect();
    let mut schema = json!({
        "type": "string",
        "title": word.name.to_string(),
        "description": list.description,
        "enum": values,
    });
    let labels: Map<String, Value> = list
        .values
        .iter()
        .filter_map(|v| Some((v.value.clone(), text(&v.label, languages)?.into())))
        .collect();
    if !labels.is_empty() {
        schema["x-labels"] = Value::Object(labels);
    }
    schema
}

/// The record schema of a kind with the fields of its aspects.
fn kind_schema(words: &WordSet, kind: &KindDecl, languages: &[String]) -> Value {
    let fields = words.fields_of(&kind.name);
    let mut schema = record_schema(
        words,
        &kind.name.to_string(),
        &kind.description,
        &fields,
        languages,
    );
    if let Some(life_cycle) = &kind.life_cycle {
        schema["properties"]["state"] = json!({"enum": life_cycle.states});
    }
    schema
}

/// The record schema of a facet: the aspects of this space for a kind of
/// another space.
fn facet_schema(words: &WordSet, kind: &WordRef, languages: &[String]) -> Value {
    let mut fields = BTreeMap::new();
    for aspect in bembel_rules::WordLookup::aspects_of(words, kind) {
        let applies =
            matches!(&aspect.declaration, Declaration::Aspect(a) if a.applies_to.contains(kind));
        if !applies {
            continue;
        }
        for (name, def) in aspect.declaration.fields().into_iter().flatten() {
            if let Ok(path) = FieldPath::new(aspect.name.clone(), name) {
                fields.insert(path, def);
            }
        }
    }
    let description = format!("A facet of {kind} in {}.", words.space());
    let mut schema = record_schema(
        words,
        &kind.name.to_string(),
        &description,
        &fields,
        languages,
    );
    schema["properties"]["is_home"] = json!({"const": false});
    if let Some(required) = schema["required"].as_array_mut() {
        required.push("is_home".into());
    }
    schema
}

fn record_schema(
    words: &WordSet,
    kind: &str,
    description: &str,
    fields: &BTreeMap<FieldPath, &FieldDef>,
    languages: &[String],
) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let mut paths = Vec::new();
    for (path, def) in fields {
        if def.mode == Mode::Observed {
            continue;
        }
        let key = path.to_string();
        properties.insert(key.clone(), field_schema(words, def, languages));
        if def.required && def.compute.is_none() {
            required.push(key.clone());
        }
        paths.push(key);
    }
    let mut schema = json!({
        "type": "object",
        "title": kind,
        "description": description,
        "properties": {
            "kind": {"const": kind},
            "sketch": {"type": "boolean"},
            "estimates": {"type": "array", "uniqueItems": true, "items": {"enum": paths}},
            "values": {
                "type": "object",
                "properties": Value::Object(properties),
                "additionalProperties": false,
            },
        },
        "required": ["kind", "values"],
    });
    if !required.is_empty() {
        schema["if"] = json!({"properties": {"sketch": {"const": true}}, "required": ["sketch"]});
        schema["else"] = json!({"properties": {"values": {"required": required}}});
    }
    schema
}

/// The schema of one field value. See `design/words#field-types`.
fn field_schema(words: &WordSet, def: &FieldDef, languages: &[String]) -> Value {
    let decimal = json!({"type": "string", "pattern": "^-?[0-9]+(\\.[0-9]+)?$", "maxLength": 40});
    let list = |list: &Option<WordRef>| -> Value {
        match list {
            Some(list) => match words.resolve(list) {
                Some(_) if list.space.as_ref().is_some_and(|s| s != words.space()) => {
                    json!({"$ref": def_ref(&list.to_string())})
                }
                Some(word) => json!({"$ref": def_ref(&word.name.to_string())}),
                None => json!({"type": "string"}),
            },
            None => json!({"type": "string"}),
        }
    };
    let mut schema = match def.ty {
        FieldType::String => {
            let mut s = json!({"type": "string", "maxLength": 1024});
            if let Some(pattern) = &def.pattern {
                s["pattern"] = pattern.clone().into();
            }
            s
        }
        FieldType::Text => json!({"type": "string", "maxLength": 65536}),
        FieldType::Integer => {
            let mut s = json!({"type": "integer"});
            if let Some(min) = def.min {
                s["minimum"] = min.into();
            }
            if let Some(Max::N(max)) = def.max {
                s["maximum"] = max.into();
            }
            s
        }
        FieldType::Decimal => decimal.clone(),
        FieldType::Boolean => json!({"type": "boolean"}),
        FieldType::Date => json!({"type": "string", "format": "date"}),
        FieldType::Timestamp => json!({"type": "string", "format": "date-time"}),
        FieldType::Duration => json!({"type": "string", "format": "duration"}),
        FieldType::Quantity => {
            let unit_names: Vec<&str> = match &def.unit {
                Some(unit) => units::all()
                    .filter(|u| units::same_dimension(u, unit))
                    .collect(),
                None => units::all().collect(),
            };
            json!({
                "type": "object",
                "properties": {"value": decimal, "unit": {"enum": unit_names}},
                "required": ["value", "unit"],
                "additionalProperties": false,
            })
        }
        FieldType::Enum => list(&def.list),
        FieldType::Set => json!({
            "type": "array",
            "items": list(&def.list),
            "uniqueItems": true,
            "maxItems": 1000,
        }),
        FieldType::Ref => {
            let mut s = json!({"type": "string", "pattern": THING_ID});
            if let Some(target) = &def.target {
                s["description"] = format!("A thing of the kind {target}.").into();
            }
            s
        }
        FieldType::Url => json!({"type": "string", "format": "uri", "pattern": "^https?://"}),
        FieldType::Json => match &def.schema {
            Some(inner) => json!({"type": "object", "allOf": [inner]}),
            None => json!({"type": "object"}),
        },
        FieldType::SecretRef => {
            let schemes: Vec<String> = ValueContext::secret_ref_schemes(words)
                .iter()
                .map(|s| regex_escape(s))
                .collect();
            json!({"type": "string", "pattern": format!("^({}):", schemes.join("|"))})
        }
        FieldType::Window => json!({
            "type": "object",
            "properties": {
                "rrule": {"type": "string"},
                "start": {"type": "string", "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$"},
                "duration": {"type": "string", "format": "duration"},
                "tz": {"type": "string"},
            },
            "required": ["rrule", "start", "duration"],
            "additionalProperties": false,
        }),
        FieldType::Ip => {
            json!({"type": "string", "anyOf": [{"format": "ipv4"}, {"format": "ipv6"}]})
        }
        FieldType::Cidr => json!({"type": "string", "pattern": "^[0-9a-f:.]+/[0-9]{1,3}$"}),
        FieldType::Mac => json!({"type": "string", "pattern": "^[0-9a-f]{2}(:[0-9a-f]{2}){5}$"}),
        FieldType::Units => json!({
            "type": "object",
            "properties": {
                "from": {"type": "integer", "minimum": 1},
                "to": {"type": "integer", "minimum": 1},
                "face": {"enum": ["front", "rear"]},
            },
            "required": ["from", "to"],
            "additionalProperties": false,
        }),
    };
    if let Some(title) = text(&def.label, languages) {
        schema["title"] = title.into();
    }
    if let Some(description) = text(&def.description, languages) {
        schema["description"] = description.into();
    }
    if let Some(default) = &def.default {
        schema["default"] = default.clone();
    }
    if def.compute.is_some() {
        schema["readOnly"] = true.into();
    }
    schema
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::value::check_value;
    use proptest::prelude::*;

    fn word(json: Value) -> Word {
        let declaration: Declaration = serde_json::from_value(json).unwrap();
        Word {
            name: declaration.name().clone(),
            wtype: declaration.word_type(),
            release: 1,
            revision: 1,
            state: WordState::Active,
            published: declaration.published(),
            seq: 3,
            declaration,
        }
    }

    fn set() -> WordSet {
        WordSet::new(
            "cfg".parse().unwrap(),
            [
                word(
                    json!({"word": "kind", "name": "config/host", "description": "A host.",
                    "fields": {"fqdn": {"type": "string", "required": true, "label": {"en": "FQDN"}},
                               "role": {"type": "enum", "list": "config/role"},
                               "cores": {"type": "integer", "min": 1, "max": 512},
                               "power": {"type": "quantity", "unit": "W"},
                               "tags": {"type": "set"},
                               "kernel": {"type": "string", "mode": "observed", "sources": ["ansible"]},
                               "label": {"type": "string", "compute": "self.host.fqdn"}},
                    "life_cycle": {"states": ["planned", "active"], "initial": "planned",
                                   "transitions": {"planned": ["active"]}}}),
                ),
                word(
                    json!({"word": "list", "name": "config/role", "description": "Roles.",
                    "values": ["compute", {"value": "storage", "label": "Storage"}]}),
                ),
                word(
                    json!({"word": "aspect", "name": "config/patching", "description": "Patches.",
                    "applies_to": ["config/host"], "fields": {"ring": {"type": "integer"}}}),
                ),
            ],
        )
    }

    #[test]
    fn the_schema_accepts_what_the_value_check_accepts() {
        let set = set();
        let schema = schema(&set, "Config", &["en".into()]);
        let validator = jsonschema::options()
            .should_validate_formats(true)
            .build(&schema)
            .unwrap();
        let record = |values: Value| json!({"kind": "config/host", "values": values});
        let good = record(json!({"config/host.fqdn": "cn-1.example.org",
            "config/host.role": "storage", "config/host.cores": 4,
            "config/host.power": {"value": "2.4", "unit": "kW"},
            "config/host.tags": ["a", "b"], "config/patching.ring": 2}));
        assert!(validator.is_valid(&good));
        for bad in [
            record(json!({"config/host.role": "compute"})),
            record(json!({"config/host.fqdn": "a", "config/host.role": "gpu"})),
            record(json!({"config/host.fqdn": "a", "config/host.cores": 0})),
            record(
                json!({"config/host.fqdn": "a", "config/host.power": {"value": "1", "unit": "kg"}}),
            ),
            record(json!({"config/host.fqdn": "a", "config/host.kernel": "6.1"})),
            record(json!({"config/host.fqdn": "a", "config/host.colour": "red"})),
            record(json!({"config/host.fqdn": "a", "config/host.tags": ["a", "a"]})),
        ] {
            assert!(!validator.is_valid(&bad), "{bad}");
        }
        let sketch = json!({"kind": "config/host", "sketch": true, "values": {}});
        assert!(validator.is_valid(&sketch));
        // The value check and the schema agree on single values.
        let host = set.fields_of(&"config/host".parse().unwrap());
        let cores = host[&"config/host.cores".parse::<FieldPath>().unwrap()];
        for n in [0, 1, 512, 513] {
            let one = record(json!({"config/host.fqdn": "a", "config/host.cores": n}));
            assert_eq!(
                validator.is_valid(&one),
                check_value(cores, &json!(n), &set as &dyn ValueContext).is_ok(),
                "{n}"
            );
        }
        assert_eq!(
            schema["$defs"]["config/role"]["x-labels"]["storage"],
            "Storage"
        );
        let label = &schema["$defs"]["config/host"]["properties"]["values"]["properties"]["config/host.label"];
        assert_eq!(label["readOnly"], true);
    }

    #[test]
    fn the_etag_follows_the_words() {
        let mut set = set();
        assert_eq!(etag(4, &set), "\"4-3\"");
        let mut role = set.get(&"config/role".parse().unwrap()).unwrap().clone();
        role.seq = 9;
        set.put(role);
        assert_eq!(etag(4, &set), "\"4-9\"");
    }

    #[test]
    fn page_tokens_bind_the_filter() {
        let token = page_token("config/host", "main|None");
        assert_eq!(read_token(&token, "main|None").unwrap(), "config/host");
        assert_eq!(
            read_token(&token, "main|Some(Kind)").unwrap_err().status,
            400
        );
        assert!(read_token("zz.00", "main|None").is_err());
    }

    #[test]
    fn search_matches() {
        let set = set();
        let role = set.get(&"config/role".parse().unwrap()).unwrap();
        assert_eq!(matches(role, "stor"), ["value", "label"]);
        let host = set.get(&"config/host".parse().unwrap()).unwrap();
        assert_eq!(matches(host, "fqdn"), ["field", "label"]);
        assert_eq!(matches(host, "host"), ["name", "description"]);
        assert_eq!(regex_escape("a.b"), "a\\.b");
        assert_eq!(like_escape("50%_"), "50\\%\\_");
    }

    fn any_value() -> impl Strategy<Value = Value> {
        prop_oneof![
            any::<i64>().prop_map(Value::from),
            (-3i64..600).prop_map(Value::from),
            any::<bool>().prop_map(Value::from),
            "[a-z]{0,8}".prop_map(Value::from),
            prop::sample::select(vec!["compute", "storage", "gpu", ""]).prop_map(Value::from),
            (0.0f64..10.0).prop_map(Value::from),
            Just(Value::Null),
            Just(json!(["compute"])),
            Just(json!({"value": "1"})),
        ]
    }

    proptest! {
        /// For one field the schema accepts a value when the value check
        /// accepts it.
        #[test]
        fn the_schema_and_the_value_check_agree(
            field in prop::sample::select(vec!["cores", "role", "fqdn"]),
            value in any_value(),
        ) {
            let set = set();
            let schema = schema(&set, "Config", &["en".into()]);
            let validator = jsonschema::validator_for(&schema).unwrap();
            let path: FieldPath = format!("config/host.{field}").parse().unwrap();
            let fields = set.fields_of(&"config/host".parse().unwrap());
            let mut values = json!({"config/host.fqdn": "a"});
            values[path.to_string()] = value.clone();
            let record = json!({"kind": "config/host", "values": values});
            let checked = check_value(fields[&path], &value, &set as &dyn ValueContext).is_ok();
            prop_assert_eq!(validator.is_valid(&record), checked, "{} = {}", path, value);
        }
    }
}
