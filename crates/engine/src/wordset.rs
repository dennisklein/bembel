//! The words of one space as one branch sees them, with the published
//! words of other spaces that they pin. See `design/words#published-words`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::field::{FieldDef, FieldType};
use bembel_core::id::{FieldPath, WordName, WordRef};
use bembel_core::value::ValueContext;
use bembel_core::word::{Declaration, Word, WordState, WordType};
use bembel_core::{Problem, Result, SpaceName};
use bembel_rules::WordLookup;
use bembel_store::state::{self, WordRow};
use bembel_store::{Conn, DbResultExt};
use serde_json::Value;
use uuid::Uuid;

use crate::pack::PackRegistry;

/// The words that commands, rules and queries of one branch see: the words
/// of the space, and the pinned published words of other spaces.
#[derive(Debug, Clone)]
pub struct WordSet {
    space: SpaceName,
    words: BTreeMap<WordName, Word>,
    /// Published words of other spaces, by their pin.
    pins: BTreeMap<WordRef, Word>,
    packs: PackRegistry,
    secret_ref_schemes: Vec<String>,
}

/// The fields of a kind or an aspect.
fn fields_mut(declaration: &mut Declaration) -> Option<&mut BTreeMap<String, FieldDef>> {
    match declaration {
        Declaration::Kind(kind) => Some(&mut kind.fields),
        Declaration::Aspect(aspect) => Some(&mut aspect.fields),
        _ => None,
    }
}

/// Marks a field of a branch word `sensitive` when main marks it: the
/// stricter word wins, so that a branch never shows a value that main
/// hides. An example is a word that the branch changed before main made
/// one of its fields sensitive.
async fn keep_main_sensitive(
    conn: &mut Conn,
    space: i16,
    main: Uuid,
    rows: &mut [WordRow],
) -> Result<()> {
    let names: Vec<&str> = rows
        .iter()
        .filter(|r| r.branch != main && matches!(r.wtype.as_str(), "kind" | "aspect"))
        .map(|r| r.name.as_str())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let main_rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT name, body FROM word WHERE space = $1 AND branch = $2 AND name = ANY($3)",
    )
    .bind(space)
    .bind(main)
    .bind(&names)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let fault = |name: &str| Problem::internal(format!("word {name}: bad body"));
    for (name, body) in main_rows {
        let mut on_main: Declaration = serde_json::from_value(body).map_err(|_| fault(&name))?;
        let Some(main_fields) = fields_mut(&mut on_main) else {
            continue;
        };
        let hidden: Vec<&String> = main_fields
            .iter()
            .filter(|(_, def)| def.sensitive)
            .map(|(field, _)| field)
            .collect();
        if hidden.is_empty() {
            continue;
        }
        let Some(row) = rows.iter_mut().find(|r| r.name == name && r.branch != main) else {
            continue;
        };
        let mut declaration: Declaration =
            serde_json::from_value(row.body.clone()).map_err(|_| fault(&name))?;
        let Some(fields) = fields_mut(&mut declaration) else {
            continue;
        };
        let mut changed = false;
        for field in hidden {
            if let Some(def) = fields.get_mut(field)
                && !def.sensitive
            {
                def.sensitive = true;
                changed = true;
            }
        }
        if changed {
            row.body = serde_json::to_value(&declaration).map_err(Problem::internal)?;
        }
    }
    Ok(())
}

/// The word of a stored row. A bad row is a fault.
pub fn word_of_row(row: &WordRow) -> Result<Word> {
    let fault = |what: &str| Problem::internal(format!("word {}: bad {what}", row.name));
    Ok(Word {
        name: row.name.parse().map_err(|_| fault("name"))?,
        wtype: row.wtype.parse().map_err(|_| fault("type"))?,
        release: u32::try_from(row.release).map_err(|_| fault("release"))?,
        revision: u32::try_from(row.revision).map_err(|_| fault("revision"))?,
        state: row.state.parse().map_err(|_| fault("state"))?,
        published: row.published,
        seq: row.seq,
        declaration: serde_json::from_value(row.body.clone()).map_err(|_| fault("body"))?,
    })
}

impl WordSet {
    pub fn new(space: SpaceName, words: impl IntoIterator<Item = Word>) -> Self {
        Self {
            space,
            words: words.into_iter().map(|w| (w.name.clone(), w)).collect(),
            pins: BTreeMap::new(),
            packs: PackRegistry::default(),
            secret_ref_schemes: vec!["vault".into(), "k8s".into()],
        }
    }

    /// Sets the packs that check values of pack types.
    pub fn with_packs(mut self, packs: PackRegistry) -> Self {
        self.packs = packs;
        self
    }

    pub fn with_secret_ref_schemes(mut self, schemes: Vec<String>) -> Self {
        self.secret_ref_schemes = schemes;
        self
    }

    /// Loads the words of a branch: each overlay row, else the main row.
    /// It also loads the published words of other spaces that they pin.
    pub async fn load(
        conn: &mut Conn,
        space: &SpaceName,
        id: i16,
        branch: Uuid,
        main: Uuid,
    ) -> Result<Self> {
        let mut rows = state::words_on_branch(conn, id, branch, main).await.db()?;
        if branch != main {
            keep_main_sensitive(conn, id, main, &mut rows).await?;
        }
        Self::of_rows(conn, space, &rows).await
    }

    /// Loads the words of main as they were at a `seq`, from the history.
    /// Pins load as in [`WordSet::load`].
    pub async fn load_as_of(
        conn: &mut Conn,
        space: &SpaceName,
        id: i16,
        main: Uuid,
        seq: i64,
    ) -> Result<Self> {
        let rows: Vec<WordRow> = sqlx::query_as(
            "SELECT space, branch, name, wtype, release, revision, state, published, body, \
             NULL::jsonb AS base, NULL::bigint AS base_seq, lower(seqs) AS seq \
             FROM word_history WHERE space = $1 AND branch = $2 AND seqs @> $3::bigint",
        )
        .bind(id)
        .bind(main)
        .bind(seq)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        Self::of_rows(conn, space, &rows).await
    }

    async fn of_rows(conn: &mut Conn, space: &SpaceName, rows: &[WordRow]) -> Result<Self> {
        let words = rows.iter().map(word_of_row).collect::<Result<Vec<_>>>()?;
        let mut set = Self::new(space.clone(), words);
        let pins: BTreeSet<WordRef> = set
            .words
            .values()
            .flat_map(|w| set.pins_of(&w.declaration))
            .collect();
        set.load_pins(conn, pins).await?;
        Ok(set)
    }

    /// The references of a declaration to words of other spaces.
    pub fn pins_of(&self, declaration: &Declaration) -> Vec<WordRef> {
        crate::declare::references(declaration)
            .into_iter()
            .map(|r| r.target.clone())
            .filter(|r| r.space.as_ref().is_some_and(|s| *s != self.space))
            .collect()
    }

    /// Loads pinned words of other spaces that the set does not hold yet.
    /// A pin finds a published word in main of its space, in the current
    /// release or in a joined release. A pin without a published word
    /// stays out of the set.
    pub async fn load_pins(
        &mut self,
        conn: &mut Conn,
        pins: impl IntoIterator<Item = WordRef>,
    ) -> Result<()> {
        let wanted: Vec<WordRef> = pins
            .into_iter()
            .filter(|p| p.space.as_ref().is_some_and(|s| *s != self.space))
            .filter(|p| p.release.is_some() && !self.pins.contains_key(p))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let spaces: Vec<String> = wanted.iter().map(space_of).collect();
        let names: Vec<String> = wanted.iter().map(|p| p.name.to_string()).collect();
        let rows: Vec<PinRow> = sqlx::query_as(
            "SELECT s.name AS space_name, w.space, w.branch, w.name, w.wtype, w.release, \
             w.revision, w.state, w.published, w.body, w.base, w.base_seq, w.seq \
             FROM word w JOIN space s ON s.id = w.space \
             JOIN branch b ON b.id = w.branch AND b.is_main \
             WHERE (s.name, w.name) IN (SELECT * FROM unnest($1::text[], $2::text[]))",
        )
        .bind(&spaces)
        .bind(&names)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let mut older = Vec::new();
        for pin in wanted {
            let row = rows
                .iter()
                .find(|r| r.space_name == space_of(&pin) && r.row.name == pin.name.to_string());
            let Some(row) = row.filter(|r| r.row.published) else {
                continue;
            };
            let current = word_of_row(&row.row)?;
            if Some(current.release) == pin.release {
                self.pins.insert(pin, current);
            } else {
                older.push((pin, current));
            }
        }
        for (pin, current) in older {
            let body: Option<(Value,)> = sqlx::query_as(
                "SELECT r.body FROM word_release r JOIN space s ON s.id = r.space \
                 WHERE s.name = $1 AND r.name = $2 AND r.release = $3",
            )
            .bind(space_of(&pin))
            .bind(pin.name.to_string())
            .bind(pin.release.and_then(|r| i32::try_from(r).ok()))
            .fetch_optional(&mut *conn)
            .await
            .db()?;
            if let Some((body,)) = body {
                let declaration = serde_json::from_value(body)
                    .map_err(|_| Problem::internal(format!("word release {pin}: bad body")))?;
                let release = pin.release.unwrap_or(1);
                self.pins.insert(
                    pin,
                    Word {
                        release,
                        declaration,
                        ..current
                    },
                );
            }
        }
        Ok(())
    }

    pub fn space(&self) -> &SpaceName {
        &self.space
    }

    /// The packs that check values of pack types.
    pub fn packs(&self) -> &PackRegistry {
        &self.packs
    }

    /// The count of words of the space.
    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// The highest `seq` of the words of the space.
    pub fn max_seq(&self) -> i64 {
        self.words.values().map(|w| w.seq).max().unwrap_or(0)
    }

    /// The front door: the published words of the space.
    pub fn published(&self) -> impl Iterator<Item = &Word> {
        self.words.values().filter(|w| w.published)
    }

    /// The pinned published words of other spaces.
    pub fn pins(&self) -> impl Iterator<Item = (&WordRef, &Word)> {
        self.pins.iter()
    }

    /// Removes a word of the space and returns it.
    pub fn take(&mut self, name: &WordName) -> Option<Word> {
        self.words.remove(name)
    }

    pub fn get(&self, name: &WordName) -> Option<&Word> {
        self.words.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Word> {
        self.words.values()
    }

    pub fn of_type(&self, wtype: WordType) -> impl Iterator<Item = &Word> {
        self.words.values().filter(move |w| w.wtype == wtype)
    }

    /// Adds or replaces a word of the space.
    pub fn put(&mut self, word: Word) {
        self.words.insert(word.name.clone(), word);
    }

    /// Adds a pinned published word of another space.
    pub fn pin(&mut self, pin: WordRef, word: Word) {
        self.pins.insert(pin, word);
    }

    /// The word that a reference names. A word in state `retired` counts.
    pub fn resolve(&self, name: &WordRef) -> Option<&Word> {
        match &name.space {
            Some(space) if *space != self.space => self.pins.get(name),
            _ => self
                .words
                .get(&name.name)
                .filter(|w| name.release.is_none_or(|r| r == w.release)),
        }
    }

    /// The fields of a kind with the fields of its aspects, by path.
    pub fn fields_of(&self, kind: &WordName) -> BTreeMap<FieldPath, &FieldDef> {
        let aspects = self.aspects_of(&WordRef::local(kind.clone()));
        self.fields_with(kind, aspects)
    }

    /// The fields of a kind with the fields of all aspects that apply to it,
    /// also of retired aspects. A record can hold values of an aspect until
    /// the join that retires the aspect removes them.
    pub fn all_fields_of(&self, kind: &WordName) -> BTreeMap<FieldPath, &FieldDef> {
        let aspects = self
            .words
            .values()
            .filter(|w| match &w.declaration {
                Declaration::Aspect(aspect) => aspect.applies_to.iter().any(|k| k.name == *kind),
                _ => false,
            })
            .collect();
        self.fields_with(kind, aspects)
    }

    fn fields_with<'a>(
        &'a self,
        kind: &WordName,
        aspects: Vec<&'a Word>,
    ) -> BTreeMap<FieldPath, &'a FieldDef> {
        let mut fields = BTreeMap::new();
        let own = self.words.get(kind).into_iter();
        for word in own.chain(aspects) {
            for (name, def) in word.declaration.fields().into_iter().flatten() {
                if let Ok(path) = FieldPath::new(word.name.clone(), name) {
                    fields.insert(path, def);
                }
            }
        }
        fields
    }
}

fn space_of(pin: &WordRef) -> String {
    pin.space
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// A word row of main with the name of its space.
#[derive(sqlx::FromRow)]
struct PinRow {
    space_name: String,
    #[sqlx(flatten)]
    row: WordRow,
}

impl WordLookup for WordSet {
    fn word(&self, name: &WordRef) -> Option<&Word> {
        self.resolve(name)
    }

    fn field(&self, path: &FieldPath) -> Option<&FieldDef> {
        self.words
            .get(&path.word)
            .or_else(|| self.pins.values().find(|w| w.name == path.word))?
            .declaration
            .fields()?
            .get(&path.field)
    }

    fn aspects_of(&self, kind: &WordRef) -> Vec<&Word> {
        self.words
            .values()
            .filter(|w| w.state != WordState::Retired)
            .filter(|w| match &w.declaration {
                Declaration::Aspect(aspect) => {
                    aspect.applies_to.iter().any(|k| k.name == kind.name)
                }
                _ => false,
            })
            .collect()
    }

    fn list_has(&self, list: &WordRef, value: &str) -> Option<bool> {
        match &self.resolve(list)?.declaration {
            Declaration::List(decl) => Some(decl.values.iter().any(|v| v.value == value)),
            _ => None,
        }
    }
}

impl ValueContext for WordSet {
    fn list_has(&self, list: &WordRef, value: &str) -> Option<bool> {
        WordLookup::list_has(self, list, value)
    }

    fn secret_ref_schemes(&self) -> &[String] {
        &self.secret_ref_schemes
    }

    fn pack_value(&self, ty: FieldType, value: &Value) -> std::result::Result<Value, String> {
        self.packs.check_value(ty, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(yaml: &str) -> Word {
        let declaration: Declaration = declaration(yaml);
        Word {
            name: declaration.name().clone(),
            wtype: declaration.word_type(),
            release: 1,
            revision: 1,
            state: WordState::Active,
            published: declaration.published(),
            seq: 1,
            declaration,
        }
    }

    // JSON is enough here; the engine has no YAML reader.
    fn declaration(json: &str) -> Declaration {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn lookup_of_words_fields_and_lists() {
        let set = WordSet::new(
            "cfg".parse().unwrap(),
            [
                word(
                    r#"{"word": "kind", "name": "config/host", "description": "A host.",
                    "fields": {"fqdn": {"type": "string"}}}"#,
                ),
                word(
                    r#"{"word": "aspect", "name": "config/patching", "description": "Patch data.",
                    "applies_to": ["config/host"], "fields": {"ring": {"type": "enum", "list": "config/ring"}}}"#,
                ),
                word(
                    r#"{"word": "list", "name": "config/ring", "description": "Rings.",
                    "values": ["early", "late"]}"#,
                ),
            ],
        );
        let host: WordName = "config/host".parse().unwrap();
        assert_eq!(set.fields_of(&host).len(), 2);
        let ring: FieldPath = "config/patching.ring".parse().unwrap();
        assert_eq!(WordLookup::field(&set, &ring).unwrap().ty, FieldType::Enum);
        let list: WordRef = "config/ring".parse().unwrap();
        assert_eq!(WordLookup::list_has(&set, &list, "late"), Some(true));
        assert_eq!(WordLookup::list_has(&set, &list, "never"), Some(false));
        assert!(set.resolve(&"config/host@2".parse().unwrap()).is_none());
        assert!(
            set.pack_value(FieldType::Cidr, &"192.0.2.0/24".into())
                .is_err()
        );
    }
}
