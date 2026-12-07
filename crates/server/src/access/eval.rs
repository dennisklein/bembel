//! The permissions of an actor in a space or the landscape: roles from the
//! grants of the subject, its teams and the owner team of the space, cut to
//! the scopes, minus the forbidden list of agents, after the subject kind
//! rules. See `design/access#evaluation`.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bembel_core::{
    Actor, Clock, Permission, Result, Role, Scope, SpaceName, SubjectKind, Timestamp,
};
use bembel_engine::Engine;
use bembel_store::{Conn, DbResultExt, Pool};
use sqlx::FromRow;
use sqlx::postgres::PgListener;
use uuid::Uuid;

use super::CHANNEL;

/// The life of the cached grants of one subject.
pub const CACHE_TTL: Duration = Duration::from_secs(30);

/// Grows with each grant change in this process. A cache entry of an older
/// epoch is stale.
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// Makes all cached grants of this process stale. Other replicas learn of
/// the change through `NOTIFY` on [`CHANNEL`].
pub fn invalidate() {
    EPOCH.fetch_add(1, Ordering::Relaxed);
}

/// The permissions that roles give an actor of a kind under scopes. Service
/// roles count only for services. An agent loses the forbidden list. The
/// subject kind rules come last.
pub fn effective(
    kind: SubjectKind,
    roles: impl IntoIterator<Item = Role>,
    scopes: &BTreeSet<Scope>,
) -> BTreeSet<Permission> {
    let for_person = matches!(kind, SubjectKind::Person | SubjectKind::Agent);
    let mut permissions: BTreeSet<Permission> = roles
        .into_iter()
        .filter(|role| !(for_person && role.is_service_role()))
        .flat_map(|role| role.permissions().iter().copied())
        .collect();
    permissions.retain(|p| Scope::any_allows(scopes, *p));
    if kind == SubjectKind::Agent {
        permissions.retain(|p| !Permission::FORBIDDEN_FOR_AGENTS.contains(p));
    }
    permissions.retain(|p| p.allowed_for(kind));
    permissions
}

/// One grant of the subject or of one of its teams.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct GrantEntry {
    pub role: String,
    /// `None`: the landscape.
    pub space: Option<i16>,
    pub targets: Option<Vec<String>>,
    pub expires_at: Option<Timestamp>,
}

/// The cached grants of one subject.
#[derive(Debug, Clone)]
struct Holder {
    disabled: bool,
    teams: Vec<Uuid>,
    grants: Vec<GrantEntry>,
    loaded: Instant,
    epoch: u64,
}

impl Holder {
    fn fresh(&self) -> bool {
        self.epoch == EPOCH.load(Ordering::Relaxed) && self.loaded.elapsed() < CACHE_TTL
    }

    /// The roles in a space (`Some((id, owner_team))`) or the landscape.
    fn roles(&self, space: Option<(i16, Uuid)>, now: Timestamp) -> Vec<Role> {
        let mut roles: Vec<Role> = self
            .grants
            .iter()
            .filter(|g| g.expires_at.is_none_or(|end| end > now))
            .filter(|g| g.space.is_none() || g.space == space.map(|(id, _)| id))
            .filter_map(|g| g.role.parse().ok())
            .collect();
        if let Some((_, owner)) = space
            && self.teams.contains(&owner)
        {
            roles.push(Role::Owner);
        }
        roles
    }
}

/// The evaluator: [`bembel_engine::Access`] over the grant tables, with a
/// cache of 30 s for each subject.
pub struct Evaluator {
    pool: Pool,
    clock: Arc<dyn Clock>,
    cache: Mutex<HashMap<Uuid, Holder>>,
    listening: AtomicBool,
    me: Weak<Evaluator>,
}

impl Evaluator {
    pub fn new(engine: &Engine) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            pool: engine.pool.clone(),
            clock: engine.clock.clone(),
            cache: Mutex::new(HashMap::new()),
            listening: AtomicBool::new(false),
            me: me.clone(),
        })
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Holder>> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drops the cached grants of a subject, or of all with `*`.
    fn forget(&self, payload: &str) {
        match payload.parse::<Uuid>() {
            Ok(subject) => {
                self.cache().remove(&subject);
            }
            Err(_) => self.cache().clear(),
        }
    }

    /// Starts the listener for grant changes of other replicas, one time.
    fn listen(&self) {
        if self.listening.swap(true, Ordering::AcqRel) || self.pool.is_closed() {
            return;
        }
        let (me, pool) = (self.me.clone(), self.pool.clone());
        tokio::spawn(async move {
            let ended = listen(me.clone(), pool).await;
            if let Some(me) = me.upgrade() {
                me.listening.store(false, Ordering::Release);
            }
            if let Err(error) = ended {
                tracing::debug!(%error, "the listener for grant changes stops");
            }
        });
    }

    async fn holder(&self, conn: &mut Conn, subject: Uuid) -> Result<Holder> {
        self.listen();
        if let Some(holder) = self.cache().get(&subject).filter(|h| h.fresh()) {
            return Ok(holder.clone());
        }
        let epoch = EPOCH.load(Ordering::Relaxed);
        let disabled: Option<bool> =
            sqlx::query_scalar("SELECT disabled FROM subject WHERE id = $1")
                .bind(subject)
                .fetch_optional(&mut *conn)
                .await
                .db()?;
        let teams: Vec<Uuid> =
            sqlx::query_scalar("SELECT team FROM subject_team WHERE subject = $1")
                .bind(subject)
                .fetch_all(&mut *conn)
                .await
                .db()?;
        let grants: Vec<GrantEntry> = sqlx::query_as(
            "SELECT role, space, targets, expires_at FROM grant_row \
             WHERE subject = $1 OR subject IN (SELECT team FROM subject_team WHERE subject = $1)",
        )
        .bind(subject)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        let holder = Holder {
            disabled: disabled.unwrap_or(true),
            teams,
            grants,
            loaded: Instant::now(),
            epoch,
        };
        self.cache().insert(subject, holder.clone());
        Ok(holder)
    }

    /// All permissions of the actor in a space, or in the landscape with
    /// `None`. An unknown space gives none.
    pub async fn permissions(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: Option<&SpaceName>,
    ) -> Result<BTreeSet<Permission>> {
        if actor.kind() == SubjectKind::System {
            return Ok(Permission::ALL.iter().copied().collect());
        }
        let holder_id = match actor.kind() {
            SubjectKind::Person | SubjectKind::Agent => actor.person(),
            SubjectKind::Service => Some(actor.subject),
            _ => None,
        };
        let Some(holder_id) = holder_id else {
            return Ok(BTreeSet::new());
        };
        let holder = self.holder(conn, holder_id.uuid()).await?;
        if holder.disabled {
            return Ok(BTreeSet::new());
        }
        let place = match space {
            None => None,
            Some(name) => {
                if actor
                    .spaces
                    .as_ref()
                    .is_some_and(|list| !list.contains(name))
                {
                    return Ok(BTreeSet::new());
                }
                let row: Option<(i16, Uuid)> =
                    sqlx::query_as("SELECT id, owner_team FROM space WHERE name = $1")
                        .bind(name.as_str())
                        .fetch_optional(&mut *conn)
                        .await
                        .db()?;
                match row {
                    Some(row) => Some(row),
                    None => return Ok(BTreeSet::new()),
                }
            }
        };
        let roles = holder.roles(place, self.clock.now());
        Ok(effective(actor.kind(), roles, &actor.scopes))
    }
}

async fn listen(me: Weak<Evaluator>, pool: Pool) -> std::result::Result<(), sqlx::Error> {
    let mut listener = PgListener::connect_with(&pool).await?;
    listener.listen(CHANNEL).await?;
    loop {
        let notification = listener.try_recv().await?;
        let Some(evaluator) = me.upgrade() else {
            return Ok(());
        };
        match notification {
            Some(notification) => evaluator.forget(notification.payload()),
            // The connection was lost: changes may be lost too.
            None => evaluator.forget("*"),
        }
    }
}

#[async_trait]
impl bembel_engine::Access for Evaluator {
    async fn can(
        &self,
        conn: &mut Conn,
        actor: &Actor,
        space: Option<&SpaceName>,
        permission: Permission,
    ) -> Result<bool> {
        Ok(self
            .permissions(conn, actor, space)
            .await?
            .contains(&permission))
    }
}

/// True when a `puller` grant of the actor in the space names the export
/// target, or names no targets.
pub async fn pull_target_allowed(
    conn: &mut Conn,
    actor: &Actor,
    space: &SpaceName,
    target: &str,
    now: Timestamp,
) -> Result<bool> {
    let lists: Vec<Option<Vec<String>>> = sqlx::query_scalar(
        "SELECT g.targets FROM grant_row g JOIN space s ON s.id = g.space \
         WHERE g.subject = $1 AND s.name = $2 AND g.role = 'puller' \
           AND (g.expires_at IS NULL OR g.expires_at > $3)",
    )
    .bind(actor.subject.uuid())
    .bind(space.as_str())
    .bind(now)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(lists
        .iter()
        .any(|list| list.as_ref().is_none_or(|l| l.iter().any(|t| t == target))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Permission::*;

    fn set(items: &[Permission]) -> BTreeSet<Permission> {
        items.iter().copied().collect()
    }

    fn scopes(items: &[Scope]) -> BTreeSet<Scope> {
        items.iter().copied().collect()
    }

    fn all_scopes() -> BTreeSet<Scope> {
        Scope::ALL.iter().copied().collect()
    }

    /// Role × permission × scope × subject kind: each cell of the table of
    /// `design/access`.
    #[test]
    fn role_permission_scope_table() {
        let session = all_scopes();
        let person = |role| effective(SubjectKind::Person, [role], &session);
        let service = |role| effective(SubjectKind::Service, [role], &session);
        let agent = |role| effective(SubjectKind::Agent, [role], &session);

        assert_eq!(person(Role::Viewer), set(&[SpaceRead]));
        assert_eq!(
            person(Role::Editor),
            set(&[SpaceRead, BranchWrite, WordWrite, JoinRequest])
        );
        assert_eq!(
            person(Role::Owner),
            set(&[
                SpaceRead,
                BranchWrite,
                WordWrite,
                JoinRequest,
                JoinApprove,
                ExportAdmin,
                SpaceAdmin
            ])
        );
        assert_eq!(
            person(Role::Admin),
            set(&[
                SpaceRead,
                BranchWrite,
                WordWrite,
                JoinRequest,
                JoinApprove,
                ExportAdmin,
                SpaceAdmin,
                LandscapeAdmin,
                AuditRead
            ])
        );
        // Service roles have no effect for a person.
        for role in [Role::Observer, Role::Writer, Role::Puller, Role::Enroller] {
            assert!(person(role).is_empty(), "{role}");
            assert!(agent(role).is_empty(), "{role}");
        }
        assert_eq!(service(Role::Observer), set(&[SpaceRead, ObserveWrite]));
        assert_eq!(
            service(Role::Writer),
            set(&[SpaceRead, ObserveWrite, MainWrite])
        );
        assert_eq!(service(Role::Puller), set(&[ExportPull]));
        assert_eq!(service(Role::Enroller), set(&[TokenEnroll]));
        // `join.approve` only for persons; `main.write` only for services.
        assert!(!service(Role::Owner).contains(&JoinApprove));
        assert!(person(Role::Owner).contains(&JoinApprove));
        // An agent keeps only what is not on the forbidden list.
        assert_eq!(
            agent(Role::Admin),
            set(&[SpaceRead, BranchWrite, WordWrite, JoinRequest])
        );

        // Each scope allows only its permissions.
        let with = |kind, role, list: &[Scope]| effective(kind, [role], &scopes(list));
        assert_eq!(
            with(SubjectKind::Person, Role::Owner, &[Scope::Read]),
            set(&[SpaceRead])
        );
        assert_eq!(
            with(SubjectKind::Person, Role::Owner, &[Scope::Write]),
            set(&[BranchWrite, WordWrite, JoinRequest])
        );
        assert_eq!(
            with(SubjectKind::Person, Role::Owner, &[Scope::Join]),
            set(&[JoinApprove])
        );
        assert_eq!(
            with(SubjectKind::Person, Role::Admin, &[Scope::Admin]),
            set(&[SpaceAdmin, ExportAdmin, LandscapeAdmin, AuditRead])
        );
        assert_eq!(
            with(SubjectKind::Service, Role::Writer, &[Scope::Main]),
            set(&[MainWrite])
        );
        assert_eq!(
            with(SubjectKind::Service, Role::Writer, &[Scope::Observe]),
            set(&[ObserveWrite])
        );
        assert_eq!(
            with(SubjectKind::Service, Role::Puller, &[Scope::Pull]),
            set(&[ExportPull])
        );
        assert_eq!(
            with(SubjectKind::Service, Role::Enroller, &[Scope::Enroll]),
            set(&[TokenEnroll])
        );
        assert!(with(SubjectKind::Service, Role::Puller, &[Scope::Read]).is_empty());
        assert!(with(SubjectKind::Person, Role::Owner, &[]).is_empty());
    }

    /// Each permission is reachable for some kind, role and scope, and an
    /// agent never reaches a forbidden one.
    #[test]
    fn every_cell_of_the_full_product() {
        for kind in [
            SubjectKind::Person,
            SubjectKind::Service,
            SubjectKind::Agent,
        ] {
            for role in Role::ALL {
                for scope in Scope::ALL {
                    let got = effective(kind, [*role], &scopes(&[*scope]));
                    for p in &got {
                        assert!(role.permissions().contains(p));
                        assert!(scope.permissions().contains(p));
                        assert!(p.allowed_for(kind));
                        if kind == SubjectKind::Agent {
                            assert!(!Permission::FORBIDDEN_FOR_AGENTS.contains(p));
                        }
                        if kind != SubjectKind::Service {
                            assert!(!role.is_service_role());
                        }
                    }
                }
            }
        }
        for p in Permission::ALL {
            let reachable = [SubjectKind::Person, SubjectKind::Service].iter().any(|k| {
                Role::ALL
                    .iter()
                    .any(|r| effective(*k, [*r], &all_scopes()).contains(p))
            });
            assert!(reachable, "{p}");
        }
    }

    #[test]
    fn roles_of_a_holder() {
        let now = Timestamp::default();
        let team = Uuid::from_u128(7);
        let grant = |role: &str, space, expires_at| GrantEntry {
            role: role.into(),
            space,
            targets: None,
            expires_at,
        };
        let holder = Holder {
            disabled: false,
            teams: vec![team],
            grants: vec![
                grant("viewer", None, None),
                grant("editor", Some(2), None),
                grant("owner", Some(3), Some(now)),
            ],
            loaded: Instant::now(),
            epoch: EPOCH.load(Ordering::Relaxed),
        };
        assert_eq!(holder.roles(None, now), [Role::Viewer]);
        assert_eq!(
            holder.roles(Some((2, Uuid::nil())), now),
            [Role::Viewer, Role::Editor]
        );
        // An expired grant has no effect; the owner team holds `owner`.
        assert_eq!(holder.roles(Some((3, Uuid::nil())), now), [Role::Viewer]);
        assert_eq!(
            holder.roles(Some((4, team)), now),
            [Role::Viewer, Role::Owner]
        );
        assert!(holder.fresh());
        invalidate();
        assert!(!holder.fresh());
    }
}
