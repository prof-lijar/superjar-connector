use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub listen: String,
    pub origin: String,
    pub device: String,
    pub database: PathBuf,
    pub worker_socket: PathBuf,
    pub worker_uid: u32,
    pub max_sessions: usize,
    pub max_connections: usize,
    pub audit_days: i64,
    #[serde(default)]
    pub owner_profile: Option<OwnerProfile>,
    #[serde(default)]
    pub local_development: bool,
}

pub const DOT_PROFILE: &str = "dot-default";
pub const OWNER_PROFILE: &str = "owner-default";

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerProfile {
    pub principal_id: String,
    pub worker_socket: PathBuf,
    pub worker_uid: u32,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let config: Self = toml::from_str(&fs::read_to_string(path)?)?;
        let listen: std::net::SocketAddr = config.listen.parse()?;
        ensure!(listen.ip().is_loopback(), "listen address must be loopback");
        if config.local_development {
            ensure!(
                config.origin == format!("http://{}", config.listen),
                "development origin must match the loopback listener"
            );
        } else {
            ensure!(
                config.origin.starts_with("https://"),
                "HTTPS origin required"
            );
        }
        let authority = config
            .origin
            .split_once("://")
            .map(|(_, authority)| authority)
            .unwrap_or("");
        ensure!(
            !authority.is_empty()
                && authority
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric()
                        || matches!(ch, '.' | '-' | ':' | '[' | ']')),
            "origin must contain a scheme and authority"
        );
        ensure!(
            !config.origin.ends_with('/')
                && config.max_sessions > 0
                && config.max_sessions <= 32
                && config.max_connections > 0
                && config.max_connections <= 16
                && (1..=365).contains(&config.audit_days),
            "invalid config limits"
        );
        ensure!(config.worker_uid != 0, "worker must be non-root");
        if let Some(owner) = &config.owner_profile {
            ensure!(
                Uuid::parse_str(&owner.principal_id)?.to_string() == owner.principal_id
                    && owner.worker_uid != 0
                    && owner.worker_socket != config.worker_socket
                    && (config.local_development || owner.worker_uid != config.worker_uid),
                "invalid owner profile"
            );
        }
        Ok(config)
    }

    pub fn creation_profile(&self, principal: &Principal) -> Option<&'static str> {
        if principal.owner() {
            self.owner_profile
                .as_ref()
                .filter(|profile| profile.principal_id == principal.id)
                .map(|_| OWNER_PROFILE)
        } else {
            Some(DOT_PROFILE)
        }
    }

    pub fn worker(&self, profile: &str) -> Option<(&Path, u32)> {
        match profile {
            DOT_PROFILE => Some((&self.worker_socket, self.worker_uid)),
            OWNER_PROFILE => self
                .owner_profile
                .as_ref()
                .map(|owner| (owner.worker_socket.as_path(), owner.worker_uid)),
            _ => None,
        }
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_secs() as i64
}

pub fn secret() -> Result<String> {
    let mut data = [0u8; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut data)?;
    Ok(hex::encode(data))
}

pub fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
pub struct Principal {
    pub id: String,
    pub name: String,
    pub role: String,
    pub revoked: bool,
}

impl Principal {
    pub fn owner(&self) -> bool {
        self.role == "owner"
    }
}

#[derive(Clone)]
pub struct Auth {
    pub principal: Principal,
    pub digest: String,
    pub csrf: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub id: String,
    pub owner_id: String,
    pub label: String,
    pub profile_id: String,
    pub state: String,
    pub created_at: i64,
    pub last_attached_at: Option<i64>,
    pub ended_at: Option<i64>,
}

impl Session {
    pub fn live(&self) -> bool {
        matches!(self.state.as_str(), "creating" | "running" | "detached")
    }
    pub fn visible(&self, actor: &Principal) -> bool {
        match self.profile_id.as_str() {
            DOT_PROFILE => actor.owner() || self.owner_id == actor.id,
            OWNER_PROFILE => actor.owner() && self.owner_id == actor.id,
            _ => false,
        }
    }
}

pub const IDLE_SECONDS: i64 = 30 * 60;
pub const ABSOLUTE_SECONDS: i64 = 8 * 3600;
const SESSION_COLUMNS: &str =
    "id,owner_id,label,profile_id,state,created_at,last_attached_at,ended_at";

pub struct Store(pub Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= 2, "database requires newer software");
        if version == 0 {
            db.execute_batch(concat!(
                "BEGIN IMMEDIATE;",
                include_str!("../../../migrations/001_initial.sql"),
                "COMMIT;"
            ))?;
        }
        if version < 2 {
            db.execute_batch(concat!(
                "BEGIN IMMEDIATE;",
                include_str!("../../../migrations/002_session_deletions.sql"),
                "COMMIT;"
            ))?;
        }
        Ok(Self(db))
    }

    pub fn enroll(
        &mut self,
        name: &str,
        role: &str,
        days: i64,
        single_dot: bool,
    ) -> Result<(String, String)> {
        ensure!(
            !name.trim().is_empty()
                && name.chars().count() <= 64
                && !name.chars().any(char::is_control),
            "invalid name"
        );
        ensure!(
            matches!(role, "owner" | "dot") && (1..=90).contains(&days),
            "invalid enrollment"
        );
        let id = Uuid::new_v4().to_string();
        let key = secret()?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if single_dot && role == "dot" {
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM principals WHERE role='dot' AND revoked_at IS NULL)",
                [],
                |r| r.get(0),
            )?;
            ensure!(!active, "only one active Dot principal is supported");
        }
        tx.execute(
            "INSERT INTO principals VALUES (?1,?2,?3,?4,?5,?6,NULL)",
            params![id, name, role, digest(&key), now() + days * 86400, now()],
        )?;
        Self::insert_audit(&tx, None, None, "enroll", "ok", Some(&id))?;
        tx.commit()?;
        Ok((id, key))
    }

    pub fn rotate(&mut self, id: &str, days: i64) -> Result<String> {
        ensure!((1..=90).contains(&days), "invalid credential lifetime");
        let key = secret()?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute("UPDATE principals SET credential_digest=?1,credential_expires=?2 WHERE id=?3 AND revoked_at IS NULL", params![digest(&key),now()+days*86400,id])?;
        ensure!(changed == 1, "principal unavailable");
        tx.execute("DELETE FROM web_sessions WHERE principal_id=?1", [id])?;
        Self::insert_audit(&tx, None, None, "rotate", "ok", Some(id))?;
        tx.commit()?;
        Ok(key)
    }

    pub fn login(&mut self, key: &str) -> Result<Option<String>> {
        if key.len() != 64 {
            return Ok(None);
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id: Option<String> = tx.query_row("SELECT id FROM principals WHERE credential_digest=?1 AND revoked_at IS NULL AND credential_expires>?2", params![digest(key),now()], |r| r.get(0)).optional()?;
        let Some(id) = id else { return Ok(None) };
        let token = secret()?;
        tx.execute("DELETE FROM web_sessions WHERE principal_id=?1 AND digest NOT IN (SELECT digest FROM web_sessions WHERE principal_id=?1 ORDER BY last_seen DESC LIMIT 9)", [&id])?;
        tx.execute(
            "INSERT INTO web_sessions VALUES(?1,?2,?3,?4,?5)",
            params![
                digest(&token),
                id,
                secret()?,
                now() + ABSOLUTE_SECONDS,
                now()
            ],
        )?;
        Self::insert_audit(&tx, Some(&id), None, "login", "ok", None)?;
        tx.commit()?;
        Ok(Some(token))
    }

    pub fn auth(&self, hash: &str, touch: bool) -> Result<Option<Auth>> {
        let record = self.0.query_row("SELECT p.id,p.name,p.role,w.csrf FROM web_sessions w JOIN principals p ON p.id=w.principal_id WHERE w.digest=?1 AND w.expires_at>?2 AND w.last_seen>?3 AND p.revoked_at IS NULL AND p.credential_expires>?2", params![hash,now(),now()-IDLE_SECONDS], |r| Ok(Auth { principal: Principal { id:r.get(0)?,name:r.get(1)?,role:r.get(2)?,revoked:false },digest:hash.to_owned(),csrf:r.get(3)? })).optional()?;
        if touch && record.is_some() {
            self.0.execute(
                "UPDATE web_sessions SET last_seen=?2 WHERE digest=?1 AND last_seen<?2-5",
                params![hash, now()],
            )?;
        }
        Ok(record)
    }

    pub fn principal_name(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row("SELECT name FROM principals WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn principals(&self) -> Result<Vec<Principal>> {
        let mut stmt = self.0.prepare(
            "SELECT id,name,role,revoked_at IS NOT NULL FROM principals ORDER BY created_at",
        )?;
        Ok(stmt
            .query_map([], |r| {
                Ok(Principal {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    revoked: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn revoke(&mut self, actor: Option<&str>, id: &str) -> Result<bool> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE principals SET revoked_at=?2 WHERE id=?1 AND revoked_at IS NULL",
            params![id, now()],
        )?;
        tx.execute("DELETE FROM web_sessions WHERE principal_id=?1", [id])?;
        tx.execute(
            "INSERT INTO audit_events VALUES(?1,?2,?3,NULL,'revoke',?4,?6,?5)",
            params![
                Uuid::new_v4().to_string(),
                now(),
                actor,
                if changed == 1 { "ok" } else { "unavailable" },
                Uuid::new_v4().to_string(),
                id
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn logout(&self, auth: &Auth) -> Result<()> {
        self.0
            .execute("DELETE FROM web_sessions WHERE digest=?1", [&auth.digest])?;
        self.audit(Some(&auth.principal.id), None, "logout", "ok", None)
    }

    fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
        Ok(Session {
            id: r.get(0)?,
            owner_id: r.get(1)?,
            label: r.get(2)?,
            profile_id: r.get(3)?,
            state: r.get(4)?,
            created_at: r.get(5)?,
            last_attached_at: r.get(6)?,
            ended_at: r.get(7)?,
        })
    }

    pub fn session(&self, id: &str) -> Result<Option<Session>> {
        Ok(self
            .0
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM terminal_sessions WHERE id=?1 AND NOT EXISTS (SELECT 1 FROM session_deletions WHERE session_id=terminal_sessions.id)"),
                [id],
                Self::row,
            )
            .optional()?)
    }

    pub fn list(&self, actor: &Principal) -> Result<Vec<Session>> {
        let mut stmt = self.0.prepare(&format!("SELECT {SESSION_COLUMNS} FROM terminal_sessions WHERE ((profile_id='dot-default' AND (?1='owner' OR owner_id=?2)) OR (profile_id='owner-default' AND ?1='owner' AND owner_id=?2)) AND NOT EXISTS (SELECT 1 FROM session_deletions WHERE session_id=terminal_sessions.id) ORDER BY created_at DESC"))?;
        Ok(stmt
            .query_map(params![actor.role, actor.id], Self::row)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn reserve(
        &mut self,
        actor: &Principal,
        key: &str,
        label: &str,
        profile: &str,
        boot: &str,
        quota: usize,
    ) -> Result<Reservation> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let old: Option<(String,String,String)> = tx.query_row("SELECT label,profile_id,session_id FROM request_dedup WHERE principal_id=?1 AND key=?2", params![actor.id,key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((old_label, old_profile, id)) = old {
            return Ok(if old_label == label && old_profile == profile {
                Reservation::Existing(id)
            } else {
                Reservation::Conflict
            });
        }
        let count: i64 = tx.query_row("SELECT count(*) FROM terminal_sessions WHERE state IN ('creating','running','detached')", [], |r| r.get(0))?;
        if count >= quota as i64 {
            return Ok(Reservation::Quota);
        }
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO terminal_sessions VALUES(?1,?2,?3,?4,?5,'creating',?6,NULL,NULL)",
            params![id, actor.id, label, profile, boot, now()],
        )?;
        tx.execute(
            "INSERT INTO request_dedup VALUES(?1,?2,?3,?4,?5)",
            params![actor.id, key, label, profile, id],
        )?;
        Self::insert_audit(&tx, Some(&actor.id), Some(&id), "create", "reserved", None)?;
        tx.commit()?;
        Ok(Reservation::New(id))
    }

    pub fn state(&self, id: &str, state: &str) -> Result<()> {
        self.0.execute("UPDATE terminal_sessions SET state=?2,last_attached_at=CASE WHEN ?2='running' THEN ?3 ELSE last_attached_at END,ended_at=CASE WHEN ?2 IN ('ended','failed','interrupted') THEN ?3 ELSE ended_at END WHERE id=?1 AND state IN ('creating','running','detached')", params![id,state,now()])?;
        Ok(())
    }

    pub fn delete_finished(&mut self, id: &str, actor: &Principal) -> Result<bool> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted = tx.execute(
            "INSERT INTO session_deletions(session_id,actor_id,deleted_at) SELECT id,?2,?3 FROM terminal_sessions WHERE id=?1 AND state IN ('ended','failed','interrupted') AND ((profile_id='dot-default' AND (?4='owner' OR owner_id=?2)) OR (profile_id='owner-default' AND ?4='owner' AND owner_id=?2)) AND NOT EXISTS (SELECT 1 FROM session_deletions WHERE session_id=terminal_sessions.id)",
            params![id, actor.id, now(), actor.role],
        )?;
        if deleted == 1 {
            Self::insert_audit(&tx, Some(&actor.id), Some(id), "delete", "ok", None)?;
        }
        tx.commit()?;
        Ok(deleted == 1)
    }

    pub fn interrupt_previous_boot(&self, boot: &str) -> Result<()> {
        self.0.execute("UPDATE terminal_sessions SET state='interrupted',ended_at=?2 WHERE boot_id<>?1 AND state IN ('creating','running','detached')",params![boot,now()])?;
        Ok(())
    }

    pub fn reconcile(
        &self,
        profile: &str,
        boot: &str,
        live: &HashSet<String>,
        attached: &HashSet<String>,
    ) -> Result<()> {
        let mut stmt = self.0.prepare("SELECT id,state,boot_id FROM terminal_sessions WHERE profile_id=?1 AND state IN ('creating','running','detached')")?;
        let rows = stmt
            .query_map([profile], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, state, old_boot) in rows {
            let next = if old_boot != boot {
                "interrupted"
            } else if !live.contains(&id) {
                if state == "creating" {
                    "failed"
                } else {
                    "interrupted"
                }
            } else if attached.contains(&id) {
                "running"
            } else {
                "detached"
            };
            if next != state {
                self.state(&id, next)?;
            }
        }
        Ok(())
    }

    pub fn audit(
        &self,
        actor: Option<&str>,
        session: Option<&str>,
        action: &str,
        outcome: &str,
        reason: Option<&str>,
    ) -> Result<()> {
        Self::insert_audit(&self.0, actor, session, action, outcome, reason)
    }

    fn insert_audit(
        db: &Connection,
        actor: Option<&str>,
        session: Option<&str>,
        action: &str,
        outcome: &str,
        reason: Option<&str>,
    ) -> Result<()> {
        db.execute(
            "INSERT INTO audit_events VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                Uuid::new_v4().to_string(),
                now(),
                actor,
                session,
                action,
                outcome,
                reason,
                Uuid::new_v4().to_string()
            ],
        )?;
        Ok(())
    }

    pub fn prune(&self, days: i64) -> Result<()> {
        if days < 1 {
            bail!("invalid retention");
        }
        self.0.execute(
            "DELETE FROM audit_events WHERE timestamp<?1",
            [now() - days * 86400],
        )?;
        self.0.execute(
            "DELETE FROM web_sessions WHERE expires_at<=?1 OR last_seen<=?2",
            params![now(), now() - IDLE_SECONDS],
        )?;
        Ok(())
    }
}

pub enum Reservation {
    New(String),
    Existing(String),
    Conflict,
    Quota,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_independent_and_revocable() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let (dot, dot_key) = store.enroll("Dot", "dot", 1, true)?;
        let (_, owner_key) = store.enroll("Owner", "owner", 1, true)?;
        assert!(store.enroll("Other", "dot", 1, true).is_err());
        let dot_token = store.login(&dot_key)?.unwrap();
        let owner_token = store.login(&owner_key)?.unwrap();
        assert!(
            !store
                .auth(&digest(&dot_token), false)?
                .unwrap()
                .principal
                .owner()
        );
        let owner = store.auth(&digest(&owner_token), false)?.unwrap().principal;
        assert!(owner.owner());
        assert!(store.revoke(Some(&owner.id), &dot)?);
        assert!(store.login(&dot_key)?.is_none());
        assert!(store.auth(&digest(&dot_token), false)?.is_none());
        assert!(store.auth(&digest(&owner_token), false)?.is_some());
        Ok(())
    }

    #[test]
    fn reservation_is_idempotent_and_reboot_interrupts_sessions() -> Result<()> {
        let mut store = Store::open(Path::new(":memory:"))?;
        let (_, key) = store.enroll("Dot", "dot", 1, true)?;
        let token = store.login(&key)?.unwrap();
        let actor = store.auth(&digest(&token), false)?.unwrap().principal;
        let Reservation::New(id) =
            store.reserve(&actor, "key", "build", "dot-default", "boot-a", 1)?
        else {
            panic!("expected reservation")
        };
        assert!(
            matches!(store.reserve(&actor, "key", "build", "dot-default", "boot-a", 1)?, Reservation::Existing(old) if old == id)
        );
        assert!(matches!(
            store.reserve(&actor, "key", "changed", "dot-default", "boot-a", 1)?,
            Reservation::Conflict
        ));
        assert!(matches!(
            store.reserve(&actor, "new", "build", "dot-default", "boot-a", 1)?,
            Reservation::Quota
        ));
        store.reconcile(
            DOT_PROFILE,
            "boot-a",
            &HashSet::from([id.clone()]),
            &HashSet::new(),
        )?;
        assert_eq!(store.session(&id)?.unwrap().state, "detached");
        store.reconcile(DOT_PROFILE, "boot-b", &HashSet::new(), &HashSet::new())?;
        assert_eq!(store.session(&id)?.unwrap().state, "interrupted");
        assert!(matches!(
            store.reserve(&actor, "new", "build", "dot-default", "boot-b", 1)?,
            Reservation::New(_)
        ));
        Ok(())
    }
}
