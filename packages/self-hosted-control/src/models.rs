use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::ScmProviderKind;

pub type JsonMap = serde_json::Map<String, Value>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Created,
    Active,
    Completed,
    Failed,
    Archived,
    Cancelled,
}

impl Default for SessionStatus {
    fn default() -> Self {
        Self::Created
    }
}

impl std::fmt::Display for SessionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = match self {
            Self::Created => "created",
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Archived => "archived",
            Self::Cancelled => "cancelled",
        };
        f.write_str(value)
    }
}

impl TryFrom<&str> for SessionStatus {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "created" => Ok(Self::Created),
            "active" => Ok(Self::Active),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "archived" => Ok(Self::Archived),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("invalid session status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SandboxStatus {
    Pending,
    Spawning,
    Connecting,
    Warming,
    Syncing,
    Ready,
    Running,
    Stale,
    Snapshotting,
    Stopped,
    Failed,
}

impl Default for SandboxStatus {
    fn default() -> Self {
        Self::Pending
    }
}

impl std::fmt::Display for SandboxStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = match self {
            Self::Pending => "pending",
            Self::Spawning => "spawning",
            Self::Connecting => "connecting",
            Self::Warming => "warming",
            Self::Syncing => "syncing",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Stale => "stale",
            Self::Snapshotting => "snapshotting",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        };
        f.write_str(value)
    }
}

impl TryFrom<&str> for SandboxStatus {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "pending" => Ok(Self::Pending),
            "spawning" => Ok(Self::Spawning),
            "connecting" => Ok(Self::Connecting),
            "warming" => Ok(Self::Warming),
            "syncing" => Ok(Self::Syncing),
            "ready" => Ok(Self::Ready),
            "running" => Ok(Self::Running),
            "stale" => Ok(Self::Stale),
            "snapshotting" => Ok(Self::Snapshotting),
            "stopped" => Ok(Self::Stopped),
            "failed" => Ok(Self::Failed),
            other => Err(format!("invalid sandbox status: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParticipantRole {
    Owner,
    Member,
    Viewer,
}

impl Default for ParticipantRole {
    fn default() -> Self {
        Self::Member
    }
}

impl std::fmt::Display for ParticipantRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = match self {
            Self::Owner => "owner",
            Self::Member => "member",
            Self::Viewer => "viewer",
        };
        f.write_str(value)
    }
}

impl TryFrom<&str> for ParticipantRole {
    type Error = String;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "owner" => Ok(Self::Owner),
            "member" => Ok(Self::Member),
            "viewer" => Ok(Self::Viewer),
            other => Err(format!("invalid participant role: {other}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    pub repo_provider: ScmProviderKind,
    pub repo_owner: String,
    pub repo_name: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub branch: Option<String>,
    pub spawn_source: Option<String>,
    pub user_id: Option<String>,
    pub scm_user_id: Option<String>,
    pub scm_login: Option<String>,
    pub scm_name: Option<String>,
    pub scm_email: Option<String>,
    pub scm_avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionResponse {
    pub session_id: String,
    pub status: SessionStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub title: Option<String>,
    pub repo_provider: ScmProviderKind,
    pub repo_owner: String,
    pub repo_name: String,
    pub base_branch: String,
    pub branch_name: Option<String>,
    pub base_sha: Option<String>,
    pub current_sha: Option<String>,
    pub opencode_session_id: Option<String>,
    pub status: SessionStatus,
    pub parent_session_id: Option<String>,
    pub spawn_source: String,
    pub spawn_depth: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub id: String,
    pub title: Option<String>,
    pub repo_provider: ScmProviderKind,
    pub repo_owner: String,
    pub repo_name: String,
    pub base_branch: String,
    pub branch_name: Option<String>,
    pub status: SessionStatus,
    pub sandbox_status: SandboxStatus,
    pub message_count: i64,
    pub created_at: i64,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub is_processing: bool,
    pub parent_session_id: Option<String>,
    pub total_cost: f64,
    pub code_server_url: Option<String>,
    pub code_server_password: Option<String>,
    pub tunnel_urls: Option<Value>,
    pub ttyd_url: Option<String>,
    pub ttyd_token: Option<String>,
    pub sandbox_dashboard_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessage {
    pub id: String,
    pub author_id: String,
    pub content: String,
    pub source: String,
    pub status: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SandboxEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(flatten)]
    pub data: JsonMap,
}

impl SandboxEvent {
    pub fn new(event_type: impl Into<String>, data: JsonMap) -> Self {
        Self {
            event_type: event_type.into(),
            data,
        }
    }

    pub fn message_id(&self) -> Option<String> {
        self.data
            .get("messageId")
            .or_else(|| self.data.get("message_id"))
            .and_then(|value| value.as_str())
            .map(ToOwned::to_owned)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventLogItem {
    pub id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub data: Value,
    pub message_id: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: String,
    #[serde(rename = "type")]
    pub artifact_type: String,
    pub url: Option<String>,
    pub metadata: Option<Value>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ParticipantPresence {
    pub participant_id: String,
    pub user_id: String,
    pub name: String,
    pub avatar: Option<String>,
    pub status: String,
    pub last_seen: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ParticipantRecord {
    pub id: String,
    pub user_id: String,
    pub scm_user_id: Option<String>,
    pub scm_login: Option<String>,
    pub scm_name: Option<String>,
    pub scm_email: Option<String>,
    pub avatar_url: Option<String>,
    pub role: ParticipantRole,
    pub joined_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    Ping,
    Subscribe {
        token: String,
        client_id: String,
    },
    Prompt {
        content: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
        attachments: Option<Value>,
    },
    Stop,
    Typing,
    FetchHistory {
        cursor: HistoryCursor,
        limit: Option<usize>,
    },
    Presence {
        status: String,
        cursor: Option<Value>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryCursor {
    pub timestamp: i64,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    Pong {
        timestamp: i64,
    },
    Subscribed {
        session_id: String,
        state: SessionState,
        artifacts: Vec<Artifact>,
        participant_id: String,
        participant: ParticipantPresence,
        replay: EventReplay,
        spawn_error: Option<String>,
    },
    PromptQueued {
        message_id: String,
        position: i64,
    },
    SandboxEvent {
        event: Value,
    },
    PresenceSync {
        participants: Vec<ParticipantPresence>,
    },
    PresenceUpdate {
        participants: Vec<ParticipantPresence>,
    },
    PresenceLeave {
        user_id: String,
    },
    SandboxWarming,
    SandboxStatus {
        status: SandboxStatus,
    },
    SandboxReady,
    SandboxError {
        error: String,
    },
    ProcessingStatus {
        is_processing: bool,
    },
    HistoryPage {
        items: Vec<Value>,
        has_more: bool,
        cursor: Option<HistoryCursor>,
    },
    SessionStatus {
        status: SessionStatus,
    },
    SessionTitle {
        title: String,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EventReplay {
    pub events: Vec<Value>,
    pub has_more: bool,
    pub cursor: Option<HistoryCursor>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    pub content: String,
    pub author_id: Option<String>,
    pub source: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WsTokenRequest {
    pub user_id: String,
    pub scm_user_id: Option<String>,
    pub scm_login: Option<String>,
    pub scm_name: Option<String>,
    pub scm_email: Option<String>,
    pub scm_token: Option<String>,
    pub scm_token_expires_at: Option<i64>,
    pub scm_refresh_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WsTokenResponse {
    pub token: String,
    pub participant_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ListSessionsResponse {
    pub sessions: Vec<Session>,
    pub total: usize,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
}
