//! Spaces: create with packs, update, list. See `design/data-model#landscape-and-spaces`.

use std::collections::{BTreeMap, BTreeSet};

use bembel_core::dto::words::{SpaceCreate, SpaceUpdate};
use bembel_core::event::EventType;
use bembel_core::id::{SpaceName, WordRef, to_uuid};
use bembel_core::page::Page;
use bembel_core::space::{Space, SpaceKind, SpaceSettings};
use bembel_core::word::{Declaration, Word, WordState, WordType};
use bembel_core::{Actor, Code, Permission, Problem, Result};
use bembel_store::landscape::{self, NewSpace, SpaceRow};
use bembel_store::state;
use bembel_store::{Conn, DbResultExt, SeqLock};
use serde_json::Value;

use crate::declare;
use crate::engine::Engine;
use crate::word_commands::{changed_payload, put_word};
use crate::wordset::WordSet;
use crate::write::WriteCx;
use crate::write::before_commit;

/// The most characters of a space title.
const TITLE_MAX: usize = 200;

fn title(pointer: &str, title: &str) -> Result<String> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > TITLE_MAX {
        return Err(Problem::validation(
            pointer,
            "a title has 1 to 200 characters",
        ));
    }
    Ok(title.to_owned())
}

fn space_of(row: &SpaceRow) -> Result<Space> {
    row.to_space().map_err(Problem::internal)
}

impl Engine {
    /// `spaces.list`: the spaces that the actor can read, in name order.
    pub async fn space_list(&self, actor: &Actor) -> Result<Page<Space>> {
        let mut conn = self.pool.acquire().await.db()?;
        let rows = landscape::spaces(&mut conn).await.db()?;
        let mut items = Vec::new();
        for row in rows {
            let space = space_of(&row)?;
            if self
                .access
                .can(&mut conn, actor, Some(&space.name), Permission::SpaceRead)
                .await?
            {
                items.push(space);
            }
        }
        Ok(Page::complete(items))
    }

    /// `spaces.get`.
    pub async fn space_get(&self, name: &SpaceName) -> Result<Space> {
        let mut conn = self.pool.acquire().await.db()?;
        space_of(&self.space(&mut conn, name).await?)
    }

    /// `spaces.create`: a space with its main branch, the `owner` grant of
    /// its owner team and the words of its packs, published, in one
    /// transaction.
    pub async fn space_create(&self, actor: &Actor, create: &SpaceCreate) -> Result<Space> {
        if create.kind == SpaceKind::System {
            return Err(Problem::validation(
                "/kind",
                "only the server makes system spaces",
            ));
        }
        let title = title("/title", &create.title)?;
        let words = self.pack_words(create)?;
        let mut tx = self.pool.begin().await.db()?;
        let space = self
            .create_in(&mut tx, actor, create, &title, words)
            .await?;
        before_commit(&mut tx, &space).await?;
        tx.commit().await.db()?;
        Ok(space)
    }

    async fn create_in(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        create: &SpaceCreate,
        title: &str,
        words: Vec<Word>,
    ) -> Result<Space> {
        if landscape::space_by_name(conn, create.name.as_str())
            .await
            .db()?
            .is_some()
        {
            return Err(Problem::new(Code::KeyTaken)
                .detail(format!("the space {} exists", create.name))
                .with("pointer", "/name"));
        }
        let team = landscape::team_by_handle(conn, &create.owner_team)
            .await
            .db()?
            .ok_or_else(|| {
                Problem::validation("/owner_team", format!("no team {}", create.owner_team))
            })?;
        let id = landscape::create_space(
            conn,
            &NewSpace {
                name: &create.name,
                title,
                kind: create.kind,
                owner_team: team.id,
                packs: &create.packs,
                settings: &SpaceSettings::default(),
                main_branch: to_uuid(self.ids.ulid()),
            },
        )
        .await
        .db()?;
        sqlx::query(
            "INSERT INTO grant_row (id, subject, role, space, created_by) \
             VALUES ($1, $2, 'owner', $3, $4)",
        )
        .bind(to_uuid(self.ids.ulid()))
        .bind(team.id)
        .bind(id)
        .bind(actor.subject.uuid())
        .execute(&mut *conn)
        .await
        .db()?;
        if !words.is_empty() {
            self.put_pack_words(conn, actor, id, &create.name, words)
                .await?;
        }
        let row = landscape::space_by_id(conn, id)
            .await
            .db()?
            .ok_or_else(|| Problem::internal("the new space went away"))?;
        space_of(&row)
    }

    /// The words of the packs of a new space, published and checked
    /// together. A bad pack name or a bad pack word gives `422` at
    /// `/packs/{i}`.
    fn pack_words(&self, create: &SpaceCreate) -> Result<Vec<Word>> {
        let mut seen = BTreeSet::new();
        let mut from: BTreeMap<String, usize> = BTreeMap::new();
        let mut set = WordSet::new(create.name.clone(), [])
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        for (i, name) in create.packs.iter().enumerate() {
            let pointer = format!("/packs/{i}");
            if !seen.insert(name) {
                return Err(Problem::validation(
                    pointer,
                    format!("{name} is twice in packs"),
                ));
            }
            let pack = self
                .packs
                .get(name)
                .ok_or_else(|| Problem::validation(&pointer, format!("no pack {name}")))?;
            for mut declaration in pack.words() {
                declare::set_published(&mut declaration, true);
                let declaration = declare::without_release(declaration);
                let word = Word {
                    name: declaration.name().clone(),
                    wtype: declaration.word_type(),
                    release: 1,
                    revision: 1,
                    state: WordState::Active,
                    published: true,
                    seq: 0,
                    declaration,
                };
                if set.get(&word.name).is_some() {
                    return Err(Problem::validation(
                        pointer,
                        format!("two packs declare the word {}", word.name),
                    ));
                }
                from.insert(word.name.to_string(), i);
                set.put(word);
            }
        }
        for word in set.iter() {
            let report = declare::check_pack_word(&set, &word.declaration, self.rules.as_ref());
            if !report.ok {
                let i = from[&word.name.to_string()];
                return Err(report.problem(&format!("/packs/{i}")));
            }
        }
        Ok(set.iter().cloned().collect())
    }

    /// Writes the pack words of a new space on main, each with its
    /// `word.changed` event, and moves `words_version` to 1.
    async fn put_pack_words(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        id: i16,
        name: &SpaceName,
        words: Vec<Word>,
    ) -> Result<()> {
        let space = landscape::space_by_id(conn, id)
            .await
            .db()?
            .ok_or_else(|| Problem::internal("the new space went away"))?;
        let mut lock = SeqLock::acquire(conn, id, self.config.limits.lock_wait)
            .await
            .db()?;
        let main = state::main_branch(conn, id).await.db()?;
        let mut set = WordSet::new(name.clone(), [])
            .with_packs(self.packs.clone())
            .with_secret_ref_schemes(self.config.secret_ref_schemes.clone());
        let mut cx = WriteCx {
            engine: self,
            conn: &mut *conn,
            actor,
            space: &space,
            space_name: name.clone(),
            branch: &main,
            main: main.id,
            lock: &mut lock,
            words: &mut set,
            command: None,
            events: Vec::new(),
            touched: BTreeSet::new(),
            words_touched: BTreeSet::new(),
            join: None,
        };
        for mut word in words {
            let payload = changed_payload(&word, false)?;
            word.seq = cx
                .emit(EventType::WordChanged, None, Some(&word.name), payload)
                .await?;
            put_word(&mut cx, word).await?;
        }
        let at = lock.at();
        let head = lock.finish(conn).await.db()?;
        state::set_branch_head(conn, main.id, head, at).await.db()?;
        sqlx::query("UPDATE space SET words_version = words_version + 1 WHERE id = $1")
            .bind(id)
            .execute(&mut *conn)
            .await
            .db()?;
        Ok(())
    }

    /// `spaces.update`: a new title, or new members of the settings. The
    /// other members stay. Words that the settings name must be in main.
    pub async fn space_update(&self, name: &SpaceName, update: &SpaceUpdate) -> Result<Space> {
        let title = update
            .title
            .as_deref()
            .map(|t| title("/title", t))
            .transpose()?;
        let mut tx = self.pool.begin().await.db()?;
        let space = self.update_in(&mut tx, name, update, title).await?;
        before_commit(&mut tx, &space).await?;
        tx.commit().await.db()?;
        Ok(space)
    }

    async fn update_in(
        &self,
        conn: &mut Conn,
        name: &SpaceName,
        update: &SpaceUpdate,
        title: Option<String>,
    ) -> Result<Space> {
        let row = self.space(conn, name).await?;
        sqlx::query("SELECT 1 FROM space WHERE id = $1 FOR UPDATE")
            .bind(row.id)
            .execute(&mut *conn)
            .await
            .db()?;
        let row = self.space(conn, name).await?;
        let mut settings = row.settings.clone();
        if let Some(members) = &update.settings {
            if let Value::Object(map) = &mut settings {
                map.extend(members.clone());
            } else {
                settings = Value::Object(members.clone());
            }
        }
        let parsed: SpaceSettings = serde_json::from_value(settings)
            .map_err(|e| Problem::validation("/settings", e.to_string()))?;
        if update.settings.is_some() {
            self.check_settings(conn, &row, &parsed).await?;
        }
        sqlx::query("UPDATE space SET title = $2, settings = $3 WHERE id = $1")
            .bind(row.id)
            .bind(title.as_deref().unwrap_or(&row.title))
            .bind(serde_json::to_value(&parsed).map_err(Problem::internal)?)
            .execute(&mut *conn)
            .await
            .db()?;
        space_of(&self.space(conn, name).await?)
    }

    /// Checks the words and the languages of new settings.
    async fn check_settings(
        &self,
        conn: &mut Conn,
        row: &SpaceRow,
        settings: &SpaceSettings,
    ) -> Result<()> {
        let name: SpaceName = row.name.parse().map_err(Problem::internal)?;
        let main = state::main_branch(conn, row.id).await.db()?;
        let mut words = WordSet::load(conn, &name, row.id, main.id, main.id).await?;
        let mut named: Vec<(String, &WordRef, WordType)> = Vec::new();
        for (i, gate) in settings.profile_gates.iter().enumerate() {
            let at = format!("/settings/profile_gates/{i}");
            named.push((format!("{at}/profile"), &gate.profile, WordType::Profile));
            for (k, kind) in gate.kinds.iter().enumerate() {
                named.push((format!("{at}/kinds/{k}"), kind, WordType::Kind));
            }
        }
        for (i, entry) in settings.direct_main.iter().enumerate() {
            let at = format!("/settings/direct_main/{i}");
            if entry.service.trim().is_empty() {
                return Err(Problem::validation(
                    format!("{at}/service"),
                    "the service has a name",
                ));
            }
            for (k, kind) in entry.kinds.iter().enumerate() {
                named.push((format!("{at}/kinds/{k}"), kind, WordType::Kind));
            }
        }
        let pins: Vec<WordRef> = named
            .iter()
            .filter(|(_, r, _)| r.space.as_ref().is_some_and(|s| *s != name))
            .map(|(_, r, _)| (*r).clone())
            .collect();
        words.load_pins(conn, pins).await?;
        for (pointer, word, wtype) in named {
            match words.resolve(word) {
                None => {
                    return Err(Problem::new(Code::WordUnknown)
                        .detail(format!("no word {word} in main"))
                        .with("pointer", pointer));
                }
                Some(found) if found.wtype != wtype || found.state == WordState::Retired => {
                    return Err(Problem::validation(
                        pointer,
                        format!("{word} is not an active {wtype}"),
                    ));
                }
                Some(found) => {
                    if let (WordType::Profile, Declaration::Profile(profile)) =
                        (wtype, &found.declaration)
                        && profile.applies_to.is_empty()
                    {
                        return Err(Problem::validation(
                            pointer,
                            "the profile applies to no kind",
                        ));
                    }
                }
            }
        }
        let languages = &settings.languages;
        if languages.is_empty() || languages.len() > 20 {
            return Err(Problem::validation(
                "/settings/languages",
                "a space has 1 to 20 languages",
            ));
        }
        let mut seen = BTreeSet::new();
        for (i, tag) in languages.iter().enumerate() {
            if !is_language_tag(tag) || !seen.insert(tag.to_ascii_lowercase()) {
                return Err(Problem::validation(
                    format!("/settings/languages/{i}"),
                    format!("{tag} is not a new BCP 47 tag"),
                ));
            }
        }
        Ok(())
    }
}

/// A simple BCP 47 tag: a language of 2 or 3 letters and subtags of 1 to
/// 8 letters or digits.
fn is_language_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or_default();
    (2..=3).contains(&language.len())
        && language.chars().all(|c| c.is_ascii_alphabetic())
        && parts.all(|p| (1..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_tags() {
        for good in ["en", "de", "de-CH", "zh-Hant-TW", "gsw"] {
            assert!(is_language_tag(good), "{good}");
        }
        for bad in ["", "e", "english", "en_GB", "en-", "en-toolongsubtag"] {
            assert!(!is_language_tag(bad), "{bad}");
        }
    }

    #[test]
    fn titles() {
        assert_eq!(title("/title", "  Network ").unwrap(), "Network");
        assert!(title("/title", "  ").is_err());
        assert!(title("/title", &"x".repeat(201)).is_err());
    }
}
