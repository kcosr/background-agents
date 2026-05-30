use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::config::ScmProviderKind;
use crate::models::{
    Artifact, EventLogItem, HistoryCursor, ParticipantPresence, ParticipantRecord, ParticipantRole,
    SandboxStatus, Session, SessionMessage, SessionState, SessionStatus,
};
use crate::secrets::{EncryptedSecret, SecretCipher, SecretWriteResult};

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = r#"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS schema_migrations (
  version INTEGER PRIMARY KEY,
  applied_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY,
  title TEXT,
  repo_provider TEXT NOT NULL,
  repo_owner TEXT NOT NULL,
  repo_name TEXT NOT NULL,
  base_branch TEXT NOT NULL,
  branch_name TEXT,
  base_sha TEXT,
  current_sha TEXT,
  opencode_session_id TEXT,
  model TEXT,
  reasoning_effort TEXT,
  status TEXT NOT NULL,
  parent_session_id TEXT,
  spawn_source TEXT NOT NULL,
  spawn_depth INTEGER NOT NULL DEFAULT 0,
  message_count INTEGER NOT NULL DEFAULT 0,
  is_processing INTEGER NOT NULL DEFAULT 0,
  total_cost REAL NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS participants (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL,
  scm_user_id TEXT,
  scm_login TEXT,
  scm_name TEXT,
  scm_email TEXT,
  avatar_url TEXT,
  role TEXT NOT NULL,
  joined_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ws_tokens (
  token_hash TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  participant_id TEXT NOT NULL REFERENCES participants(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  author_id TEXT NOT NULL,
  content TEXT NOT NULL,
  source TEXT NOT NULL,
  model TEXT,
  reasoning_effort TEXT,
  attachments_json TEXT,
  status TEXT NOT NULL,
  error_message TEXT,
  created_at INTEGER NOT NULL,
  started_at INTEGER,
  completed_at INTEGER
);

CREATE TABLE IF NOT EXISTS events (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  type TEXT NOT NULL,
  data_json TEXT NOT NULL,
  message_id TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS artifacts (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  type TEXT NOT NULL,
  url TEXT,
  metadata_json TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sandboxes (
  session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  sandbox_id TEXT NOT NULL,
  provider_object_id TEXT,
  auth_token_hash TEXT NOT NULL,
  status TEXT NOT NULL,
  code_server_url TEXT,
  code_server_password TEXT,
  tunnel_urls_json TEXT,
  ttyd_url TEXT,
  ttyd_token TEXT,
  last_spawn_error TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS provider_operations (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  operation TEXT NOT NULL,
  request_json TEXT NOT NULL,
  response_json TEXT,
  status TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  completed_at INTEGER
);

CREATE TABLE IF NOT EXISTS integration_events (
  id TEXT PRIMARY KEY,
  source TEXT NOT NULL,
  external_id TEXT,
  repo_provider TEXT NOT NULL,
  repo_owner TEXT NOT NULL,
  repo_name TEXT NOT NULL,
  session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
  payload_json TEXT NOT NULL,
  status TEXT NOT NULL,
  error_message TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS global_secrets (
  key TEXT PRIMARY KEY,
  nonce TEXT NOT NULL,
  ciphertext TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS repo_secrets (
  repo_provider TEXT NOT NULL,
  repo_owner TEXT NOT NULL,
  repo_name TEXT NOT NULL,
  key TEXT NOT NULL,
  nonce TEXT NOT NULL,
  ciphertext TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (repo_provider, repo_owner, repo_name, key)
);

CREATE TABLE IF NOT EXISTS model_preferences (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  enabled_models_json TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_updated_at ON sessions(updated_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_messages_session_created ON messages(session_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_events_session_created ON events(session_id, created_at, id);
CREATE INDEX IF NOT EXISTS idx_events_session_message ON events(session_id, message_id);
CREATE INDEX IF NOT EXISTS idx_integration_events_source_external
  ON integration_events(source, external_id);
"#;

#[derive(Clone)]
pub struct Database {
    connection: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "failed to create SQLite parent directory {}",
                    parent.display()
                )
            })?;
        }

        let conn = Connection::open(path)
            .with_context(|| format!("failed to open SQLite database {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION, now_ms()],
        )?;
        let database = Self {
            connection: Arc::new(Mutex::new(conn)),
        };
        database.recover_interrupted_runtime_state()?;

        Ok(database)
    }

    pub fn in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION, now_ms()],
        )?;
        let database = Self {
            connection: Arc::new(Mutex::new(conn)),
        };
        database.recover_interrupted_runtime_state()?;
        Ok(database)
    }

    pub fn recover_interrupted_runtime_state(&self) -> anyhow::Result<()> {
        let mut conn = self.connection.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction()?;
        let now = now_ms();
        tx.execute(
            "UPDATE messages
             SET status = 'pending', started_at = NULL
             WHERE status = 'processing'",
            [],
        )?;
        tx.execute(
            "UPDATE sessions
             SET is_processing = 0, updated_at = ?1
             WHERE is_processing != 0",
            params![now],
        )?;
        tx.execute(
            "UPDATE sandboxes
             SET status = 'stale', updated_at = ?1
             WHERE status IN ('spawning', 'connecting', 'warming', 'syncing', 'ready', 'running', 'snapshotting')",
            params![now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn create_session(&self, input: NewSession) -> anyhow::Result<Session> {
        let mut conn = self.connection.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction()?;
        let now = now_ms();
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO sessions(
                id, title, repo_provider, repo_owner, repo_name, base_branch, branch_name, model,
                reasoning_effort, status, spawn_source, spawn_depth, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'created', ?10, 0, ?11, ?11)",
            params![
                id,
                input.title,
                input.repo_provider.to_string(),
                input.repo_owner,
                input.repo_name,
                input.base_branch,
                input.branch,
                input.model,
                input.reasoning_effort,
                input.spawn_source,
                now,
            ],
        )?;
        tx.execute(
            "INSERT INTO participants(
                id, session_id, user_id, scm_user_id, scm_login, scm_name, scm_email,
                avatar_url, role, joined_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'owner', ?9)",
            params![
                input.owner_participant_id,
                id,
                input.user_id,
                input.scm_user_id,
                input.scm_login,
                input.scm_name,
                input.scm_email,
                input.avatar_url,
                now,
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.session(&id)?
            .with_context(|| format!("created session {id} disappeared"))
    }

    pub fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
        status: Option<&str>,
        exclude_status: Option<&str>,
    ) -> anyhow::Result<Vec<Session>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let base = "SELECT id, title, repo_provider, repo_owner, repo_name, base_branch, branch_name, base_sha,
                          current_sha, opencode_session_id, status, parent_session_id, spawn_source,
                          spawn_depth, created_at, updated_at
                   FROM sessions";
        let order = " ORDER BY updated_at DESC, id DESC LIMIT ? OFFSET ?";
        let limit = limit as i64;
        let offset = offset as i64;

        let mut stmt;
        let rows = match (status, exclude_status) {
            (Some(status), Some(exclude_status)) => {
                stmt = conn.prepare(&format!("{base} WHERE status = ? AND status != ?{order}"))?;
                stmt.query_map(params![status, exclude_status, limit, offset], map_session)?
            }
            (Some(status), None) => {
                stmt = conn.prepare(&format!("{base} WHERE status = ?{order}"))?;
                stmt.query_map(params![status, limit, offset], map_session)?
            }
            (None, Some(exclude_status)) => {
                stmt = conn.prepare(&format!("{base} WHERE status != ?{order}"))?;
                stmt.query_map(params![exclude_status, limit, offset], map_session)?
            }
            (None, None) => {
                stmt = conn.prepare(&format!("{base}{order}"))?;
                stmt.query_map(params![limit, offset], map_session)?
            }
        };
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn session(&self, session_id: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, title, repo_provider, repo_owner, repo_name, base_branch, branch_name, base_sha,
                    current_sha, opencode_session_id, status, parent_session_id, spawn_source,
                    spawn_depth, created_at, updated_at
             FROM sessions WHERE id = ?1",
            params![session_id],
            map_session,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn update_session_title(&self, session_id: &str, title: &str) -> anyhow::Result<bool> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let rows = conn.execute(
            "UPDATE sessions SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![session_id, title, now_ms()],
        )?;
        Ok(rows == 1)
    }

    pub fn update_session_status(
        &self,
        session_id: &str,
        status: SessionStatus,
    ) -> anyhow::Result<bool> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let rows = conn.execute(
            "UPDATE sessions SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![session_id, status.to_string(), now_ms()],
        )?;
        Ok(rows == 1)
    }

    pub fn child_sessions(&self, parent_session_id: &str) -> anyhow::Result<Vec<Session>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, title, repo_provider, repo_owner, repo_name, base_branch, branch_name, base_sha,
                    current_sha, opencode_session_id, status, parent_session_id, spawn_source,
                    spawn_depth, created_at, updated_at
             FROM sessions WHERE parent_session_id = ?1 ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![parent_session_id], map_session)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn session_state(&self, session_id: &str) -> anyhow::Result<Option<SessionState>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT s.id, s.title, s.repo_provider, s.repo_owner, s.repo_name, s.base_branch, s.branch_name,
                    s.status, COALESCE(sb.status, 'pending') AS sandbox_status,
                    s.message_count, s.created_at, s.model, s.reasoning_effort,
                    s.is_processing, s.parent_session_id, s.total_cost,
                    sb.code_server_url, sb.code_server_password, sb.tunnel_urls_json,
                    sb.ttyd_url, sb.ttyd_token
             FROM sessions s
             LEFT JOIN sandboxes sb ON sb.session_id = s.id
             WHERE s.id = ?1",
            params![session_id],
            |row| {
                let repo_provider: String = row.get(2)?;
                let status: String = row.get(7)?;
                let sandbox_status: String = row.get(8)?;
                let tunnel_urls_json: Option<String> = row.get(18)?;
                Ok(SessionState {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    repo_provider: repo_provider
                        .parse::<ScmProviderKind>()
                        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                    repo_owner: row.get(3)?,
                    repo_name: row.get(4)?,
                    base_branch: row.get(5)?,
                    branch_name: row.get(6)?,
                    status: SessionStatus::try_from(status.as_str())
                        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                    sandbox_status: SandboxStatus::try_from(sandbox_status.as_str())
                        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                    message_count: row.get(9)?,
                    created_at: row.get(10)?,
                    model: row.get(11)?,
                    reasoning_effort: row.get(12)?,
                    is_processing: row.get::<_, i64>(13)? != 0,
                    parent_session_id: row.get(14)?,
                    total_cost: row.get(15)?,
                    code_server_url: row.get(16)?,
                    code_server_password: row.get(17)?,
                    tunnel_urls: tunnel_urls_json
                        .as_deref()
                        .map(serde_json::from_str)
                        .transpose()
                        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                    ttyd_url: row.get(19)?,
                    ttyd_token: row.get(20)?,
                    sandbox_dashboard_url: None,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn upsert_participant(
        &self,
        session_id: &str,
        input: ParticipantInput,
    ) -> anyhow::Result<String> {
        self.upsert_participant_inner(session_id, input, None)
    }

    pub fn upsert_participant_with_role(
        &self,
        session_id: &str,
        input: ParticipantInput,
        role: ParticipantRole,
    ) -> anyhow::Result<String> {
        self.upsert_participant_inner(session_id, input, Some(role))
    }

    fn upsert_participant_inner(
        &self,
        session_id: &str,
        input: ParticipantInput,
        role: Option<ParticipantRole>,
    ) -> anyhow::Result<String> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let existing = conn
            .query_row(
                "SELECT id FROM participants WHERE session_id = ?1 AND user_id = ?2",
                params![session_id, input.user_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(id) = existing {
            conn.execute(
                "UPDATE participants
                 SET
                   scm_user_id = COALESCE(?2, scm_user_id),
                   scm_login = COALESCE(?3, scm_login),
                   scm_name = COALESCE(?4, scm_name),
                   scm_email = COALESCE(?5, scm_email),
                   avatar_url = COALESCE(?6, avatar_url),
                   role = COALESCE(?7, role)
                 WHERE id = ?1",
                params![
                    id,
                    input.scm_user_id,
                    input.scm_login,
                    input.scm_name,
                    input.scm_email,
                    input.avatar_url,
                    role.as_ref().map(ToString::to_string),
                ],
            )?;
            return Ok(id);
        }

        let id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO participants(
                id, session_id, user_id, scm_user_id, scm_login, scm_name, scm_email,
                avatar_url, role, joined_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                session_id,
                input.user_id,
                input.scm_user_id,
                input.scm_login,
                input.scm_name,
                input.scm_email,
                input.avatar_url,
                role.unwrap_or_default().to_string(),
                now_ms(),
            ],
        )?;
        Ok(id)
    }

    pub fn participant_by_user_id(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> anyhow::Result<Option<ParticipantRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, user_id, scm_user_id, scm_login, scm_name, scm_email, avatar_url, role, joined_at
             FROM participants WHERE session_id = ?1 AND user_id = ?2",
            params![session_id, user_id],
            map_participant_record,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn participant_by_id(
        &self,
        session_id: &str,
        participant_id: &str,
    ) -> anyhow::Result<Option<ParticipantRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, user_id, scm_user_id, scm_login, scm_name, scm_email, avatar_url, role, joined_at
             FROM participants WHERE session_id = ?1 AND id = ?2",
            params![session_id, participant_id],
            map_participant_record,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn participant_records(&self, session_id: &str) -> anyhow::Result<Vec<ParticipantRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, user_id, scm_user_id, scm_login, scm_name, scm_email, avatar_url, role, joined_at
             FROM participants WHERE session_id = ?1 ORDER BY joined_at ASC",
        )?;
        let rows = stmt.query_map(params![session_id], map_participant_record)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn participant_presence(
        &self,
        participant_id: &str,
    ) -> anyhow::Result<Option<ParticipantPresence>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, user_id, scm_name, scm_login, avatar_url, joined_at
             FROM participants WHERE id = ?1",
            params![participant_id],
            |row| {
                let scm_name: Option<String> = row.get(2)?;
                let scm_login: Option<String> = row.get(3)?;
                Ok(ParticipantPresence {
                    participant_id: row.get(0)?,
                    user_id: row.get(1)?,
                    name: scm_name
                        .or(scm_login)
                        .unwrap_or_else(|| "Local user".to_string()),
                    avatar: row.get(4)?,
                    status: "active".to_string(),
                    last_seen: now_ms(),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn participants(&self, session_id: &str) -> anyhow::Result<Vec<ParticipantPresence>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, user_id, scm_name, scm_login, avatar_url, joined_at
             FROM participants WHERE session_id = ?1 ORDER BY joined_at ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            let scm_name: Option<String> = row.get(2)?;
            let scm_login: Option<String> = row.get(3)?;
            Ok(ParticipantPresence {
                participant_id: row.get(0)?,
                user_id: row.get(1)?,
                name: scm_name
                    .or(scm_login)
                    .unwrap_or_else(|| "Local user".to_string()),
                avatar: row.get(4)?,
                status: "active".to_string(),
                last_seen: now_ms(),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn create_ws_token(
        &self,
        session_id: &str,
        participant_id: &str,
    ) -> anyhow::Result<String> {
        let token = Uuid::new_v4().to_string();
        let token_hash = hash_token(&token);
        let now = now_ms();
        let expires_at = now + 24 * 60 * 60 * 1000;
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO ws_tokens(token_hash, session_id, participant_id, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![token_hash, session_id, participant_id, now, expires_at],
        )?;
        Ok(token)
    }

    pub fn validate_ws_token(
        &self,
        session_id: &str,
        token: &str,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT participant_id FROM ws_tokens
             WHERE token_hash = ?1 AND session_id = ?2 AND expires_at > ?3",
            params![hash_token(token), session_id, now_ms()],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn create_message(&self, input: NewMessage) -> anyhow::Result<SessionMessage> {
        let mut conn = self.connection.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction()?;
        let now = now_ms();
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO messages(
                id, session_id, author_id, content, source, model, reasoning_effort,
                attachments_json, status, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9)",
            params![
                id,
                input.session_id,
                input.author_id,
                input.content,
                input.source,
                input.model,
                input.reasoning_effort,
                input.attachments.map(|value| value.to_string()),
                now,
            ],
        )?;
        tx.execute(
            "UPDATE sessions SET message_count = message_count + 1, updated_at = ?2 WHERE id = ?1",
            params![input.session_id, now],
        )?;
        tx.commit()?;
        Ok(SessionMessage {
            id,
            author_id: input.author_id,
            content: input.content,
            source: input.source,
            status: "pending".to_string(),
            created_at: now,
            started_at: None,
            completed_at: None,
        })
    }

    pub fn mark_message_processing(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        conn.execute(
            "UPDATE messages SET status = 'processing', started_at = ?3
             WHERE session_id = ?1 AND id = ?2",
            params![session_id, message_id, now],
        )?;
        conn.execute(
            "UPDATE sessions SET is_processing = 1, status = 'active', updated_at = ?2
             WHERE id = ?1",
            params![session_id, now],
        )?;
        Ok(())
    }

    pub fn complete_message(
        &self,
        session_id: &str,
        message_id: &str,
        success: bool,
        error_message: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        let status = if success { "completed" } else { "failed" };
        conn.execute(
            "UPDATE messages SET status = ?3, completed_at = ?4, error_message = ?5
             WHERE session_id = ?1 AND id = ?2",
            params![session_id, message_id, status, now, error_message],
        )?;
        conn.execute(
            "UPDATE sessions SET is_processing = 0, updated_at = ?2 WHERE id = ?1",
            params![session_id, now],
        )?;
        Ok(())
    }

    pub fn list_messages(&self, session_id: &str) -> anyhow::Result<Vec<SessionMessage>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, author_id, content, source, status, created_at, started_at, completed_at
             FROM messages WHERE session_id = ?1 ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            Ok(SessionMessage {
                id: row.get(0)?,
                author_id: row.get(1)?,
                content: row.get(2)?,
                source: row.get(3)?,
                status: row.get(4)?,
                created_at: row.get(5)?,
                started_at: row.get(6)?,
                completed_at: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn pending_messages(&self, session_id: &str) -> anyhow::Result<Vec<PendingMessage>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT m.id, m.author_id, m.content, m.model, m.reasoning_effort,
                    p.user_id, p.scm_name, p.scm_email
             FROM messages m
             LEFT JOIN participants p ON p.id = m.author_id
             WHERE m.session_id = ?1 AND m.status IN ('pending', 'processing')
             ORDER BY m.created_at ASC, m.id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            Ok(PendingMessage {
                id: row.get(0)?,
                author_id: row.get(1)?,
                content: row.get(2)?,
                model: row.get(3)?,
                reasoning_effort: row.get(4)?,
                user_id: row.get(5)?,
                scm_name: row.get(6)?,
                scm_email: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn append_event(
        &self,
        session_id: &str,
        event_type: &str,
        mut data: Value,
        message_id: Option<String>,
    ) -> anyhow::Result<Value> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        let id = Uuid::new_v4().to_string();
        if let Value::Object(ref mut map) = data {
            map.entry("sandboxId")
                .or_insert_with(|| Value::String("self-hosted".to_string()));
            map.entry("timestamp")
                .or_insert_with(|| Value::from(now as f64 / 1000.0));
        }
        conn.execute(
            "INSERT INTO events(id, session_id, type, data_json, message_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                session_id,
                event_type,
                data.to_string(),
                message_id,
                now
            ],
        )?;
        conn.execute(
            "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
            params![session_id, now],
        )?;
        Ok(data)
    }

    pub fn list_event_values(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<(Vec<Value>, bool, Option<HistoryCursor>)> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, data_json, created_at FROM events
             WHERE session_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![session_id, limit + 1], |row| {
            let id: String = row.get(0)?;
            let data_json: String = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            let data: Value = serde_json::from_str(&data_json)
                .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?;
            Ok((id, data, created_at))
        })?;
        let mut items = rows.collect::<Result<Vec<_>, _>>()?;
        let has_more = items.len() > limit;
        if has_more {
            items.pop();
        }
        items.reverse();
        let cursor = items.first().map(|(id, _, created_at)| HistoryCursor {
            timestamp: *created_at,
            id: id.clone(),
        });
        Ok((
            items.into_iter().map(|(_, data, _)| data).collect(),
            has_more,
            cursor,
        ))
    }

    pub fn list_event_rows(
        &self,
        session_id: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<EventLogItem>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, type, data_json, message_id, created_at FROM events
             WHERE session_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![session_id, limit], |row| {
            let data_json: String = row.get(2)?;
            Ok(EventLogItem {
                id: row.get(0)?,
                event_type: row.get(1)?,
                data: serde_json::from_str(&data_json)
                    .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                message_id: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn events_before(
        &self,
        session_id: &str,
        cursor: &HistoryCursor,
        limit: usize,
    ) -> anyhow::Result<(Vec<Value>, bool, Option<HistoryCursor>)> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, data_json, created_at FROM events
             WHERE session_id = ?1 AND (created_at < ?2 OR (created_at = ?2 AND id < ?3))
             ORDER BY created_at DESC, id DESC LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![session_id, cursor.timestamp, cursor.id, limit + 1],
            |row| {
                let id: String = row.get(0)?;
                let data_json: String = row.get(1)?;
                let created_at: i64 = row.get(2)?;
                let data: Value = serde_json::from_str(&data_json)
                    .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?;
                Ok((id, data, created_at))
            },
        )?;
        let mut items = rows.collect::<Result<Vec<_>, _>>()?;
        let has_more = items.len() > limit;
        if has_more {
            items.pop();
        }
        items.reverse();
        let next_cursor = items.first().map(|(id, _, created_at)| HistoryCursor {
            timestamp: *created_at,
            id: id.clone(),
        });
        Ok((
            items.into_iter().map(|(_, data, _)| data).collect(),
            has_more,
            next_cursor,
        ))
    }

    pub fn artifacts(&self, session_id: &str) -> anyhow::Result<Vec<Artifact>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, type, url, metadata_json, created_at
             FROM artifacts WHERE session_id = ?1 ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            let metadata_json: Option<String> = row.get(3)?;
            Ok(Artifact {
                id: row.get(0)?,
                artifact_type: row.get(1)?,
                url: row.get(2)?,
                metadata: metadata_json
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                created_at: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn create_artifact(
        &self,
        session_id: &str,
        artifact_id: &str,
        artifact_type: &str,
        url: &str,
        metadata: Value,
    ) -> anyhow::Result<Artifact> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        conn.execute(
            "INSERT INTO artifacts(id, session_id, type, url, metadata_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                artifact_id,
                session_id,
                artifact_type,
                url,
                metadata.to_string(),
                now
            ],
        )?;
        Ok(Artifact {
            id: artifact_id.to_string(),
            artifact_type: artifact_type.to_string(),
            url: Some(url.to_string()),
            metadata: Some(metadata),
            created_at: now,
        })
    }

    pub fn artifact(
        &self,
        session_id: &str,
        artifact_id: &str,
    ) -> anyhow::Result<Option<Artifact>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, type, url, metadata_json, created_at
             FROM artifacts WHERE session_id = ?1 AND id = ?2",
            params![session_id, artifact_id],
            |row| {
                let metadata_json: Option<String> = row.get(3)?;
                Ok(Artifact {
                    id: row.get(0)?,
                    artifact_type: row.get(1)?,
                    url: row.get(2)?,
                    metadata: metadata_json
                        .as_deref()
                        .map(serde_json::from_str)
                        .transpose()
                        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                    created_at: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn ensure_sandbox(
        &self,
        session_id: &str,
        sandbox_id: &str,
        auth_token: &str,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        conn.execute(
            "INSERT INTO sandboxes(
                session_id, sandbox_id, auth_token_hash, status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, 'spawning', ?4, ?4)
             ON CONFLICT(session_id) DO UPDATE SET
               sandbox_id = excluded.sandbox_id,
               auth_token_hash = excluded.auth_token_hash,
               status = 'spawning',
               updated_at = excluded.updated_at",
            params![session_id, sandbox_id, hash_token(auth_token), now],
        )?;
        Ok(())
    }

    pub fn validate_sandbox_token(
        &self,
        session_id: &str,
        sandbox_id: &str,
        token: &str,
    ) -> anyhow::Result<bool> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sandboxes
             WHERE session_id = ?1 AND sandbox_id = ?2 AND auth_token_hash = ?3",
            params![session_id, sandbox_id, hash_token(token)],
            |row| row.get(0),
        )?;
        Ok(count == 1)
    }

    pub fn validate_sandbox_bearer_token(
        &self,
        session_id: &str,
        token: &str,
    ) -> anyhow::Result<bool> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sandboxes
             WHERE session_id = ?1 AND auth_token_hash = ?2",
            params![session_id, hash_token(token)],
            |row| row.get(0),
        )?;
        Ok(count == 1)
    }

    pub fn sandbox(&self, session_id: &str) -> anyhow::Result<Option<SandboxRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT session_id, sandbox_id, provider_object_id, status, last_spawn_error
             FROM sandboxes WHERE session_id = ?1",
            params![session_id],
            |row| {
                let status: String = row.get(3)?;
                Ok(SandboxRecord {
                    session_id: row.get(0)?,
                    sandbox_id: row.get(1)?,
                    provider_object_id: row.get(2)?,
                    status: SandboxStatus::try_from(status.as_str())
                        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
                    last_spawn_error: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_sandbox_status(
        &self,
        session_id: &str,
        status: SandboxStatus,
        provider_object_id: Option<&str>,
        last_spawn_error: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "UPDATE sandboxes
             SET status = ?2,
                 provider_object_id = COALESCE(?3, provider_object_id),
                 last_spawn_error = ?4,
                 updated_at = ?5
             WHERE session_id = ?1",
            params![
                session_id,
                status.to_string(),
                provider_object_id,
                last_spawn_error,
                now_ms(),
            ],
        )?;
        Ok(())
    }

    pub fn sandbox_id(&self, session_id: &str) -> anyhow::Result<Option<String>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT sandbox_id FROM sandboxes WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn record_provider_operation(
        &self,
        session_id: &str,
        provider: &str,
        operation: &str,
        request: Value,
        response: Option<Value>,
        status: &str,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        conn.execute(
            "INSERT INTO provider_operations(
                id, session_id, provider, operation, request_json, response_json,
                status, created_at, completed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                Uuid::new_v4().to_string(),
                session_id,
                provider,
                operation,
                request.to_string(),
                response.map(|value| value.to_string()),
                status,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn create_integration_event(
        &self,
        input: NewIntegrationEvent,
    ) -> anyhow::Result<IntegrationEventRecord> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        let id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO integration_events(
                id, source, external_id, repo_provider, repo_owner, repo_name,
                payload_json, status, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'received', ?8, ?8)",
            params![
                id,
                input.source,
                input.external_id,
                input.repo_provider.to_string(),
                input.repo_owner,
                input.repo_name,
                input.payload.to_string(),
                now,
            ],
        )?;
        drop(conn);
        self.integration_event(&id)?
            .with_context(|| format!("created integration event {id} disappeared"))
    }

    pub fn mark_integration_event_session(
        &self,
        integration_event_id: &str,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "UPDATE integration_events
             SET session_id = ?2, status = 'session_created', error_message = NULL, updated_at = ?3
             WHERE id = ?1",
            params![integration_event_id, session_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn mark_integration_event_failed(
        &self,
        integration_event_id: &str,
        error_message: &str,
    ) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.execute(
            "UPDATE integration_events
             SET status = 'failed', error_message = ?2, updated_at = ?3
             WHERE id = ?1",
            params![integration_event_id, error_message, now_ms()],
        )?;
        Ok(())
    }

    pub fn integration_event(
        &self,
        integration_event_id: &str,
    ) -> anyhow::Result<Option<IntegrationEventRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, source, external_id, repo_provider, repo_owner, repo_name,
                    session_id, payload_json, status, error_message, created_at, updated_at
             FROM integration_events WHERE id = ?1",
            params![integration_event_id],
            map_integration_event,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn integration_event_by_external_id(
        &self,
        source: &str,
        external_id: &str,
    ) -> anyhow::Result<Option<IntegrationEventRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, source, external_id, repo_provider, repo_owner, repo_name,
                    session_id, payload_json, status, error_message, created_at, updated_at
             FROM integration_events
             WHERE source = ?1 AND external_id = ?2
             ORDER BY created_at ASC, id ASC
             LIMIT 1",
            params![source, external_id],
            map_integration_event,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_integration_events(
        &self,
        source: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<IntegrationEventRecord>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let limit = limit as i64;
        let mut stmt;
        let rows = if let Some(source) = source {
            stmt = conn.prepare(
                "SELECT id, source, external_id, repo_provider, repo_owner, repo_name,
                        session_id, payload_json, status, error_message, created_at, updated_at
                 FROM integration_events
                 WHERE source = ?1
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?2",
            )?;
            stmt.query_map(params![source, limit], map_integration_event)?
        } else {
            stmt = conn.prepare(
                "SELECT id, source, external_id, repo_provider, repo_owner, repo_name,
                        session_id, payload_json, status, error_message, created_at, updated_at
                 FROM integration_events
                 ORDER BY created_at DESC, id DESC
                 LIMIT ?1",
            )?;
            stmt.query_map(params![limit], map_integration_event)?
        };
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn list_global_secret_keys(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare("SELECT key FROM global_secrets ORDER BY key ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_global_secrets(
        &self,
        cipher: &SecretCipher,
        secrets: BTreeMap<String, String>,
    ) -> anyhow::Result<SecretWriteResult> {
        let mut conn = self.connection.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction()?;
        let mut keys = Vec::new();
        let mut created = 0;
        let mut updated = 0;
        let now = now_ms();

        for (key, value) in secrets {
            let existed: i64 = tx.query_row(
                "SELECT COUNT(*) FROM global_secrets WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )?;
            let encrypted = cipher.encrypt(&value)?;
            tx.execute(
                "INSERT INTO global_secrets(key, nonce, ciphertext, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(key) DO UPDATE SET
                   nonce = excluded.nonce,
                   ciphertext = excluded.ciphertext,
                   updated_at = excluded.updated_at",
                params![key, encrypted.nonce, encrypted.ciphertext, now],
            )?;
            keys.push(key);
            if existed == 0 {
                created += 1;
            } else {
                updated += 1;
            }
        }

        tx.commit()?;
        Ok(SecretWriteResult {
            keys,
            created,
            updated,
        })
    }

    pub fn delete_global_secret(&self, key: &str) -> anyhow::Result<bool> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        Ok(conn.execute("DELETE FROM global_secrets WHERE key = ?1", params![key])? > 0)
    }

    pub fn list_repo_secret_keys(
        &self,
        repo_provider: &ScmProviderKind,
        repo_owner: &str,
        repo_name: &str,
    ) -> anyhow::Result<Vec<String>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT key FROM repo_secrets
             WHERE repo_provider = ?1 AND repo_owner = ?2 AND repo_name = ?3
             ORDER BY key ASC",
        )?;
        let rows = stmt.query_map(
            params![repo_provider.to_string(), repo_owner, repo_name],
            |row| row.get::<_, String>(0),
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_repo_secrets(
        &self,
        cipher: &SecretCipher,
        repo_provider: &ScmProviderKind,
        repo_owner: &str,
        repo_name: &str,
        secrets: BTreeMap<String, String>,
    ) -> anyhow::Result<SecretWriteResult> {
        let mut conn = self.connection.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction()?;
        let mut keys = Vec::new();
        let mut created = 0;
        let mut updated = 0;
        let now = now_ms();

        for (key, value) in secrets {
            let existed: i64 = tx.query_row(
                "SELECT COUNT(*) FROM repo_secrets
                 WHERE repo_provider = ?1 AND repo_owner = ?2 AND repo_name = ?3 AND key = ?4",
                params![repo_provider.to_string(), repo_owner, repo_name, key],
                |row| row.get(0),
            )?;
            let encrypted = cipher.encrypt(&value)?;
            tx.execute(
                "INSERT INTO repo_secrets(
                    repo_provider, repo_owner, repo_name, key, nonce, ciphertext, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                 ON CONFLICT(repo_provider, repo_owner, repo_name, key) DO UPDATE SET
                   nonce = excluded.nonce,
                   ciphertext = excluded.ciphertext,
                   updated_at = excluded.updated_at",
                params![
                    repo_provider.to_string(),
                    repo_owner,
                    repo_name,
                    key,
                    encrypted.nonce,
                    encrypted.ciphertext,
                    now
                ],
            )?;
            keys.push(key);
            if existed == 0 {
                created += 1;
            } else {
                updated += 1;
            }
        }

        tx.commit()?;
        Ok(SecretWriteResult {
            keys,
            created,
            updated,
        })
    }

    pub fn delete_repo_secret(
        &self,
        repo_provider: &ScmProviderKind,
        repo_owner: &str,
        repo_name: &str,
        key: &str,
    ) -> anyhow::Result<bool> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        Ok(conn.execute(
            "DELETE FROM repo_secrets
             WHERE repo_provider = ?1 AND repo_owner = ?2 AND repo_name = ?3 AND key = ?4",
            params![repo_provider.to_string(), repo_owner, repo_name, key],
        )? > 0)
    }

    pub fn get_enabled_models(&self) -> anyhow::Result<Option<Vec<String>>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let value = conn
            .query_row(
                "SELECT enabled_models_json FROM model_preferences WHERE id = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;

        value
            .map(|json| serde_json::from_str(&json).context("model preferences JSON is invalid"))
            .transpose()
    }

    pub fn set_enabled_models(&self, enabled_models: &[String]) -> anyhow::Result<()> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let now = now_ms();
        let json = serde_json::to_string(enabled_models)?;
        conn.execute(
            "INSERT INTO model_preferences(id, enabled_models_json, updated_at)
             VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET
               enabled_models_json = excluded.enabled_models_json,
               updated_at = excluded.updated_at",
            params![json, now],
        )?;
        Ok(())
    }

    pub fn resolve_secrets_for_repo(
        &self,
        cipher: &SecretCipher,
        repo_provider: &ScmProviderKind,
        repo_owner: &str,
        repo_name: &str,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let conn = self.connection.lock().expect("sqlite mutex poisoned");
        let mut resolved = BTreeMap::new();

        {
            let mut stmt =
                conn.prepare("SELECT key, nonce, ciphertext FROM global_secrets ORDER BY key ASC")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    EncryptedSecret {
                        nonce: row.get(1)?,
                        ciphertext: row.get(2)?,
                    },
                ))
            })?;
            for row in rows {
                let (key, encrypted) = row?;
                resolved.insert(key, cipher.decrypt(&encrypted)?);
            }
        }

        {
            let mut stmt = conn.prepare(
                "SELECT key, nonce, ciphertext FROM repo_secrets
                 WHERE repo_provider = ?1 AND repo_owner = ?2 AND repo_name = ?3
                 ORDER BY key ASC",
            )?;
            let rows = stmt.query_map(
                params![repo_provider.to_string(), repo_owner, repo_name],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        EncryptedSecret {
                            nonce: row.get(1)?,
                            ciphertext: row.get(2)?,
                        },
                    ))
                },
            )?;
            for row in rows {
                let (key, encrypted) = row?;
                resolved.insert(key, cipher.decrypt(&encrypted)?);
            }
        }

        Ok(resolved)
    }

    pub fn transaction<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut conn = self.connection.lock().expect("sqlite mutex poisoned");
        let tx = conn.transaction()?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

#[derive(Debug, Clone)]
pub struct NewSession {
    pub repo_provider: ScmProviderKind,
    pub repo_owner: String,
    pub repo_name: String,
    pub base_branch: String,
    pub branch: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub spawn_source: String,
    pub owner_participant_id: String,
    pub user_id: String,
    pub scm_user_id: Option<String>,
    pub scm_login: Option<String>,
    pub scm_name: Option<String>,
    pub scm_email: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParticipantInput {
    pub user_id: String,
    pub scm_user_id: Option<String>,
    pub scm_login: Option<String>,
    pub scm_name: Option<String>,
    pub scm_email: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewMessage {
    pub session_id: String,
    pub author_id: String,
    pub content: String,
    pub source: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub attachments: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct PendingMessage {
    pub id: String,
    pub author_id: String,
    pub content: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub user_id: Option<String>,
    pub scm_name: Option<String>,
    pub scm_email: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SandboxRecord {
    pub session_id: String,
    pub sandbox_id: String,
    pub provider_object_id: Option<String>,
    pub status: SandboxStatus,
    pub last_spawn_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewIntegrationEvent {
    pub source: String,
    pub external_id: Option<String>,
    pub repo_provider: ScmProviderKind,
    pub repo_owner: String,
    pub repo_name: String,
    pub payload: Value,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrationEventRecord {
    pub id: String,
    pub source: String,
    pub external_id: Option<String>,
    pub repo_provider: ScmProviderKind,
    pub repo_owner: String,
    pub repo_name: String,
    pub session_id: Option<String>,
    pub payload: Value,
    pub status: String,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before Unix epoch")
        .as_millis() as i64
}

pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

fn map_integration_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<IntegrationEventRecord> {
    let repo_provider: String = row.get(3)?;
    let payload_json: String = row.get(7)?;
    Ok(IntegrationEventRecord {
        id: row.get(0)?,
        source: row.get(1)?,
        external_id: row.get(2)?,
        repo_provider: repo_provider
            .parse::<ScmProviderKind>()
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
        repo_owner: row.get(4)?,
        repo_name: row.get(5)?,
        session_id: row.get(6)?,
        payload: serde_json::from_str(&payload_json)
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
        status: row.get(8)?,
        error_message: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn map_participant_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ParticipantRecord> {
    let role: String = row.get(7)?;
    Ok(ParticipantRecord {
        id: row.get(0)?,
        user_id: row.get(1)?,
        scm_user_id: row.get(2)?,
        scm_login: row.get(3)?,
        scm_name: row.get(4)?,
        scm_email: row.get(5)?,
        avatar_url: row.get(6)?,
        role: ParticipantRole::try_from(role.as_str())
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
        joined_at: row.get(8)?,
    })
}

fn map_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let repo_provider: String = row.get(2)?;
    let status: String = row.get(10)?;
    Ok(Session {
        id: row.get(0)?,
        title: row.get(1)?,
        repo_provider: repo_provider
            .parse::<ScmProviderKind>()
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
        repo_owner: row.get(3)?,
        repo_name: row.get(4)?,
        base_branch: row.get(5)?,
        branch_name: row.get(6)?,
        base_sha: row.get(7)?,
        current_sha: row.get(8)?,
        opencode_session_id: row.get(9)?,
        status: SessionStatus::try_from(status.as_str())
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?,
        parent_session_id: row.get(11)?,
        spawn_source: row.get(12)?,
        spawn_depth: row.get(13)?,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

pub fn event_data(
    event_type: &str,
    fields: impl IntoIterator<Item = (&'static str, Value)>,
) -> Value {
    let mut data = serde_json::Map::new();
    data.insert("type".to_string(), Value::String(event_type.to_string()));
    for (key, value) in fields {
        data.insert(key.to_string(), value);
    }
    Value::Object(data)
}

pub fn user_message_event(
    message_id: &str,
    content: &str,
    participant: &ParticipantPresence,
) -> Value {
    event_data(
        "user_message",
        [
            ("messageId", json!(message_id)),
            ("content", json!(content)),
            (
                "author",
                json!({
                    "participantId": participant.participant_id,
                    "name": participant.name,
                    "avatar": participant.avatar,
                }),
            ),
        ],
    )
}

pub fn extract_event_type(value: &Value) -> anyhow::Result<String> {
    value
        .get("type")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .with_context(|| format!("sandbox event lacks string type: {value}"))
}

pub fn extract_message_id(value: &Value) -> Option<String> {
    value
        .get("messageId")
        .or_else(|| value.get("message_id"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

pub fn extract_execution_complete(value: &Value) -> Option<(String, bool, Option<String>)> {
    if value.get("type").and_then(Value::as_str) != Some("execution_complete") {
        return None;
    }
    let message_id = extract_message_id(value)?;
    let success = value
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let error = value
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some((message_id, success, error))
}

pub fn require_session_exists(database: &Database, session_id: &str) -> anyhow::Result<()> {
    if database.session(session_id)?.is_none() {
        bail!("session not found: {session_id}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_session_messages_and_events() {
        let db = Database::in_memory().unwrap();
        let participant_id = Uuid::new_v4().to_string();
        let session = db
            .create_session(NewSession {
                repo_provider: crate::config::ScmProviderKind::GitHub,
                repo_owner: "acme".into(),
                repo_name: "api".into(),
                base_branch: "main".into(),
                branch: None,
                title: None,
                model: Some("anthropic/claude-haiku-4-5".into()),
                reasoning_effort: None,
                spawn_source: "user".into(),
                owner_participant_id: participant_id.clone(),
                user_id: "user-1".into(),
                scm_user_id: None,
                scm_login: Some("kevin".into()),
                scm_name: Some("Kevin".into()),
                scm_email: None,
                avatar_url: None,
            })
            .unwrap();

        let message = db
            .create_message(NewMessage {
                session_id: session.id.clone(),
                author_id: participant_id,
                content: "fix it".into(),
                source: "web".into(),
                model: None,
                reasoning_effort: None,
                attachments: None,
            })
            .unwrap();
        db.append_event(
            &session.id,
            "token",
            json!({"type": "token", "messageId": message.id, "content": "done"}),
            Some(message.id.clone()),
        )
        .unwrap();

        assert_eq!(db.list_messages(&session.id).unwrap().len(), 1);
        assert_eq!(db.list_event_rows(&session.id, 10).unwrap().len(), 1);
    }

    #[test]
    fn ws_tokens_are_hashed_and_validated() {
        let db = Database::in_memory().unwrap();
        let participant_id = Uuid::new_v4().to_string();
        let session = db
            .create_session(NewSession {
                repo_provider: crate::config::ScmProviderKind::GitHub,
                repo_owner: "acme".into(),
                repo_name: "api".into(),
                base_branch: "main".into(),
                branch: None,
                title: None,
                model: None,
                reasoning_effort: None,
                spawn_source: "user".into(),
                owner_participant_id: participant_id.clone(),
                user_id: "user-1".into(),
                scm_user_id: None,
                scm_login: None,
                scm_name: None,
                scm_email: None,
                avatar_url: None,
            })
            .unwrap();
        let token = db.create_ws_token(&session.id, &participant_id).unwrap();
        assert_eq!(
            db.validate_ws_token(&session.id, &token).unwrap(),
            Some(participant_id)
        );
        assert!(
            db.validate_ws_token(&session.id, "wrong")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn upsert_participant_coalesces_new_identity_fields() {
        let db = Database::in_memory().unwrap();
        let owner_participant_id = Uuid::new_v4().to_string();
        let session = db
            .create_session(NewSession {
                repo_provider: crate::config::ScmProviderKind::GitHub,
                repo_owner: "acme".into(),
                repo_name: "api".into(),
                base_branch: "main".into(),
                branch: None,
                title: None,
                model: None,
                reasoning_effort: None,
                spawn_source: "user".into(),
                owner_participant_id,
                user_id: "user-1".into(),
                scm_user_id: None,
                scm_login: None,
                scm_name: None,
                scm_email: None,
                avatar_url: None,
            })
            .unwrap();

        let first_id = db
            .upsert_participant(
                &session.id,
                ParticipantInput {
                    user_id: "user-2".into(),
                    scm_user_id: None,
                    scm_login: None,
                    scm_name: None,
                    scm_email: None,
                    avatar_url: None,
                },
            )
            .unwrap();
        let second_id = db
            .upsert_participant(
                &session.id,
                ParticipantInput {
                    user_id: "user-2".into(),
                    scm_user_id: Some("scm-2".into()),
                    scm_login: Some("user-two".into()),
                    scm_name: Some("User Two".into()),
                    scm_email: Some("two@example.test".into()),
                    avatar_url: Some("https://avatar.test/two.png".into()),
                },
            )
            .unwrap();

        assert_eq!(first_id, second_id);
        let participant = db.participant_presence(&first_id).unwrap().unwrap();
        assert_eq!(participant.name, "User Two");
        assert_eq!(
            participant.avatar,
            Some("https://avatar.test/two.png".into())
        );
    }

    #[test]
    fn open_recovers_interrupted_runtime_state() {
        let tempdir = tempfile::tempdir().unwrap();
        let db_path = tempdir.path().join("self-hosted.sqlite3");
        let participant_id = Uuid::new_v4().to_string();
        let message_id;
        let session_id;

        {
            let db = Database::open(&db_path).unwrap();
            let session = db
                .create_session(NewSession {
                    repo_provider: crate::config::ScmProviderKind::GitHub,
                    repo_owner: "acme".into(),
                    repo_name: "api".into(),
                    base_branch: "main".into(),
                    branch: None,
                    title: None,
                    model: None,
                    reasoning_effort: None,
                    spawn_source: "user".into(),
                    owner_participant_id: participant_id.clone(),
                    user_id: "user-1".into(),
                    scm_user_id: None,
                    scm_login: None,
                    scm_name: None,
                    scm_email: None,
                    avatar_url: None,
                })
                .unwrap();
            session_id = session.id;
            let message = db
                .create_message(NewMessage {
                    session_id: session_id.clone(),
                    author_id: participant_id,
                    content: "keep going".into(),
                    source: "web".into(),
                    model: None,
                    reasoning_effort: None,
                    attachments: None,
                })
                .unwrap();
            message_id = message.id;
            db.mark_message_processing(&session_id, &message_id)
                .unwrap();
            db.ensure_sandbox(&session_id, "sb1", "token").unwrap();
            db.set_sandbox_status(&session_id, SandboxStatus::Ready, None, None)
                .unwrap();
        }

        let reopened = Database::open(&db_path).unwrap();
        let messages = reopened.pending_messages(&session_id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, message_id);
        assert!(
            !reopened
                .session_state(&session_id)
                .unwrap()
                .unwrap()
                .is_processing
        );
        assert_eq!(
            reopened.sandbox(&session_id).unwrap().unwrap().status,
            SandboxStatus::Stale
        );
    }

    #[test]
    fn stores_and_resolves_encrypted_global_and_repo_secrets() {
        let db = Database::in_memory().unwrap();
        let cipher = SecretCipher::new([4; 32]);
        let mut global = BTreeMap::new();
        global.insert("ANTHROPIC_API_KEY".to_string(), "global-key".to_string());
        global.insert("SHARED_TOKEN".to_string(), "global-token".to_string());
        let result = db.set_global_secrets(&cipher, global).unwrap();
        assert_eq!(result.created, 2);
        assert_eq!(
            db.list_global_secret_keys().unwrap(),
            vec!["ANTHROPIC_API_KEY", "SHARED_TOKEN"]
        );

        let mut repo = BTreeMap::new();
        repo.insert("SHARED_TOKEN".to_string(), "repo-token".to_string());
        db.set_repo_secrets(
            &cipher,
            &crate::config::ScmProviderKind::GitHub,
            "acme",
            "api",
            repo,
        )
        .unwrap();

        let resolved = db
            .resolve_secrets_for_repo(
                &cipher,
                &crate::config::ScmProviderKind::GitHub,
                "acme",
                "api",
            )
            .unwrap();
        assert_eq!(
            resolved.get("ANTHROPIC_API_KEY"),
            Some(&"global-key".to_string())
        );
        assert_eq!(
            resolved.get("SHARED_TOKEN"),
            Some(&"repo-token".to_string())
        );
        assert!(
            db.delete_repo_secret(
                &crate::config::ScmProviderKind::GitHub,
                "acme",
                "api",
                "SHARED_TOKEN",
            )
            .unwrap()
        );
        assert!(db.delete_global_secret("ANTHROPIC_API_KEY").unwrap());
    }

    #[test]
    fn persists_model_preferences() {
        let db = Database::in_memory().unwrap();
        assert_eq!(db.get_enabled_models().unwrap(), None);

        db.set_enabled_models(&[
            "anthropic/claude-sonnet-4-6".to_string(),
            "openai/gpt-5.4".to_string(),
        ])
        .unwrap();

        assert_eq!(
            db.get_enabled_models().unwrap(),
            Some(vec![
                "anthropic/claude-sonnet-4-6".to_string(),
                "openai/gpt-5.4".to_string(),
            ])
        );
    }
}
