use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        DefaultBodyLimit, Multipart, Path, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use tokio::fs;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    actor::SessionManager,
    config::{Config, LocalRepo, ScmProviderKind},
    db::{
        Database, IntegrationEventRecord, NewIntegrationEvent, NewSession, ParticipantInput,
        require_session_exists,
    },
    models::{
        ClientMessage, CreateSessionRequest, CreateSessionResponse, EventReplay,
        ListSessionsResponse, ParticipantRecord, ParticipantRole, PromptRequest, ServerMessage,
        SessionStatus, WsTokenRequest, WsTokenResponse,
    },
    scm::{
        CreateChangeRequest, ScmConfig, create_change_request_artifact,
        create_credential_helper_auth, credential_secret_key,
    },
    secrets::{
        DeleteSecretResponse, RepoSecretListResponse, SecretCipher, SecretListResponse,
        SetSecretsRequest, SetSecretsResponse, normalize_and_validate_secrets,
        normalize_secret_key, validate_secret_key,
    },
};

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub database: Database,
    pub sessions: SessionManager,
    pub secret_cipher: Option<SecretCipher>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/repos", get(list_repos))
        .route(
            "/model-preferences",
            get(get_model_preferences).put(set_model_preferences),
        )
        .route("/integrations/events", get(list_integration_events))
        .route(
            "/integrations/gitlab/events",
            post(gitlab_integration_event),
        )
        .route("/integrations/gitlab/webhook", post(gitlab_webhook))
        .route(
            "/integrations/teams/messages",
            post(teams_integration_message),
        )
        .route("/integrations/teams/activities", post(teams_activity))
        .route(
            "/repos/{provider}/{owner}/{name}/branches",
            get(list_branches),
        )
        .route(
            "/repos/{provider}/{owner}/{name}/secrets",
            get(list_repo_secrets).put(set_repo_secrets),
        )
        .route(
            "/repos/{provider}/{owner}/{name}/secrets/{key}",
            axum::routing::delete(delete_repo_secret),
        )
        .route("/secrets", get(list_global_secrets).put(set_global_secrets))
        .route(
            "/secrets/{key}",
            axum::routing::delete(delete_global_secret),
        )
        .route("/sessions", get(list_sessions).post(create_session))
        .route("/sessions/{id}", get(get_session))
        .route("/sessions/{id}/title", patch(update_session_title))
        .route("/sessions/{id}/archive", post(archive_session))
        .route("/sessions/{id}/unarchive", post(unarchive_session))
        .route("/sessions/{id}/children", get(list_children))
        .route(
            "/sessions/{id}/participants",
            get(list_participants).post(add_participant),
        )
        .route("/sessions/{id}/prompt", post(post_prompt))
        .route("/sessions/{id}/pr", post(create_change_request))
        .route("/sessions/{id}/ws-token", post(ws_token))
        .route("/sessions/{id}/events", get(list_events))
        .route("/sessions/{id}/messages", get(list_messages))
        .route("/sessions/{id}/scm-credentials", post(scm_credentials))
        .route(
            "/sessions/{id}/openai-token-refresh",
            post(openai_token_refresh),
        )
        .route("/sessions/{id}/media", post(upload_media))
        .route("/sessions/{id}/media/{artifact_id}", get(get_media))
        .route("/sessions/{id}/ws", get(session_ws))
        .layer(DefaultBodyLimit::max(100 * 1024 * 1024))
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "service": "self-hosted-control" }))
}

const VALID_MODELS: &[&str] = &[
    "anthropic/claude-haiku-4-5",
    "anthropic/claude-sonnet-4-5",
    "anthropic/claude-sonnet-4-6",
    "anthropic/claude-opus-4-5",
    "anthropic/claude-opus-4-6",
    "anthropic/claude-opus-4-7",
    "openai/gpt-5.2",
    "openai/gpt-5.4",
    "openai/gpt-5.5",
    "openai/gpt-5.2-codex",
    "openai/gpt-5.3-codex",
    "openai/gpt-5.3-codex-spark",
    "opencode/kimi-k2.5",
    "opencode/minimax-m2.5",
    "opencode/glm-5",
];

const DEFAULT_ENABLED_MODELS: &[&str] = &[
    "anthropic/claude-haiku-4-5",
    "anthropic/claude-sonnet-4-5",
    "anthropic/claude-sonnet-4-6",
    "anthropic/claude-opus-4-5",
    "anthropic/claude-opus-4-6",
    "anthropic/claude-opus-4-7",
    "openai/gpt-5.2",
    "openai/gpt-5.4",
    "openai/gpt-5.5",
    "openai/gpt-5.2-codex",
    "openai/gpt-5.3-codex",
    "openai/gpt-5.3-codex-spark",
];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelPreferencesResponse {
    enabled_models: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetModelPreferencesRequest {
    enabled_models: Vec<String>,
}

async fn get_model_preferences(
    State(state): State<AppState>,
) -> Result<Json<ModelPreferencesResponse>, ApiError> {
    let enabled_models = state
        .database
        .get_enabled_models()?
        .unwrap_or_else(default_enabled_models);
    Ok(Json(ModelPreferencesResponse { enabled_models }))
}

async fn set_model_preferences(
    State(state): State<AppState>,
    Json(request): Json<SetModelPreferencesRequest>,
) -> Result<Json<Value>, ApiError> {
    let enabled_models = validate_enabled_models(request.enabled_models)?;
    state.database.set_enabled_models(&enabled_models)?;
    Ok(Json(json!({
        "status": "updated",
        "enabledModels": enabled_models,
    })))
}

fn default_enabled_models() -> Vec<String> {
    DEFAULT_ENABLED_MODELS
        .iter()
        .map(|model| (*model).to_string())
        .collect()
}

fn validate_enabled_models(enabled_models: Vec<String>) -> Result<Vec<String>, ApiError> {
    if enabled_models.is_empty() {
        return Err(ApiError::bad_request_msg(
            "enabledModels must include at least one model",
        ));
    }

    let valid_models: BTreeSet<&str> = VALID_MODELS.iter().copied().collect();
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::new();

    for model in enabled_models {
        let model = model.trim();
        if !valid_models.contains(model) {
            return Err(ApiError::bad_request_msg(format!(
                "invalid model id: {model}"
            )));
        }

        if seen.insert(model.to_string()) {
            normalized.push(model.to_string());
        }
    }

    if normalized.is_empty() {
        return Err(ApiError::bad_request_msg(
            "enabledModels must include at least one model",
        ));
    }

    Ok(normalized)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoResponse {
    repos: Vec<RepoItem>,
    cached: bool,
    cached_at: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoItem {
    id: i64,
    provider: String,
    owner: String,
    name: String,
    full_name: String,
    description: Option<String>,
    private: bool,
    default_branch: String,
    language: Option<String>,
    topics: Vec<String>,
}

async fn list_repos(State(state): State<AppState>) -> Json<RepoResponse> {
    Json(RepoResponse {
        repos: state
            .config
            .local_repos
            .iter()
            .enumerate()
            .map(|(index, repo)| RepoItem {
                id: index as i64 + 1,
                provider: repo.provider.to_string(),
                owner: repo.owner.clone(),
                name: repo.name.clone(),
                full_name: format!("{}/{}", repo.owner, repo.name),
                description: Some("Self-hosted local repository".to_string()),
                private: true,
                default_branch: repo.default_branch.clone(),
                language: None,
                topics: Vec::new(),
            })
            .collect(),
        cached: false,
        cached_at: chrono_like_now(),
    })
}

#[derive(Debug, Serialize)]
struct BranchesResponse {
    branches: Vec<BranchItem>,
}

#[derive(Debug, Serialize)]
struct BranchItem {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListIntegrationEventsQuery {
    source: Option<String>,
    limit: Option<usize>,
}

async fn list_integration_events(
    State(state): State<AppState>,
    Query(query): Query<ListIntegrationEventsQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = query.limit.unwrap_or(50).min(200);
    Ok(Json(json!({
        "events": state.database.list_integration_events(query.source.as_deref(), limit)?,
    })))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct IntegrationUser {
    id: Option<String>,
    login: Option<String>,
    name: Option<String>,
    email: Option<String>,
    avatar_url: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct GitLabIntegrationEventRequest {
    event_id: Option<String>,
    project_path: String,
    prompt: String,
    title: Option<String>,
    branch: Option<String>,
    source_url: Option<String>,
    object_kind: Option<String>,
    user: Option<IntegrationUser>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct TeamsIntegrationMessageRequest {
    event_id: Option<String>,
    team_id: Option<String>,
    channel_id: Option<String>,
    conversation_id: Option<String>,
    message_id: Option<String>,
    repo_provider: ScmProviderKind,
    repo_owner: String,
    repo_name: String,
    prompt: String,
    title: Option<String>,
    user: Option<IntegrationUser>,
}

#[derive(Debug)]
struct GitLabWebhookNormalized {
    event_id: Option<String>,
    project_path: String,
    prompt: String,
    title: String,
    branch: Option<String>,
    source_url: Option<String>,
    object_kind: Option<String>,
    merge_request_iid: Option<i64>,
    last_commit_sha: Option<String>,
    user: Option<IntegrationUser>,
    payload: Value,
}

#[derive(Debug)]
struct TeamsActivityNormalized {
    event_id: Option<String>,
    team_id: Option<String>,
    channel_id: Option<String>,
    conversation_id: Option<String>,
    service_url: Option<String>,
    message_id: Option<String>,
    reply_to_id: Option<String>,
    repo_provider: ScmProviderKind,
    repo_owner: String,
    repo_name: String,
    prompt: String,
    title: String,
    user: Option<IntegrationUser>,
    payload: Value,
}

async fn gitlab_integration_event(
    State(state): State<AppState>,
    Json(request): Json<GitLabIntegrationEventRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if let Some(response) =
        integration_idempotency_response(&state, "gitlab", request.event_id.as_deref())?
    {
        return Ok(response);
    }
    let prompt = normalize_prompt(&request.prompt)?;
    let (repo_owner, repo_name) = split_repo_path(&request.project_path)?;
    let title = normalize_optional_title(request.title.as_deref())?
        .or_else(|| {
            request
                .object_kind
                .as_ref()
                .map(|kind| format!("GitLab {kind}"))
        })
        .unwrap_or_else(|| "GitLab request".to_string());
    let user = request.user.as_ref();
    let integration_event = state
        .database
        .create_integration_event(NewIntegrationEvent {
            source: "gitlab".to_string(),
            external_id: request.event_id.clone(),
            repo_provider: ScmProviderKind::GitLab,
            repo_owner: repo_owner.clone(),
            repo_name: repo_name.clone(),
            payload: serde_json::to_value(&request)?,
        })?;

    match create_integration_session(
        &state,
        IntegrationSessionInput {
            repo_provider: ScmProviderKind::GitLab,
            repo_owner,
            repo_name,
            prompt,
            title,
            branch: request.branch,
            spawn_source: "gitlab".to_string(),
            user_id: integration_user_id("gitlab", user),
            scm_user_id: user.and_then(|user| user.id.clone()),
            scm_login: user.and_then(|user| user.login.clone()),
            scm_name: user.and_then(|user| user.name.clone()),
            scm_email: user.and_then(|user| user.email.clone()),
            avatar_url: user.and_then(|user| user.avatar_url.clone()),
            metadata: json!({
                "source": "gitlab",
                "eventId": request.event_id,
                "sourceUrl": request.source_url,
                "objectKind": request.object_kind,
            }),
        },
    )
    .await
    {
        Ok(response) => {
            state
                .database
                .mark_integration_event_session(&integration_event.id, &response.session_id)?;
            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "integrationEventId": integration_event.id,
                    "sessionId": response.session_id,
                    "status": response.status,
                })),
            ))
        }
        Err(error) => {
            let _ = state
                .database
                .mark_integration_event_failed(&integration_event.id, &error.message);
            Err(error)
        }
    }
}

async fn gitlab_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    verify_gitlab_webhook_secret(&state, &headers)?;
    let payload: Value = serde_json::from_slice(&body).map_err(ApiError::bad_request)?;
    let normalized = normalize_gitlab_webhook(&headers, payload)?;
    handle_gitlab_normalized_event(state, normalized).await
}

async fn teams_integration_message(
    State(state): State<AppState>,
    Json(request): Json<TeamsIntegrationMessageRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if let Some(response) = integration_idempotency_response(
        &state,
        "teams",
        request
            .event_id
            .as_deref()
            .or(request.message_id.as_deref()),
    )? {
        return Ok(response);
    }
    let prompt = normalize_prompt(&request.prompt)?;
    let title = normalize_optional_title(request.title.as_deref())?
        .unwrap_or_else(|| "Teams request".to_string());
    let user = request.user.as_ref();
    let integration_event = state
        .database
        .create_integration_event(NewIntegrationEvent {
            source: "teams".to_string(),
            external_id: request
                .event_id
                .clone()
                .or_else(|| request.message_id.clone()),
            repo_provider: request.repo_provider.clone(),
            repo_owner: request.repo_owner.clone(),
            repo_name: request.repo_name.clone(),
            payload: serde_json::to_value(&request)?,
        })?;

    match create_integration_session(
        &state,
        IntegrationSessionInput {
            repo_provider: request.repo_provider,
            repo_owner: request.repo_owner,
            repo_name: request.repo_name,
            prompt,
            title,
            branch: None,
            spawn_source: "teams".to_string(),
            user_id: integration_user_id("teams", user),
            scm_user_id: user.and_then(|user| user.id.clone()),
            scm_login: user.and_then(|user| user.login.clone()),
            scm_name: user.and_then(|user| user.name.clone()),
            scm_email: user.and_then(|user| user.email.clone()),
            avatar_url: user.and_then(|user| user.avatar_url.clone()),
            metadata: json!({
                "source": "teams",
                "eventId": request.event_id,
                "teamId": request.team_id,
                "channelId": request.channel_id,
                "conversationId": request.conversation_id,
                "messageId": request.message_id,
            }),
        },
    )
    .await
    {
        Ok(response) => {
            state
                .database
                .mark_integration_event_session(&integration_event.id, &response.session_id)?;
            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "integrationEventId": integration_event.id,
                    "sessionId": response.session_id,
                    "status": response.status,
                })),
            ))
        }
        Err(error) => {
            let _ = state
                .database
                .mark_integration_event_failed(&integration_event.id, &error.message);
            Err(error)
        }
    }
}

async fn teams_activity(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    verify_teams_activity_secret(&state, &headers)?;
    let normalized = normalize_teams_activity(payload)?;
    handle_teams_normalized_activity(state, normalized).await
}

async fn handle_gitlab_normalized_event(
    state: AppState,
    event: GitLabWebhookNormalized,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if let Some(response) =
        integration_idempotency_response(&state, "gitlab", event.event_id.as_deref())?
    {
        return Ok(response);
    }
    let prompt = normalize_prompt(&event.prompt)?;
    let (repo_owner, repo_name) = split_repo_path(&event.project_path)?;
    let user = event.user.as_ref();
    let integration_event = state
        .database
        .create_integration_event(NewIntegrationEvent {
            source: "gitlab".to_string(),
            external_id: event.event_id.clone(),
            repo_provider: ScmProviderKind::GitLab,
            repo_owner: repo_owner.clone(),
            repo_name: repo_name.clone(),
            payload: event.payload.clone(),
        })?;

    match create_integration_session(
        &state,
        IntegrationSessionInput {
            repo_provider: ScmProviderKind::GitLab,
            repo_owner,
            repo_name,
            prompt,
            title: event.title,
            branch: event.branch,
            spawn_source: "gitlab".to_string(),
            user_id: integration_user_id("gitlab", user),
            scm_user_id: user.and_then(|user| user.id.clone()),
            scm_login: user.and_then(|user| user.login.clone()),
            scm_name: user.and_then(|user| user.name.clone()),
            scm_email: user.and_then(|user| user.email.clone()),
            avatar_url: user.and_then(|user| user.avatar_url.clone()),
            metadata: json!({
                "source": "gitlab",
                "eventId": event.event_id,
                "sourceUrl": event.source_url,
                "objectKind": event.object_kind,
                "mergeRequestIid": event.merge_request_iid,
                "lastCommitSha": event.last_commit_sha,
            }),
        },
    )
    .await
    {
        Ok(response) => {
            state
                .database
                .mark_integration_event_session(&integration_event.id, &response.session_id)?;
            let callback = maybe_send_gitlab_start_callbacks(
                &state,
                &integration_event.id,
                &response.session_id,
                event.merge_request_iid,
                event.last_commit_sha.as_deref(),
            )
            .await?;
            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "integrationEventId": integration_event.id,
                    "sessionId": response.session_id,
                    "status": response.status,
                    "callback": callback,
                })),
            ))
        }
        Err(error) => {
            let _ = state
                .database
                .mark_integration_event_failed(&integration_event.id, &error.message);
            Err(error)
        }
    }
}

async fn handle_teams_normalized_activity(
    state: AppState,
    activity: TeamsActivityNormalized,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if let Some(response) = integration_idempotency_response(
        &state,
        "teams",
        activity
            .event_id
            .as_deref()
            .or(activity.message_id.as_deref()),
    )? {
        return Ok(response);
    }
    let prompt = normalize_prompt(&activity.prompt)?;
    let user = activity.user.as_ref();
    let integration_event = state
        .database
        .create_integration_event(NewIntegrationEvent {
            source: "teams".to_string(),
            external_id: activity
                .event_id
                .clone()
                .or_else(|| activity.message_id.clone()),
            repo_provider: activity.repo_provider.clone(),
            repo_owner: activity.repo_owner.clone(),
            repo_name: activity.repo_name.clone(),
            payload: activity.payload.clone(),
        })?;

    match create_integration_session(
        &state,
        IntegrationSessionInput {
            repo_provider: activity.repo_provider,
            repo_owner: activity.repo_owner,
            repo_name: activity.repo_name,
            prompt,
            title: activity.title,
            branch: None,
            spawn_source: "teams".to_string(),
            user_id: integration_user_id("teams", user),
            scm_user_id: user.and_then(|user| user.id.clone()),
            scm_login: user.and_then(|user| user.login.clone()),
            scm_name: user.and_then(|user| user.name.clone()),
            scm_email: user.and_then(|user| user.email.clone()),
            avatar_url: user.and_then(|user| user.avatar_url.clone()),
            metadata: json!({
                "source": "teams",
                "eventId": activity.event_id,
                "teamId": activity.team_id,
                "channelId": activity.channel_id,
                "conversationId": activity.conversation_id,
                "serviceUrl": activity.service_url,
                "messageId": activity.message_id,
                "replyToId": activity.reply_to_id,
            }),
        },
    )
    .await
    {
        Ok(response) => {
            state
                .database
                .mark_integration_event_session(&integration_event.id, &response.session_id)?;
            let callback = maybe_send_teams_start_callback(
                &state,
                &integration_event.id,
                &response.session_id,
            )
            .await?;
            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "integrationEventId": integration_event.id,
                    "sessionId": response.session_id,
                    "status": response.status,
                    "callback": callback,
                })),
            ))
        }
        Err(error) => {
            let _ = state
                .database
                .mark_integration_event_failed(&integration_event.id, &error.message);
            Err(error)
        }
    }
}

async fn list_branches(
    State(state): State<AppState>,
    Path((provider, owner, name)): Path<(String, String, String)>,
) -> Result<Json<BranchesResponse>, ApiError> {
    let provider = parse_provider_path(&provider)?;
    let repo = find_repo(&state.config.local_repos, &provider, &owner, &name)
        .ok_or_else(|| ApiError::not_found("repository not found"))?;
    Ok(Json(BranchesResponse {
        branches: vec![BranchItem {
            name: repo.default_branch.clone(),
        }],
    }))
}

async fn list_global_secrets(
    State(state): State<AppState>,
) -> Result<Json<SecretListResponse>, ApiError> {
    require_secret_cipher(&state)?;
    Ok(Json(SecretListResponse {
        secrets: state.database.list_global_secret_keys()?,
    }))
}

async fn set_global_secrets(
    State(state): State<AppState>,
    Json(request): Json<SetSecretsRequest>,
) -> Result<Json<SetSecretsResponse>, ApiError> {
    let cipher = require_secret_cipher(&state)?;
    let secrets = normalize_and_validate_secrets(request.secrets).map_err(ApiError::bad_request)?;
    let result = state.database.set_global_secrets(cipher, secrets)?;
    Ok(Json(SetSecretsResponse {
        status: "updated".to_string(),
        keys: result.keys,
        created: result.created,
        updated: result.updated,
    }))
}

async fn delete_global_secret(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<DeleteSecretResponse>, ApiError> {
    require_secret_cipher(&state)?;
    let normalized_key = normalize_secret_key(&key);
    validate_secret_key(&normalized_key).map_err(ApiError::bad_request)?;
    if !state.database.delete_global_secret(&normalized_key)? {
        return Err(ApiError::not_found("Secret not found"));
    }
    Ok(Json(DeleteSecretResponse {
        status: "deleted".to_string(),
        key: normalized_key,
    }))
}

async fn list_repo_secrets(
    State(state): State<AppState>,
    Path((provider, owner, name)): Path<(String, String, String)>,
) -> Result<Json<RepoSecretListResponse>, ApiError> {
    require_secret_cipher(&state)?;
    let provider = parse_provider_path(&provider)?;
    require_configured_repo(&state.config.local_repos, &provider, &owner, &name)?;
    Ok(Json(RepoSecretListResponse {
        repo: format!("{provider}:{owner}/{name}"),
        secrets: state
            .database
            .list_repo_secret_keys(&provider, &owner, &name)?,
        global_secrets: state.database.list_global_secret_keys()?,
    }))
}

async fn set_repo_secrets(
    State(state): State<AppState>,
    Path((provider, owner, name)): Path<(String, String, String)>,
    Json(request): Json<SetSecretsRequest>,
) -> Result<Json<SetSecretsResponse>, ApiError> {
    let cipher = require_secret_cipher(&state)?;
    let provider = parse_provider_path(&provider)?;
    require_configured_repo(&state.config.local_repos, &provider, &owner, &name)?;
    let secrets = normalize_and_validate_secrets(request.secrets).map_err(ApiError::bad_request)?;
    let result = state
        .database
        .set_repo_secrets(cipher, &provider, &owner, &name, secrets)?;
    Ok(Json(SetSecretsResponse {
        status: "updated".to_string(),
        keys: result.keys,
        created: result.created,
        updated: result.updated,
    }))
}

async fn delete_repo_secret(
    State(state): State<AppState>,
    Path((provider, owner, name, key)): Path<(String, String, String, String)>,
) -> Result<Json<DeleteSecretResponse>, ApiError> {
    require_secret_cipher(&state)?;
    let provider = parse_provider_path(&provider)?;
    require_configured_repo(&state.config.local_repos, &provider, &owner, &name)?;
    let normalized_key = normalize_secret_key(&key);
    validate_secret_key(&normalized_key).map_err(ApiError::bad_request)?;
    if !state
        .database
        .delete_repo_secret(&provider, &owner, &name, &normalized_key)?
    {
        return Err(ApiError::not_found("Secret not found"));
    }
    Ok(Json(DeleteSecretResponse {
        status: "deleted".to_string(),
        key: normalized_key,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListSessionsQuery {
    limit: Option<usize>,
    offset: Option<usize>,
    status: Option<String>,
    exclude_status: Option<String>,
}

async fn list_sessions(
    State(state): State<AppState>,
    Query(query): Query<ListSessionsQuery>,
) -> Result<Json<ListSessionsResponse>, ApiError> {
    let limit = query.limit.unwrap_or(50).min(200);
    let offset = query.offset.unwrap_or(0);
    let sessions = state.database.list_sessions(
        limit,
        offset,
        query.status.as_deref(),
        query.exclude_status.as_deref(),
    )?;
    Ok(Json(ListSessionsResponse {
        total: sessions.len(),
        has_more: sessions.len() == limit,
        sessions,
    }))
}

async fn create_session(
    State(state): State<AppState>,
    Json(request): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, ApiError> {
    let participant_id = Uuid::new_v4().to_string();
    let repo = find_repo(
        &state.config.local_repos,
        &request.repo_provider,
        &request.repo_owner,
        &request.repo_name,
    )
    .ok_or_else(|| ApiError::not_found("repository not found"))?;
    let base_branch = repo.default_branch.clone();
    let session = state.database.create_session(NewSession {
        repo_provider: request.repo_provider,
        repo_owner: request.repo_owner,
        repo_name: request.repo_name,
        base_branch,
        branch: request.branch,
        title: request.title,
        model: request.model,
        reasoning_effort: request.reasoning_effort,
        spawn_source: request.spawn_source.unwrap_or_else(|| "user".to_string()),
        owner_participant_id: participant_id,
        user_id: request.user_id.unwrap_or_else(|| "local-user".to_string()),
        scm_user_id: request.scm_user_id,
        scm_login: request.scm_login,
        scm_name: request.scm_name,
        scm_email: request.scm_email,
        avatar_url: request.scm_avatar_url,
    })?;

    let _ = state
        .sessions
        .actor(&session.id, &state.config.control_plane_url)
        .await;

    Ok(Json(CreateSessionResponse {
        session_id: session.id,
        status: SessionStatus::Created,
    }))
}

async fn get_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let state_value = state
        .database
        .session_state(&session_id)?
        .ok_or(ApiError::not_found("session not found"))?;
    Ok(Json(serde_json::to_value(state_value)?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateTitleRequest {
    user_id: String,
    title: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserActionRequest {
    user_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddParticipantRequest {
    requester_user_id: String,
    user_id: String,
    role: Option<ParticipantRole>,
    scm_user_id: Option<String>,
    scm_login: Option<String>,
    scm_name: Option<String>,
    scm_email: Option<String>,
    avatar_url: Option<String>,
}

async fn update_session_title(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<UpdateTitleRequest>,
) -> Result<Json<Value>, ApiError> {
    require_owner(&state.database, &session_id, &request.user_id)?;
    let title = normalize_session_title(&request.title)?;
    if !state.database.update_session_title(&session_id, &title)? {
        return Err(ApiError::not_found("session not found"));
    }
    Ok(Json(json!({ "title": title })))
}

async fn archive_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<UserActionRequest>,
) -> Result<Json<Value>, ApiError> {
    require_owner(&state.database, &session_id, &request.user_id)?;
    if !state
        .database
        .update_session_status(&session_id, SessionStatus::Archived)?
    {
        return Err(ApiError::not_found("session not found"));
    }
    Ok(Json(json!({ "status": "archived" })))
}

async fn unarchive_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<UserActionRequest>,
) -> Result<Json<Value>, ApiError> {
    require_owner(&state.database, &session_id, &request.user_id)?;
    if !state
        .database
        .update_session_status(&session_id, SessionStatus::Active)?
    {
        return Err(ApiError::not_found("session not found"));
    }
    Ok(Json(json!({ "status": "active" })))
}

async fn list_children(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_session_exists(&state.database, &session_id)
        .map_err(|_| ApiError::not_found("session not found"))?;
    Ok(Json(json!({
        "children": state.database.child_sessions(&session_id)?,
    })))
}

async fn list_participants(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_session_exists(&state.database, &session_id)
        .map_err(|_| ApiError::not_found("session not found"))?;
    Ok(Json(json!({
        "participants": state.database.participant_records(&session_id)?,
    })))
}

async fn add_participant(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<AddParticipantRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_owner(&state.database, &session_id, &request.requester_user_id)?;
    let role = request.role.unwrap_or(ParticipantRole::Member);
    let participant_id = state.database.upsert_participant_with_role(
        &session_id,
        ParticipantInput {
            user_id: request.user_id,
            scm_user_id: request.scm_user_id,
            scm_login: request.scm_login,
            scm_name: request.scm_name,
            scm_email: request.scm_email,
            avatar_url: request.avatar_url,
        },
        role,
    )?;
    let participant = state
        .database
        .participant_by_id(&session_id, &participant_id)?
        .ok_or_else(|| ApiError::not_found("participant not found"))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": participant_id,
            "status": "added",
            "participant": participant,
        })),
    ))
}

async fn post_prompt(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<PromptRequest>,
) -> Result<Json<Value>, ApiError> {
    require_session_exists(&state.database, &session_id)
        .map_err(|_| ApiError::not_found("session not found"))?;
    let author_id = request
        .author_id
        .as_deref()
        .ok_or_else(|| ApiError::bad_request_msg("authorId is required"))?;
    let participant_record = require_member_or_owner(&state.database, &session_id, author_id)?;
    let participant = state
        .database
        .participant_presence(&participant_record.id)?
        .ok_or(ApiError::not_found("participant not found"))?;
    let actor = state
        .sessions
        .actor(&session_id, &state.config.control_plane_url)
        .await;
    actor
        .enqueue_prompt(
            request.content,
            request.model,
            request.reasoning_effort,
            participant,
            None,
        )
        .await?;
    Ok(Json(json!({ "queued": true })))
}

async fn create_change_request(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<CreateChangeRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session = state
        .database
        .session(&session_id)?
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    let repo = state
        .config
        .local_repos
        .iter()
        .find(|repo| {
            repo.provider == session.repo_provider
                && repo.owner == session.repo_owner
                && repo.name == session.repo_name
        })
        .ok_or_else(|| ApiError::not_found("repository not found"))?;
    let change_request = create_change_request_artifact(
        &ScmConfig {
            github_web_base_url: state.config.github_web_base_url.clone(),
            gitlab_web_base_url: state.config.gitlab_web_base_url.clone(),
        },
        repo,
        &session,
        request,
    )
    .map_err(ApiError::bad_request)?;
    let artifact_id = Uuid::new_v4().to_string();
    let metadata = change_request.metadata();
    let artifact = state.database.create_artifact(
        &session_id,
        &artifact_id,
        &change_request.artifact_type,
        &change_request.url,
        metadata.clone(),
    )?;
    let event = json!({
        "type": "artifact",
        "artifactType": change_request.artifact_type,
        "artifactId": artifact.id,
        "url": change_request.url,
        "metadata": metadata,
    });
    state
        .database
        .append_event(&session_id, "artifact", event, None)?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "artifact": artifact,
            "changeRequest": change_request,
        })),
    ))
}

async fn ws_token(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(request): Json<WsTokenRequest>,
) -> Result<Json<WsTokenResponse>, ApiError> {
    require_session_exists(&state.database, &session_id)
        .map_err(|_| ApiError::not_found("session not found"))?;
    let existing = state
        .database
        .participant_by_user_id(&session_id, &request.user_id)?;
    let participant_id = match existing {
        Some(participant) => {
            state.database.upsert_participant(
                &session_id,
                ParticipantInput {
                    user_id: request.user_id,
                    scm_user_id: request.scm_user_id,
                    scm_login: request.scm_login,
                    scm_name: request.scm_name,
                    scm_email: request.scm_email,
                    avatar_url: None,
                },
            )?;
            participant.id
        }
        None => {
            return Err(ApiError {
                status: StatusCode::FORBIDDEN,
                message: "Not authorized to join this session".to_string(),
            });
        }
    };
    Ok(Json(WsTokenResponse {
        token: state
            .database
            .create_ws_token(&session_id, &participant_id)?,
        participant_id,
    }))
}

async fn list_events(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let events = state.database.list_event_rows(&session_id, 500)?;
    Ok(Json(json!({ "events": events, "hasMore": false })))
}

async fn list_messages(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let messages = state.database.list_messages(&session_id)?;
    Ok(Json(json!({ "messages": messages })))
}

async fn scm_credentials(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Result<
    (
        StatusCode,
        [(axum::http::HeaderName, &'static str); 1],
        Json<Value>,
    ),
    ApiError,
> {
    validate_sandbox_http_auth(&state, &session_id, &headers)?;
    let cipher = require_secret_cipher(&state)?;
    let session = state
        .database
        .session(&session_id)?
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    let repo = state
        .config
        .local_repos
        .iter()
        .find(|repo| {
            repo.provider == session.repo_provider
                && repo.owner == session.repo_owner
                && repo.name == session.repo_name
        })
        .ok_or_else(|| ApiError::not_found("repository not found"))?;
    let secrets = state.database.resolve_secrets_for_repo(
        cipher,
        &session.repo_provider,
        &session.repo_owner,
        &session.repo_name,
    )?;
    let key = credential_secret_key(&repo.provider);
    let token = secrets.get(key).cloned().ok_or_else(|| ApiError {
        status: StatusCode::FAILED_DEPENDENCY,
        message: format!("{key} is required for {} SCM credentials", repo.provider),
    })?;
    let credentials =
        create_credential_helper_auth(&repo.provider, token, crate::db::now_ms() + 55 * 60 * 1000)
            .map_err(ApiError::bad_request)?;

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "username": credentials.username,
            "password": credentials.password,
            "expires_at_epoch_ms": credentials.expires_at_epoch_ms,
        })),
    ))
}

#[derive(Debug, Deserialize)]
struct OpenAiTokenResponse {
    id_token: Option<String>,
    access_token: String,
    refresh_token: String,
    expires_in: Option<i64>,
}

async fn openai_token_refresh(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Result<
    (
        StatusCode,
        [(axum::http::HeaderName, &'static str); 1],
        Json<Value>,
    ),
    ApiError,
> {
    validate_sandbox_http_auth(&state, &session_id, &headers)?;
    let cipher = require_secret_cipher(&state)?;
    let session = state
        .database
        .session(&session_id)?
        .ok_or_else(|| ApiError::not_found("session not found"))?;
    let secrets = state.database.resolve_secrets_for_repo(
        cipher,
        &session.repo_provider,
        &session.repo_owner,
        &session.repo_name,
    )?;
    let refresh_token = secrets
        .get("OPENAI_OAUTH_REFRESH_TOKEN")
        .cloned()
        .ok_or_else(|| ApiError {
            status: StatusCode::NOT_FOUND,
            message: "OPENAI_OAUTH_REFRESH_TOKEN not configured".to_string(),
        })?;

    let tokens = refresh_openai_oauth_token(&refresh_token).await?;
    let expires_in = tokens.expires_in.unwrap_or(3600);
    let expires_at = crate::db::now_ms() + expires_in * 1000;
    let account_id = extract_openai_account_id(&tokens)
        .or_else(|| secrets.get("OPENAI_OAUTH_ACCOUNT_ID").cloned());

    let mut secrets_to_write = BTreeMap::from([
        (
            "OPENAI_OAUTH_REFRESH_TOKEN".to_string(),
            tokens.refresh_token.clone(),
        ),
        (
            "OPENAI_OAUTH_ACCESS_TOKEN".to_string(),
            tokens.access_token.clone(),
        ),
        (
            "OPENAI_OAUTH_ACCESS_TOKEN_EXPIRES_AT".to_string(),
            expires_at.to_string(),
        ),
    ]);
    if let Some(account_id) = &account_id {
        secrets_to_write.insert("OPENAI_OAUTH_ACCOUNT_ID".to_string(), account_id.clone());
    }
    state.database.set_repo_secrets(
        cipher,
        &session.repo_provider,
        &session.repo_owner,
        &session.repo_name,
        secrets_to_write,
    )?;

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "access_token": tokens.access_token,
            "expires_in": expires_in,
            "account_id": account_id,
        })),
    ))
}

async fn refresh_openai_oauth_token(refresh_token: &str) -> Result<OpenAiTokenResponse, ApiError> {
    let response = reqwest::Client::new()
        .post("https://auth.openai.com/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", "app_EMoamEEZ73f0CkXaXp7hrann"),
        ])
        .send()
        .await
        .map_err(|error| ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("OpenAI token refresh request failed: {error}"),
        })?;

    let status = response.status();
    let body = response.text().await.map_err(|error| ApiError {
        status: StatusCode::BAD_GATEWAY,
        message: format!("OpenAI token refresh response failed: {error}"),
    })?;
    if !status.is_success() {
        return Err(ApiError {
            status: StatusCode::BAD_GATEWAY,
            message: format!("OpenAI token refresh failed: {status}"),
        });
    }

    serde_json::from_str(&body).map_err(|error| ApiError {
        status: StatusCode::BAD_GATEWAY,
        message: format!("OpenAI token refresh JSON was invalid: {error}"),
    })
}

fn extract_openai_account_id(tokens: &OpenAiTokenResponse) -> Option<String> {
    for token in [
        tokens.id_token.as_deref(),
        Some(tokens.access_token.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        let Some(payload) = decode_jwt_payload(token) else {
            continue;
        };
        if let Some(account_id) = payload.get("chatgpt_account_id").and_then(Value::as_str) {
            return Some(account_id.to_string());
        }
        if let Some(account_id) = payload
            .get("https://api.openai.com/auth")
            .and_then(|value| value.get("chatgpt_account_id"))
            .and_then(Value::as_str)
        {
            return Some(account_id.to_string());
        }
        if let Some(account_id) = payload
            .get("organizations")
            .and_then(Value::as_array)
            .and_then(|organizations| organizations.first())
            .and_then(|organization| organization.get("id"))
            .and_then(Value::as_str)
        {
            return Some(account_id.to_string());
        }
    }
    None
}

fn decode_jwt_payload(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice(&decoded).ok()
}

async fn upload_media(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    validate_sandbox_http_auth(&state, &session_id, &headers)?;

    let mut file_bytes: Option<Vec<u8>> = None;
    let mut filename: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut fields = serde_json::Map::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(ApiError::bad_request)?
    {
        let name = field.name().unwrap_or_default().to_string();
        if name == "file" {
            filename = field.file_name().map(ToOwned::to_owned);
            content_type = field.content_type().map(ToOwned::to_owned);
            file_bytes = Some(field.bytes().await.map_err(ApiError::bad_request)?.to_vec());
            continue;
        }

        let text = field.text().await.map_err(ApiError::bad_request)?;
        fields.insert(name, Value::String(text));
    }

    let bytes = file_bytes.ok_or_else(|| ApiError::bad_request_msg("file is required"))?;
    if bytes.is_empty() {
        return Err(ApiError::bad_request_msg("Uploaded file is empty"));
    }

    let artifact_type = fields
        .get("artifactType")
        .and_then(Value::as_str)
        .unwrap_or("screenshot")
        .to_string();
    if artifact_type != "screenshot" && artifact_type != "video" {
        return Err(ApiError::bad_request_msg(
            "Only screenshot and video uploads are supported",
        ));
    }

    let mime_type = content_type
        .or_else(|| infer_mime_type(filename.as_deref()))
        .ok_or_else(|| ApiError::bad_request_msg("Unsupported media type"))?;
    let extension = media_extension(&mime_type)
        .ok_or_else(|| ApiError::bad_request_msg("Unsupported media type"))?;
    if artifact_type == "video" && mime_type != "video/mp4" {
        return Err(ApiError::bad_request_msg("Video uploads must be MP4"));
    }
    if artifact_type == "screenshot" && !mime_type.starts_with("image/") {
        return Err(ApiError::bad_request_msg(
            "Screenshot uploads must be images",
        ));
    }

    let artifact_id = Uuid::new_v4().to_string();
    let object_key = format!("sessions/{session_id}/media/{artifact_id}.{extension}");
    let path = media_path(&state.config.media_root, &object_key)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    fs::write(&path, &bytes).await?;

    let mut metadata = serde_json::Map::new();
    metadata.insert("objectKey".to_string(), Value::String(object_key.clone()));
    metadata.insert("mimeType".to_string(), Value::String(mime_type.clone()));
    metadata.insert("sizeBytes".to_string(), json!(bytes.len()));
    for (key, value) in fields {
        if key == "artifactType" {
            continue;
        }
        metadata.insert(key, parse_media_metadata_value(value));
    }
    let metadata = Value::Object(metadata);
    state.database.create_artifact(
        &session_id,
        &artifact_id,
        &artifact_type,
        &object_key,
        metadata.clone(),
    )?;
    let event = json!({
        "type": "artifact",
        "artifactType": artifact_type,
        "artifactId": artifact_id,
        "url": object_key,
        "metadata": metadata,
    });
    state
        .database
        .append_event(&session_id, "artifact", event, None)?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "artifactId": artifact_id, "objectKey": object_key })),
    ))
}

async fn get_media(
    State(state): State<AppState>,
    Path((session_id, artifact_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !artifact_id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        return Err(ApiError::bad_request_msg("Invalid artifact ID"));
    }
    let artifact = state
        .database
        .artifact(&session_id, &artifact_id)?
        .ok_or_else(|| ApiError::not_found("Media artifact not found"))?;
    let object_key = artifact
        .url
        .ok_or_else(|| ApiError::not_found("Media artifact not found"))?;
    let path = media_path(&state.config.media_root, &object_key)?;
    let bytes = fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("Media artifact not found"))?;
    let mime_type = artifact
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("mimeType"))
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream");

    if let Some(range) = headers.get("range").and_then(|value| value.to_str().ok()) {
        let (start, end) = parse_byte_range(range, bytes.len())?;
        let body = bytes[start..=end].to_vec();
        return Ok((
            StatusCode::PARTIAL_CONTENT,
            [
                ("Content-Type", mime_type.to_string()),
                ("Accept-Ranges", "bytes".to_string()),
                (
                    "Content-Range",
                    format!("bytes {start}-{end}/{}", bytes.len()),
                ),
                ("Content-Length", body.len().to_string()),
            ],
            body,
        )
            .into_response());
    }

    Ok((
        StatusCode::OK,
        [
            ("Content-Type", mime_type.to_string()),
            ("Accept-Ranges", "bytes".to_string()),
            ("Content-Length", bytes.len().to_string()),
        ],
        bytes,
    )
        .into_response())
}

async fn session_ws(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if query.get("type").is_some_and(|value| value == "sandbox") {
        return sandbox_ws(state, session_id, headers, ws).await;
    }

    ws.on_upgrade(move |socket| client_socket(state, session_id, socket))
}

async fn client_socket(state: AppState, session_id: String, socket: WebSocket) {
    let actor = state
        .sessions
        .actor(&session_id, &state.config.control_plane_url)
        .await;
    let (mut sender, mut receiver) = socket.split();

    let Some(Ok(Message::Text(first))) = receiver.next().await else {
        let _ = sender.close().await;
        return;
    };
    let Ok(ClientMessage::Subscribe {
        token,
        client_id: _,
    }) = serde_json::from_str::<ClientMessage>(&first)
    else {
        let _ = sender
            .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                code: 4001,
                reason: "subscribe required".into(),
            })))
            .await;
        return;
    };

    let Ok(Some(participant_id)) = state.database.validate_ws_token(&session_id, &token) else {
        let _ = sender
            .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                code: 4001,
                reason: "invalid token".into(),
            })))
            .await;
        return;
    };

    let Ok(Some(session_state)) = state.database.session_state(&session_id) else {
        let _ = sender
            .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                code: 4002,
                reason: "session not found".into(),
            })))
            .await;
        return;
    };
    let Ok(Some(participant)) = state.database.participant_presence(&participant_id) else {
        let _ = sender.close().await;
        return;
    };
    let Ok(Some(participant_record)) = state
        .database
        .participant_by_id(&session_id, &participant_id)
    else {
        let _ = sender.close().await;
        return;
    };
    let can_interact = participant_can_interact(&participant_record);
    let subscribed_id = participant.participant_id.clone();
    let artifacts = state.database.artifacts(&session_id).unwrap_or_default();
    let (events, has_more, cursor) = state
        .database
        .list_event_values(&session_id, 200)
        .unwrap_or((Vec::new(), false, None));
    let spawn_error = None;
    let subscribed = ServerMessage::Subscribed {
        session_id: session_id.clone(),
        state: session_state,
        artifacts,
        participant_id,
        participant: participant.clone(),
        replay: EventReplay {
            events,
            has_more,
            cursor,
        },
        spawn_error,
    };
    if send_server_message(&mut sender, &subscribed).await.is_err() {
        return;
    }
    let participants = actor
        .participant_connected(participant)
        .await
        .unwrap_or_default();
    let _ = send_server_message(&mut sender, &ServerMessage::PresenceSync { participants }).await;

    let mut broadcast_rx = actor.subscribe();
    loop {
        tokio::select! {
            incoming = receiver.next() => {
                let Some(Ok(message)) = incoming else { break; };
                if let Message::Text(text) = message {
                    match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(ClientMessage::Ping) => {
                            let _ = send_server_message(&mut sender, &ServerMessage::Pong { timestamp: crate::db::now_ms() }).await;
                        }
                        Ok(ClientMessage::Prompt { content, model, reasoning_effort, attachments }) => {
                            if !can_interact {
                                let _ = send_server_message(&mut sender, &ServerMessage::Error {
                                    code: "forbidden".into(),
                                    message: "Viewer participants cannot send prompts".into(),
                                }).await;
                            } else if let Ok(Some(current)) = state.database.participant_presence(&subscribed_participant_id(&subscribed)) {
                                let _ = actor.enqueue_prompt(content, model, reasoning_effort, current, attachments).await;
                            }
                        }
                        Ok(ClientMessage::Stop) => {
                            if !can_interact {
                                let _ = send_server_message(&mut sender, &ServerMessage::Error {
                                    code: "forbidden".into(),
                                    message: "Viewer participants cannot stop sessions".into(),
                                }).await;
                            } else {
                                let _ = actor.stop().await;
                            }
                        }
                        Ok(ClientMessage::FetchHistory { cursor, limit }) => {
                            let limit = limit.unwrap_or(200).min(500);
                            if let Ok((items, has_more, cursor)) = state.database.events_before(&session_id, &cursor, limit) {
                                let _ = send_server_message(&mut sender, &ServerMessage::HistoryPage { items, has_more, cursor }).await;
                            }
                        }
                        Ok(ClientMessage::Typing) => {
                            if can_interact {
                                let _ = actor.typing().await;
                            }
                        }
                        Ok(ClientMessage::Presence { status, .. }) => {
                            let _ = actor.participant_presence(subscribed_id.clone(), status).await;
                        }
                        Ok(ClientMessage::Subscribe { .. }) => {}
                        Err(error) => {
                            let _ = send_server_message(&mut sender, &ServerMessage::Error {
                                code: "bad_message".into(),
                                message: error.to_string(),
                            }).await;
                        }
                    }
                }
            }
            broadcast = broadcast_rx.recv() => {
                match broadcast {
                    Ok(message) => {
                        if send_server_message(&mut sender, &message).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
    let _ = actor.participant_disconnected(subscribed_id).await;
}

async fn sandbox_ws(
    state: AppState,
    session_id: String,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let sandbox_id = headers
        .get("x-sandbox-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_string();

    match state
        .database
        .validate_sandbox_token(&session_id, &sandbox_id, &token)
    {
        Ok(true) => ws.on_upgrade(move |socket| sandbox_socket(state, session_id, socket)),
        Ok(false) => StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

async fn sandbox_socket(state: AppState, session_id: String, socket: WebSocket) {
    let actor = state
        .sessions
        .actor(&session_id, &state.config.control_plane_url)
        .await;
    let (mut sender, mut receiver) = socket.split();
    let (sandbox_tx, mut sandbox_rx) = mpsc::unbounded_channel::<String>();
    let _ = actor.set_sandbox_sender(sandbox_tx.clone()).await;

    let writer = tokio::spawn(async move {
        while let Some(command) = sandbox_rx.recv().await {
            if sender.send(Message::Text(command.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(message)) = receiver.next().await {
        let Message::Text(text) = message else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let ack_id = event
            .get("ackId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let _ = actor.ingest_sandbox_event(event).await;
        if let Some(ack_id) = ack_id {
            let ack = json!({ "type": "ack", "ackId": ack_id }).to_string();
            let _ = sandbox_tx.send(ack);
        }
    }

    writer.abort();
    let _ = actor.sandbox_disconnected().await;
}

async fn send_server_message(
    sender: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    message: &ServerMessage,
) -> Result<(), axum::Error> {
    sender
        .send(Message::Text(
            serde_json::to_string(message).unwrap().into(),
        ))
        .await
}

fn subscribed_participant_id(message: &ServerMessage) -> String {
    match message {
        ServerMessage::Subscribed { participant_id, .. } => participant_id.clone(),
        _ => "local-user".to_string(),
    }
}

fn parse_provider_path(provider: &str) -> Result<ScmProviderKind, ApiError> {
    provider
        .parse::<ScmProviderKind>()
        .map_err(|error| ApiError::bad_request(error.to_string()))
}

fn find_repo<'a>(
    repos: &'a [LocalRepo],
    provider: &ScmProviderKind,
    owner: &str,
    name: &str,
) -> Option<&'a LocalRepo> {
    repos
        .iter()
        .find(|repo| repo.provider == *provider && repo.owner == owner && repo.name == name)
}

fn require_configured_repo(
    repos: &[LocalRepo],
    provider: &ScmProviderKind,
    owner: &str,
    name: &str,
) -> Result<(), ApiError> {
    find_repo(repos, provider, owner, name)
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found("repository not found"))
}

fn chrono_like_now() -> String {
    // Avoid adding a time dependency for a cosmetic cache timestamp.
    crate::db::now_ms().to_string()
}

fn normalize_session_title(title: &str) -> Result<String, ApiError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(ApiError::bad_request_msg(
            "title must be a non-empty string",
        ));
    }
    if title.chars().count() > 200 {
        return Err(ApiError::bad_request_msg(
            "title must be 200 characters or fewer",
        ));
    }
    Ok(title.to_string())
}

struct IntegrationSessionInput {
    repo_provider: ScmProviderKind,
    repo_owner: String,
    repo_name: String,
    prompt: String,
    title: String,
    branch: Option<String>,
    spawn_source: String,
    user_id: String,
    scm_user_id: Option<String>,
    scm_login: Option<String>,
    scm_name: Option<String>,
    scm_email: Option<String>,
    avatar_url: Option<String>,
    metadata: Value,
}

async fn create_integration_session(
    state: &AppState,
    input: IntegrationSessionInput,
) -> Result<CreateSessionResponse, ApiError> {
    let repo = find_repo(
        &state.config.local_repos,
        &input.repo_provider,
        &input.repo_owner,
        &input.repo_name,
    )
    .ok_or_else(|| ApiError::not_found("repository not found"))?;
    let owner_participant_id = Uuid::new_v4().to_string();
    let session = state.database.create_session(NewSession {
        repo_provider: input.repo_provider,
        repo_owner: input.repo_owner,
        repo_name: input.repo_name,
        base_branch: repo.default_branch.clone(),
        branch: input.branch,
        title: Some(input.title),
        model: None,
        reasoning_effort: None,
        spawn_source: input.spawn_source,
        owner_participant_id,
        user_id: input.user_id.clone(),
        scm_user_id: input.scm_user_id.clone(),
        scm_login: input.scm_login.clone(),
        scm_name: input.scm_name.clone(),
        scm_email: input.scm_email.clone(),
        avatar_url: input.avatar_url.clone(),
    })?;
    let participant_id = state.database.upsert_participant(
        &session.id,
        ParticipantInput {
            user_id: input.user_id,
            scm_user_id: input.scm_user_id,
            scm_login: input.scm_login,
            scm_name: input.scm_name,
            scm_email: input.scm_email,
            avatar_url: input.avatar_url,
        },
    )?;
    let participant = state
        .database
        .participant_presence(&participant_id)?
        .ok_or(ApiError::not_found("participant not found"))?;
    let actor = state
        .sessions
        .actor(&session.id, &state.config.control_plane_url)
        .await;
    actor
        .enqueue_prompt(input.prompt, None, None, participant, Some(input.metadata))
        .await?;
    Ok(CreateSessionResponse {
        session_id: session.id,
        status: SessionStatus::Created,
    })
}

fn normalize_prompt(prompt: &str) -> Result<String, ApiError> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(ApiError::bad_request_msg(
            "prompt must be a non-empty string",
        ));
    }
    if prompt.chars().count() > 20_000 {
        return Err(ApiError::bad_request_msg(
            "prompt must be 20000 characters or fewer",
        ));
    }
    Ok(prompt.to_string())
}

fn normalize_optional_title(title: Option<&str>) -> Result<Option<String>, ApiError> {
    title.map(normalize_session_title).transpose()
}

fn split_repo_path(project_path: &str) -> Result<(String, String), ApiError> {
    let project_path = project_path.trim();
    let (owner, name) = project_path
        .split_once('/')
        .ok_or_else(|| ApiError::bad_request_msg("projectPath must be owner/name"))?;
    if owner.is_empty() || name.is_empty() {
        return Err(ApiError::bad_request_msg("projectPath must be owner/name"));
    }
    Ok((owner.to_string(), name.to_string()))
}

fn integration_idempotency_response(
    state: &AppState,
    source: &str,
    external_id: Option<&str>,
) -> Result<Option<(StatusCode, Json<Value>)>, ApiError> {
    let Some(external_id) = external_id.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let Some(existing) = state
        .database
        .integration_event_by_external_id(source, external_id)?
    else {
        return Ok(None);
    };
    Ok(existing_integration_event_response(existing))
}

fn existing_integration_event_response(
    event: IntegrationEventRecord,
) -> Option<(StatusCode, Json<Value>)> {
    if let Some(session_id) = event.session_id {
        return Some((
            StatusCode::OK,
            Json(json!({
                "integrationEventId": event.id,
                "sessionId": session_id,
                "status": event.status,
                "duplicate": true,
            })),
        ));
    }
    if event.status == "received" {
        return Some((
            StatusCode::ACCEPTED,
            Json(json!({
                "integrationEventId": event.id,
                "status": event.status,
                "duplicate": true,
            })),
        ));
    }
    None
}

fn verify_gitlab_webhook_secret(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected) = &state.config.gitlab_webhook_secret else {
        return Ok(());
    };
    let actual = headers
        .get("x-gitlab-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if actual != expected {
        return Err(ApiError::unauthorized("invalid GitLab webhook token"));
    }
    Ok(())
}

fn verify_teams_activity_secret(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected) = &state.config.teams_activity_secret else {
        return Ok(());
    };
    let actual = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-open-inspect-teams-secret")
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default();
    if actual != expected {
        return Err(ApiError::unauthorized("invalid Teams activity secret"));
    }
    Ok(())
}

fn normalize_gitlab_webhook(
    headers: &HeaderMap,
    payload: Value,
) -> Result<GitLabWebhookNormalized, ApiError> {
    let event_kind = payload
        .pointer("/object_kind")
        .and_then(Value::as_str)
        .or_else(|| payload.pointer("/event_type").and_then(Value::as_str))
        .map(ToOwned::to_owned)
        .or_else(|| {
            headers
                .get("x-gitlab-event")
                .and_then(|value| value.to_str().ok())
                .map(|value| value.trim_end_matches(" Hook").to_ascii_lowercase())
        });
    let event_id = headers
        .get("x-gitlab-webhook-uuid")
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
        .or_else(|| {
            payload
                .pointer("/object_attributes/id")
                .map(Value::to_string)
        });
    let project_path = payload
        .pointer("/project/path_with_namespace")
        .or_else(|| payload.pointer("/repository/homepage"))
        .and_then(Value::as_str)
        .and_then(project_path_from_gitlab_value)
        .ok_or_else(|| ApiError::bad_request_msg("GitLab webhook project path is missing"))?;
    let user = payload.pointer("/user").map(integration_user_from_value);
    let object_attributes = payload
        .pointer("/object_attributes")
        .and_then(Value::as_object);
    let source_url = object_attributes
        .and_then(|attrs| attrs.get("url"))
        .and_then(Value::as_str)
        .or_else(|| payload.pointer("/project/web_url").and_then(Value::as_str))
        .map(ToOwned::to_owned);
    let branch = object_attributes
        .and_then(|attrs| attrs.get("source_branch"))
        .and_then(Value::as_str)
        .or_else(|| {
            payload
                .pointer("/merge_request/source_branch")
                .and_then(Value::as_str)
        })
        .map(ToOwned::to_owned);
    let merge_request_iid = object_attributes
        .and_then(|attrs| attrs.get("iid"))
        .and_then(Value::as_i64)
        .or_else(|| {
            payload
                .pointer("/merge_request/iid")
                .and_then(Value::as_i64)
        });
    let last_commit_sha = object_attributes
        .and_then(|attrs| attrs.get("last_commit"))
        .and_then(|commit| commit.get("id"))
        .and_then(Value::as_str)
        .or_else(|| {
            payload
                .pointer("/merge_request/last_commit/id")
                .and_then(Value::as_str)
        })
        .map(ToOwned::to_owned);
    let title_text = object_attributes
        .and_then(|attrs| attrs.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("GitLab request");
    let prompt_source = object_attributes
        .and_then(|attrs| attrs.get("note"))
        .and_then(Value::as_str)
        .or_else(|| {
            object_attributes
                .and_then(|attrs| attrs.get("description"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            object_attributes
                .and_then(|attrs| attrs.get("title"))
                .and_then(Value::as_str)
        })
        .unwrap_or(title_text);
    let prompt = extract_bot_command(prompt_source).unwrap_or_else(|| {
        format!(
            "Review GitLab {}: {title_text}",
            event_kind.as_deref().unwrap_or("event")
        )
    });
    let title = normalize_session_title(&format!(
        "GitLab {}: {title_text}",
        event_kind.as_deref().unwrap_or("event")
    ))?;

    Ok(GitLabWebhookNormalized {
        event_id,
        project_path,
        prompt,
        title,
        branch,
        source_url,
        object_kind: event_kind,
        merge_request_iid,
        last_commit_sha,
        user,
        payload,
    })
}

fn normalize_teams_activity(payload: Value) -> Result<TeamsActivityNormalized, ApiError> {
    let activity_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if activity_type != "message" {
        return Err(ApiError::bad_request_msg(
            "only Teams message activities can create sessions",
        ));
    }
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request_msg("Teams activity text is required"))?;
    let prompt = extract_bot_command(&strip_teams_mentions(text))
        .unwrap_or_else(|| strip_teams_mentions(text).trim().to_string());
    let repo_text = payload
        .pointer("/channelData/openInspect/repo")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ApiError::bad_request_msg("Teams activity requires channelData.openInspect.repo")
        })?;
    let (repo_provider, repo_owner, repo_name) = parse_integration_repo(repo_text)?;
    let user = payload.get("from").map(integration_user_from_value);
    let conversation = payload.get("conversation").unwrap_or(&Value::Null);
    let channel_data = payload.get("channelData").unwrap_or(&Value::Null);
    let event_id = payload
        .get("id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let message_id = event_id.clone();
    let reply_to_id = payload
        .get("replyToId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let title = normalize_session_title(&format!(
        "Teams: {}",
        prompt.chars().take(80).collect::<String>()
    ))?;

    Ok(TeamsActivityNormalized {
        event_id,
        team_id: channel_data
            .pointer("/team/id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        channel_id: channel_data
            .pointer("/channel/id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        conversation_id: conversation
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        service_url: payload
            .get("serviceUrl")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        message_id,
        reply_to_id,
        repo_provider,
        repo_owner,
        repo_name,
        prompt,
        title,
        user,
        payload,
    })
}

fn project_path_from_gitlab_value(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(path) = value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"))
        .and_then(|rest| rest.split_once('/').map(|(_, path)| path))
    {
        return path
            .trim_end_matches(".git")
            .split("/-/")
            .next()
            .filter(|path| path.contains('/'))
            .map(ToOwned::to_owned);
    }
    value.contains('/').then(|| value.to_string())
}

fn integration_user_from_value(value: &Value) -> IntegrationUser {
    IntegrationUser {
        id: value
            .get("id")
            .or_else(|| value.get("aadObjectId"))
            .and_then(|value| {
                value
                    .as_str()
                    .map(ToOwned::to_owned)
                    .or_else(|| value.as_i64().map(|number| number.to_string()))
            }),
        login: value
            .get("username")
            .or_else(|| value.get("login"))
            .or_else(|| value.get("userPrincipalName"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        name: value
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        email: value
            .get("email")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        avatar_url: value
            .get("avatar_url")
            .or_else(|| value.get("avatarUrl"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }
}

fn extract_bot_command(text: &str) -> Option<String> {
    let trimmed = text.trim();
    for trigger in [
        "@open-inspect",
        "/open-inspect",
        "/inspect",
        "open-inspect:",
    ] {
        if let Some(rest) = trimmed.strip_prefix(trigger) {
            let prompt = rest.trim();
            if !prompt.is_empty() {
                return Some(prompt.to_string());
            }
        }
    }
    None
}

fn strip_teams_mentions(text: &str) -> String {
    text.replace("<at>Open-Inspect</at>", "")
        .replace("<at>Open Inspect</at>", "")
        .replace("<at>Inspect</at>", "")
        .trim()
        .to_string()
}

fn parse_integration_repo(value: &str) -> Result<(ScmProviderKind, String, String), ApiError> {
    let (provider, path) = value
        .split_once(':')
        .ok_or_else(|| ApiError::bad_request_msg("repo must be provider:owner/name"))?;
    let provider = parse_provider_path(provider)?;
    let (owner, name) = split_repo_path(path)?;
    Ok((provider, owner, name))
}

async fn maybe_send_gitlab_start_callbacks(
    state: &AppState,
    integration_event_id: &str,
    session_id: &str,
    merge_request_iid: Option<i64>,
    last_commit_sha: Option<&str>,
) -> Result<Value, ApiError> {
    if !state.config.gitlab_callbacks_enabled {
        return Ok(json!({ "sent": false, "reason": "disabled" }));
    }
    let event = state
        .database
        .integration_event(integration_event_id)?
        .ok_or_else(|| ApiError::not_found("integration event not found"))?;
    let Some(cipher) = &state.secret_cipher else {
        return Ok(json!({ "sent": false, "reason": "secretCipherUnavailable" }));
    };
    let secrets = state.database.resolve_secrets_for_repo(
        cipher,
        &ScmProviderKind::GitLab,
        &event.repo_owner,
        &event.repo_name,
    )?;
    let Some(token) = secrets.get("GITLAB_TOKEN") else {
        return Ok(json!({ "sent": false, "reason": "missingGitLabToken" }));
    };
    let project = url_path_escape(&format!("{}/{}", event.repo_owner, event.repo_name));
    let client = reqwest::Client::new();
    let mut sent = Vec::new();

    if let Some(iid) = merge_request_iid {
        let url = format!(
            "{}/projects/{project}/merge_requests/{iid}/notes",
            state.config.gitlab_api_base_url.trim_end_matches('/')
        );
        let body = format!("Open-Inspect started session `{session_id}`.");
        let response = client
            .post(&url)
            .header("PRIVATE-TOKEN", token)
            .form(&[("body", body.as_str())])
            .send()
            .await
            .map_err(|error| {
                ApiError::bad_gateway(format!("GitLab note request failed: {error}"))
            })?;
        let status = response.status().as_u16();
        state.database.record_provider_operation(
            session_id,
            "gitlab",
            "create_merge_request_note",
            json!({ "url": url, "mergeRequestIid": iid }),
            Some(json!({ "httpStatus": status })),
            if response.status().is_success() {
                "completed"
            } else {
                "failed"
            },
        )?;
        sent.push(json!({ "operation": "note", "httpStatus": status }));
    }

    if let Some(sha) = last_commit_sha {
        let url = format!(
            "{}/projects/{project}/statuses/{sha}",
            state.config.gitlab_api_base_url.trim_end_matches('/')
        );
        let response = client
            .post(&url)
            .header("PRIVATE-TOKEN", token)
            .form(&[
                ("state", "pending"),
                ("context", "open-inspect"),
                ("description", "Open-Inspect session started"),
            ])
            .send()
            .await
            .map_err(|error| {
                ApiError::bad_gateway(format!("GitLab status request failed: {error}"))
            })?;
        let status = response.status().as_u16();
        state.database.record_provider_operation(
            session_id,
            "gitlab",
            "create_commit_status",
            json!({ "url": url, "sha": sha }),
            Some(json!({ "httpStatus": status })),
            if response.status().is_success() {
                "completed"
            } else {
                "failed"
            },
        )?;
        sent.push(json!({ "operation": "status", "httpStatus": status }));
    }

    Ok(json!({ "sent": !sent.is_empty(), "operations": sent }))
}

async fn maybe_send_teams_start_callback(
    state: &AppState,
    integration_event_id: &str,
    session_id: &str,
) -> Result<Value, ApiError> {
    let Some(url) = &state.config.teams_callback_url else {
        return Ok(json!({ "sent": false, "reason": "disabled" }));
    };
    let event = state
        .database
        .integration_event(integration_event_id)?
        .ok_or_else(|| ApiError::not_found("integration event not found"))?;
    let response = reqwest::Client::new()
        .post(url)
        .json(&json!({
            "type": "message",
            "text": format!("Open-Inspect started session `{session_id}`."),
            "integrationEventId": integration_event_id,
            "sessionId": session_id,
            "conversation": event.payload.get("conversation"),
            "replyToId": event.payload.get("replyToId"),
            "serviceUrl": event.payload.get("serviceUrl"),
        }))
        .send()
        .await
        .map_err(|error| {
            ApiError::bad_gateway(format!("Teams callback request failed: {error}"))
        })?;
    let status = response.status().as_u16();
    state.database.record_provider_operation(
        session_id,
        "teams",
        "send_activity",
        json!({ "url": url }),
        Some(json!({ "httpStatus": status })),
        if response.status().is_success() {
            "completed"
        } else {
            "failed"
        },
    )?;
    Ok(json!({ "sent": true, "httpStatus": status }))
}

fn url_path_escape(value: &str) -> String {
    let mut escaped = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                escaped.push(byte as char);
            }
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}

fn integration_user_id(source: &str, user: Option<&IntegrationUser>) -> String {
    user.and_then(|user| user.id.clone())
        .or_else(|| user.and_then(|user| user.login.clone()))
        .map(|id| format!("{source}:{id}"))
        .unwrap_or_else(|| format!("{source}:unknown"))
}

fn validate_sandbox_http_auth(
    state: &AppState,
    session_id: &str,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "Missing sandbox authorization".to_string(),
        })?;
    if state
        .database
        .validate_sandbox_bearer_token(session_id, token)?
    {
        Ok(())
    } else {
        Err(ApiError {
            status: StatusCode::UNAUTHORIZED,
            message: "Invalid sandbox authorization".to_string(),
        })
    }
}

fn media_path(root: &std::path::Path, object_key: &str) -> Result<PathBuf, ApiError> {
    let mut path = root.to_path_buf();
    for segment in object_key.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains('\\') {
            return Err(ApiError::bad_request_msg("Invalid media object key"));
        }
        path.push(segment);
    }
    Ok(path)
}

fn infer_mime_type(filename: Option<&str>) -> Option<String> {
    filename.and_then(|filename| {
        let lower = filename.to_ascii_lowercase();
        if lower.ends_with(".png") {
            Some("image/png".to_string())
        } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
            Some("image/jpeg".to_string())
        } else if lower.ends_with(".webp") {
            Some("image/webp".to_string())
        } else if lower.ends_with(".mp4") {
            Some("video/mp4".to_string())
        } else {
            None
        }
    })
}

fn media_extension(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "video/mp4" => Some("mp4"),
        _ => None,
    }
}

fn parse_media_metadata_value(value: Value) -> Value {
    let Some(text) = value.as_str() else {
        return value;
    };
    if text == "true" {
        return Value::Bool(true);
    }
    if text == "false" {
        return Value::Bool(false);
    }
    if let Ok(number) = text.parse::<i64>() {
        return json!(number);
    }
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

fn parse_byte_range(range: &str, size: usize) -> Result<(usize, usize), ApiError> {
    let Some(range) = range.strip_prefix("bytes=") else {
        return Err(ApiError::range_not_satisfiable(size));
    };
    if range.contains(',') {
        return Err(ApiError::range_not_satisfiable(size));
    }
    let Some((start_raw, end_raw)) = range.split_once('-') else {
        return Err(ApiError::range_not_satisfiable(size));
    };

    let (start, end) = if start_raw.is_empty() {
        let suffix = end_raw
            .parse::<usize>()
            .map_err(|_| ApiError::range_not_satisfiable(size))?;
        if suffix == 0 {
            return Err(ApiError::range_not_satisfiable(size));
        }
        (size.saturating_sub(suffix), size.saturating_sub(1))
    } else {
        let start = start_raw
            .parse::<usize>()
            .map_err(|_| ApiError::range_not_satisfiable(size))?;
        let end = if end_raw.is_empty() {
            size.saturating_sub(1)
        } else {
            end_raw
                .parse::<usize>()
                .map_err(|_| ApiError::range_not_satisfiable(size))?
        };
        (start, end)
    };

    if size == 0 || start >= size || end >= size || start > end {
        return Err(ApiError::range_not_satisfiable(size));
    }
    Ok((start, end))
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn bad_request(error: impl std::fmt::Display) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: error.to_string(),
        }
    }

    fn bad_request_msg(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
        }
    }

    fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            message: message.into(),
        }
    }

    fn range_not_satisfiable(size: usize) -> Self {
        Self {
            status: StatusCode::RANGE_NOT_SATISFIABLE,
            message: format!("Requested range is not satisfiable for {size} bytes"),
        }
    }
}

fn require_secret_cipher(state: &AppState) -> Result<&SecretCipher, ApiError> {
    state.secret_cipher.as_ref().ok_or_else(|| ApiError {
        status: StatusCode::SERVICE_UNAVAILABLE,
        message: "OI_SELF_HOSTED_SECRET_KEY is required for secrets storage".to_string(),
    })
}

fn require_participant(
    database: &Database,
    session_id: &str,
    user_id: &str,
) -> Result<ParticipantRecord, ApiError> {
    require_session_exists(database, session_id)
        .map_err(|_| ApiError::not_found("session not found"))?;
    database
        .participant_by_user_id(session_id, user_id)?
        .ok_or_else(|| ApiError {
            status: StatusCode::FORBIDDEN,
            message: "Not authorized for this session".to_string(),
        })
}

fn require_owner(
    database: &Database,
    session_id: &str,
    user_id: &str,
) -> Result<ParticipantRecord, ApiError> {
    let participant = require_participant(database, session_id, user_id)?;
    if participant.role != ParticipantRole::Owner {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            message: "Owner role is required for this session action".to_string(),
        });
    }
    Ok(participant)
}

fn require_member_or_owner(
    database: &Database,
    session_id: &str,
    user_id: &str,
) -> Result<ParticipantRecord, ApiError> {
    let participant = require_participant(database, session_id, user_id)?;
    if !participant_can_interact(&participant) {
        return Err(ApiError {
            status: StatusCode::FORBIDDEN,
            message: "Viewer participants cannot modify this session".to_string(),
        });
    }
    Ok(participant)
}

fn participant_can_interact(participant: &ParticipantRecord) -> bool {
    matches!(
        participant.role,
        ParticipantRole::Owner | ParticipantRole::Member
    )
}

impl From<anyhow::Error> for ApiError {
    fn from(value: anyhow::Error) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: value.to_string(),
        }
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(value: serde_json::Error) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: value.to_string(),
        }
    }
}

impl From<std::io::Error> for ApiError {
    fn from(value: std::io::Error) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: value.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response<Body> {
        (
            self.status,
            Json(json!({
                "error": self.message,
            })),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::MockSandboxProvider;
    use axum::{
        body::{Body, to_bytes},
        http::{Request, header},
    };
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message as TungsteniteMessage, client::IntoClientRequest},
    };
    use tower::ServiceExt;
    use uuid::Uuid;

    fn test_state() -> AppState {
        test_state_with_repos(vec![LocalRepo {
            provider: crate::config::ScmProviderKind::GitHub,
            owner: "acme".into(),
            name: "api".into(),
            default_branch: "main".into(),
        }])
    }

    fn test_state_with_repos(local_repos: Vec<LocalRepo>) -> AppState {
        let database = Database::in_memory().unwrap();
        AppState {
            config: Config {
                addr: "127.0.0.1:0".parse().unwrap(),
                database_path: ":memory:".into(),
                media_root: std::env::temp_dir()
                    .join(format!("open-inspect-media-test-{}", Uuid::new_v4())),
                control_plane_url: "http://127.0.0.1:8787".into(),
                secret_key: Some([9; 32]),
                sandbox_provider: crate::config::SandboxProviderKind::Mock,
                aw_gateway_url: None,
                aw_gateway_target: "open-inspect".into(),
                aw_gateway_token: None,
                github_web_base_url: "https://github.internal".into(),
                gitlab_web_base_url: "https://gitlab.internal".into(),
                gitlab_api_base_url: "https://gitlab.internal/api/v4".into(),
                gitlab_webhook_secret: None,
                gitlab_callbacks_enabled: false,
                teams_activity_secret: None,
                teams_callback_url: None,
                local_repos,
            },
            sessions: SessionManager::new(
                database.clone(),
                Arc::new(MockSandboxProvider),
                Some(SecretCipher::new([9; 32])),
            ),
            database,
            secret_cipher: Some(SecretCipher::new([9; 32])),
        }
    }

    async fn serve_live_app(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("ws://{addr}"), handle)
    }

    async fn next_ws_json(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> Value {
        let message = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let TungsteniteMessage::Text(text) = message else {
            panic!("expected text frame");
        };
        serde_json::from_str(&text).unwrap()
    }

    #[derive(Debug)]
    struct CapturedHttpRequest {
        path: String,
        private_token: Option<String>,
        body: String,
    }

    async fn serve_capture_app() -> (
        String,
        Arc<Mutex<Vec<CapturedHttpRequest>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new().fallback({
            let captured = captured.clone();
            move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
                let captured = captured.clone();
                async move {
                    captured.lock().await.push(CapturedHttpRequest {
                        path: uri
                            .path_and_query()
                            .map(|path| path.as_str().to_string())
                            .unwrap_or_else(|| uri.path().to_string()),
                        private_token: headers
                            .get("private-token")
                            .and_then(|value| value.to_str().ok())
                            .map(ToOwned::to_owned),
                        body: String::from_utf8(body.to_vec()).unwrap(),
                    });
                    (StatusCode::CREATED, Json(json!({ "ok": true })))
                }
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), captured, handle)
    }

    fn create_test_session(database: &Database) -> (String, String) {
        let participant_id = Uuid::new_v4().to_string();
        let session = database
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
                scm_login: Some("kevin".into()),
                scm_name: Some("Kevin".into()),
                scm_email: Some("kevin@example.test".into()),
                avatar_url: None,
            })
            .unwrap();
        (session.id, participant_id)
    }

    #[tokio::test]
    async fn create_session_is_durable() {
        let app = build_router(test_state());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sessions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "repoProvider": "github",
                            "repoOwner": "acme",
                            "repoName": "api",
                            "userId": "user-1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert!(value.get("sessionId").and_then(Value::as_str).is_some());
    }

    #[tokio::test]
    async fn repos_are_local_config() {
        let app = build_router(test_state());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/repos")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["repos"][0]["fullName"], "acme/api");
    }

    #[tokio::test]
    async fn model_preferences_default_and_persist() {
        let app = build_router(test_state());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/model-preferences")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["enabledModels"][0], "anthropic/claude-haiku-4-5");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/model-preferences")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "enabledModels": [
                                "openai/gpt-5.4",
                                "openai/gpt-5.4",
                                "anthropic/claude-sonnet-4-6"
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value["enabledModels"],
            json!(["openai/gpt-5.4", "anthropic/claude-sonnet-4-6"])
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/model-preferences")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value["enabledModels"],
            json!(["openai/gpt-5.4", "anthropic/claude-sonnet-4-6"])
        );
    }

    #[tokio::test]
    async fn model_preferences_reject_invalid_models() {
        let app = build_router(test_state());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/model-preferences")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "enabledModels": ["unknown/model"] }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn gitlab_integration_event_is_durable_and_creates_session() {
        let state = test_state_with_repos(vec![LocalRepo {
            provider: crate::config::ScmProviderKind::GitLab,
            owner: "group".into(),
            name: "service".into(),
            default_branch: "trunk".into(),
        }]);
        let app = build_router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/gitlab/events")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "eventId": "gitlab-event-1",
                            "projectPath": "group/service",
                            "objectKind": "note",
                            "prompt": "Please inspect this GitLab thread",
                            "sourceUrl": "https://gitlab.internal/group/service/-/merge_requests/1#note_1",
                            "user": {
                                "id": "42",
                                "login": "dev",
                                "name": "Dev User",
                                "email": "dev@example.test"
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let session_id = value["sessionId"].as_str().unwrap();
        let integration_event_id = value["integrationEventId"].as_str().unwrap();

        let session = state.database.session(session_id).unwrap().unwrap();
        assert_eq!(
            session.repo_provider,
            crate::config::ScmProviderKind::GitLab
        );
        assert_eq!(session.repo_owner, "group");
        assert_eq!(session.repo_name, "service");
        assert_eq!(session.base_branch, "trunk");
        assert_eq!(session.spawn_source, "gitlab");

        let event = state
            .database
            .integration_event(integration_event_id)
            .unwrap()
            .unwrap();
        assert_eq!(event.source, "gitlab");
        assert_eq!(event.external_id.as_deref(), Some("gitlab-event-1"));
        assert_eq!(event.session_id.as_deref(), Some(session_id));
        assert_eq!(event.status, "session_created");

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let messages = state.database.list_messages(session_id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "Please inspect this GitLab thread");
    }

    #[tokio::test]
    async fn gitlab_webhook_verifies_secret_and_creates_session() {
        let mut state = test_state_with_repos(vec![LocalRepo {
            provider: crate::config::ScmProviderKind::GitLab,
            owner: "platform".into(),
            name: "service".into(),
            default_branch: "main".into(),
        }]);
        state.config.gitlab_webhook_secret = Some("gitlab-secret".into());
        let app = build_router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/gitlab/webhook")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-gitlab-token", "wrong-secret")
                    .body(Body::from(
                        json!({
                            "object_kind": "note",
                            "project": { "path_with_namespace": "platform/service" },
                            "object_attributes": { "id": 111, "note": "@open-inspect ignored" }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/gitlab/webhook")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-gitlab-token", "gitlab-secret")
                    .header("x-gitlab-event", "Note Hook")
                    .header("x-gitlab-webhook-uuid", "gitlab-hook-1")
                    .body(Body::from(
                        json!({
                            "object_kind": "note",
                            "event_type": "note",
                            "user": {
                                "id": 42,
                                "username": "dev",
                                "name": "Dev User",
                                "email": "dev@example.test"
                            },
                            "project": {
                                "path_with_namespace": "platform/service",
                                "web_url": "https://gitlab.internal/platform/service"
                            },
                            "object_attributes": {
                                "id": 111,
                                "note": "@open-inspect please review this MR",
                                "url": "https://gitlab.internal/platform/service/-/merge_requests/7#note_111"
                            },
                            "merge_request": {
                                "iid": 7,
                                "source_branch": "feature/demo",
                                "last_commit": { "id": "abc123" }
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let session_id = value["sessionId"].as_str().unwrap();
        let event_id = value["integrationEventId"].as_str().unwrap();

        let session = state.database.session(session_id).unwrap().unwrap();
        assert_eq!(
            session.repo_provider,
            crate::config::ScmProviderKind::GitLab
        );
        assert_eq!(session.repo_owner, "platform");
        assert_eq!(session.repo_name, "service");
        assert_eq!(session.branch_name.as_deref(), Some("feature/demo"));
        assert_eq!(session.spawn_source, "gitlab");

        let event = state.database.integration_event(event_id).unwrap().unwrap();
        assert_eq!(event.external_id.as_deref(), Some("gitlab-hook-1"));
        assert_eq!(event.session_id.as_deref(), Some(session_id));
        assert_eq!(event.status, "session_created");

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let messages = state.database.list_messages(session_id).unwrap();
        assert_eq!(messages[0].content, "please review this MR");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/gitlab/webhook")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-gitlab-token", "gitlab-secret")
                    .header("x-gitlab-event", "Note Hook")
                    .header("x-gitlab-webhook-uuid", "gitlab-hook-1")
                    .body(Body::from(
                        json!({
                            "object_kind": "note",
                            "event_type": "note",
                            "project": { "path_with_namespace": "platform/service" },
                            "object_attributes": {
                                "id": 111,
                                "note": "@open-inspect please review this MR"
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["sessionId"], session_id);
        assert_eq!(value["integrationEventId"], event_id);
        assert_eq!(
            state
                .database
                .list_integration_events(Some("gitlab"), 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn gitlab_webhook_can_post_dummy_gitlab_callbacks() {
        let (base_url, captured, server) = serve_capture_app().await;
        let mut state = test_state_with_repos(vec![LocalRepo {
            provider: crate::config::ScmProviderKind::GitLab,
            owner: "platform".into(),
            name: "service".into(),
            default_branch: "main".into(),
        }]);
        state.config.gitlab_api_base_url = base_url;
        state.config.gitlab_callbacks_enabled = true;
        state
            .database
            .set_repo_secrets(
                state.secret_cipher.as_ref().unwrap(),
                &crate::config::ScmProviderKind::GitLab,
                "platform",
                "service",
                [("GITLAB_TOKEN".to_string(), "glpat_private".to_string())]
                    .into_iter()
                    .collect(),
            )
            .unwrap();
        let app = build_router(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/gitlab/webhook")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-gitlab-event", "Merge Request Hook")
                    .header("x-gitlab-webhook-uuid", "gitlab-callback-hook-1")
                    .body(Body::from(
                        json!({
                            "object_kind": "merge_request",
                            "user": { "id": 42, "username": "dev" },
                            "project": { "path_with_namespace": "platform/service" },
                            "object_attributes": {
                                "id": 222,
                                "iid": 7,
                                "title": "Callback smoke",
                                "source_branch": "feature/callbacks",
                                "last_commit": { "id": "abc123" }
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["callback"]["sent"], true);

        let requests = captured.lock().await;
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].private_token.as_deref(), Some("glpat_private"));
        assert!(
            requests[0]
                .path
                .contains("/projects/platform%2Fservice/merge_requests/7/notes")
        );
        assert!(requests[0].body.contains("Open-Inspect+started+session"));
        assert!(
            requests[1]
                .path
                .contains("/projects/platform%2Fservice/statuses/abc123")
        );
        assert!(requests[1].body.contains("state=pending"));
        drop(requests);
        server.abort();
    }

    #[tokio::test]
    async fn teams_integration_message_is_durable_and_creates_session() {
        let state = test_state();
        let app = build_router(state.clone());

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/teams/messages")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "eventId": "teams-event-1",
                            "teamId": "team-1",
                            "channelId": "channel-1",
                            "conversationId": "conversation-1",
                            "messageId": "message-1",
                            "repoProvider": "github",
                            "repoOwner": "acme",
                            "repoName": "api",
                            "prompt": "Please handle this Teams request",
                            "title": "Teams follow-up",
                            "user": {
                                "id": "aad-user-1",
                                "name": "Teams User",
                                "email": "teams@example.test"
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let session_id = value["sessionId"].as_str().unwrap();
        let integration_event_id = value["integrationEventId"].as_str().unwrap();

        let session = state.database.session(session_id).unwrap().unwrap();
        assert_eq!(
            session.repo_provider,
            crate::config::ScmProviderKind::GitHub
        );
        assert_eq!(session.spawn_source, "teams");
        assert_eq!(session.title.as_deref(), Some("Teams follow-up"));

        let event = state
            .database
            .integration_event(integration_event_id)
            .unwrap()
            .unwrap();
        assert_eq!(event.source, "teams");
        assert_eq!(event.external_id.as_deref(), Some("teams-event-1"));
        assert_eq!(event.session_id.as_deref(), Some(session_id));

        let response = build_router(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/integrations/events?source=teams")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["events"].as_array().unwrap().len(), 1);
        assert_eq!(value["events"][0]["source"], "teams");
    }

    #[tokio::test]
    async fn teams_activity_verifies_secret_and_creates_session() {
        let mut state = test_state();
        state.config.teams_activity_secret = Some("teams-secret".into());
        let app = build_router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/teams/activities")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer wrong-secret")
                    .body(Body::from(
                        json!({
                            "type": "message",
                            "text": "<at>Open-Inspect</at> /inspect ignored",
                            "channelData": { "openInspect": { "repo": "github:acme/api" } }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/teams/activities")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer teams-secret")
                    .body(Body::from(
                        json!({
                            "type": "message",
                            "id": "activity-1",
                            "serviceUrl": "https://smba.trafficmanager.net/amer/",
                            "conversation": { "id": "conversation-1" },
                            "from": {
                                "id": "aad-user-1",
                                "name": "Teams User",
                                "userPrincipalName": "teams@example.test"
                            },
                            "text": "<at>Open-Inspect</at> /inspect Handle this Teams request",
                            "channelData": {
                                "team": { "id": "team-1" },
                                "channel": { "id": "channel-1" },
                                "openInspect": { "repo": "github:acme/api" }
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let session_id = value["sessionId"].as_str().unwrap();
        let event_id = value["integrationEventId"].as_str().unwrap();

        let session = state.database.session(session_id).unwrap().unwrap();
        assert_eq!(session.spawn_source, "teams");
        let event = state.database.integration_event(event_id).unwrap().unwrap();
        assert_eq!(event.source, "teams");
        assert_eq!(event.external_id.as_deref(), Some("activity-1"));
        assert_eq!(event.session_id.as_deref(), Some(session_id));

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let messages = state.database.list_messages(session_id).unwrap();
        assert_eq!(messages[0].content, "Handle this Teams request");

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/teams/activities")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer teams-secret")
                    .body(Body::from(
                        json!({
                            "type": "message",
                            "id": "activity-1",
                            "text": "<at>Open-Inspect</at> /inspect Handle this Teams request",
                            "channelData": { "openInspect": { "repo": "github:acme/api" } }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["duplicate"], true);
        assert_eq!(value["sessionId"], session_id);
        assert_eq!(value["integrationEventId"], event_id);
        assert_eq!(
            state
                .database
                .list_integration_events(Some("teams"), 10)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn teams_activity_can_post_dummy_callback() {
        let (callback_url, captured, server) = serve_capture_app().await;
        let mut state = test_state();
        state.config.teams_callback_url = Some(callback_url);
        let app = build_router(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/integrations/teams/activities")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "type": "message",
                            "id": "activity-callback-1",
                            "serviceUrl": "https://smba.trafficmanager.net/amer/",
                            "conversation": { "id": "conversation-1" },
                            "replyToId": "activity-callback-1",
                            "from": { "id": "aad-user-1", "name": "Teams User" },
                            "text": "<at>Open Inspect</at> /inspect run callback smoke",
                            "channelData": {
                                "team": { "id": "team-1" },
                                "channel": { "id": "channel-1" },
                                "openInspect": { "repo": "github:acme/api" }
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["callback"]["sent"], true);

        let requests = captured.lock().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/");
        assert!(requests[0].body.contains("Open-Inspect started session"));
        assert!(requests[0].body.contains("conversation-1"));
        drop(requests);
        server.abort();
    }

    #[tokio::test]
    async fn session_lifecycle_routes_update_durable_state() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        let app = build_router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/sessions/{session_id}/title"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "userId": "user-1",
                            "title": " Updated title "
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["title"], "Updated title");
        assert_eq!(
            state.database.session(&session_id).unwrap().unwrap().title,
            Some("Updated title".to_string())
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/archive"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({ "userId": "user-1" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            state.database.session(&session_id).unwrap().unwrap().status,
            SessionStatus::Archived
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/unarchive"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({ "userId": "user-1" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            state.database.session(&session_id).unwrap().unwrap().status,
            SessionStatus::Active
        );

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/sessions/{session_id}/children"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["children"], json!([]));
    }

    #[tokio::test]
    async fn participant_routes_list_add_and_enforce_owner() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        let app = build_router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/sessions/{session_id}/participants"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["participants"].as_array().unwrap().len(), 1);
        assert_eq!(value["participants"][0]["role"], "owner");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/participants"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "requesterUserId": "user-1",
                            "userId": "viewer-1",
                            "role": "viewer",
                            "scmName": "Viewer One"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["participant"]["role"], "viewer");
        assert_eq!(value["participant"]["scmName"], "Viewer One");

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/participants"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "requesterUserId": "viewer-1",
                            "userId": "viewer-2",
                            "role": "viewer"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn participant_roles_gate_session_actions_and_tokens() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        let viewer_id = state
            .database
            .upsert_participant_with_role(
                &session_id,
                ParticipantInput {
                    user_id: "viewer-1".into(),
                    scm_user_id: None,
                    scm_login: Some("viewer".into()),
                    scm_name: Some("Viewer".into()),
                    scm_email: None,
                    avatar_url: None,
                },
                ParticipantRole::Viewer,
            )
            .unwrap();
        let app = build_router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/ws-token"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "userId": "viewer-1",
                            "scmLogin": "viewer",
                            "scmName": "Viewer"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["participantId"], viewer_id);
        assert!(value["token"].as_str().unwrap().len() > 10);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/ws-token"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({ "userId": "stranger" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/prompt"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "authorId": "viewer-1",
                            "content": "read-only users cannot prompt"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/sessions/{session_id}/title"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "userId": "viewer-1",
                            "title": "Viewer title"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn change_request_route_persists_github_pr_artifact_without_network() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        let app = build_router(state.clone());

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/pr"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "title": "Ship local control",
                            "body": "Local-only summary",
                            "headBranch": "open-inspect/session-1",
                            "baseBranch": "main",
                            "draft": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["changeRequest"]["provider"], "github");
        assert_eq!(value["artifact"]["type"], "pull_request");
        assert_eq!(
            value["artifact"]["url"],
            "https://github.internal/acme/api/compare/main...open-inspect%2Fsession-1?expand=1"
        );

        let artifacts = state.database.artifacts(&session_id).unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].artifact_type, "pull_request");
        let events = state.database.list_event_rows(&session_id, 10).unwrap();
        assert_eq!(events[0].event_type, "artifact");
    }

    #[tokio::test]
    async fn change_request_route_builds_gitlab_mr_artifact_without_network() {
        let database = Database::in_memory().unwrap();
        let state = AppState {
            config: Config {
                addr: "127.0.0.1:0".parse().unwrap(),
                database_path: ":memory:".into(),
                media_root: std::env::temp_dir()
                    .join(format!("open-inspect-media-test-{}", Uuid::new_v4())),
                control_plane_url: "http://127.0.0.1:8787".into(),
                secret_key: Some([9; 32]),
                sandbox_provider: crate::config::SandboxProviderKind::Mock,
                aw_gateway_url: None,
                aw_gateway_target: "open-inspect".into(),
                aw_gateway_token: None,
                github_web_base_url: "https://github.internal".into(),
                gitlab_web_base_url: "https://gitlab.internal".into(),
                gitlab_api_base_url: "https://gitlab.internal/api/v4".into(),
                gitlab_webhook_secret: None,
                gitlab_callbacks_enabled: false,
                teams_activity_secret: None,
                teams_callback_url: None,
                local_repos: vec![LocalRepo {
                    provider: crate::config::ScmProviderKind::GitLab,
                    owner: "group".into(),
                    name: "service".into(),
                    default_branch: "trunk".into(),
                }],
            },
            sessions: SessionManager::new(
                database.clone(),
                Arc::new(MockSandboxProvider),
                Some(SecretCipher::new([9; 32])),
            ),
            database,
            secret_cipher: Some(SecretCipher::new([9; 32])),
        };
        let participant_id = Uuid::new_v4().to_string();
        let session = state
            .database
            .create_session(NewSession {
                repo_provider: crate::config::ScmProviderKind::GitLab,
                repo_owner: "group".into(),
                repo_name: "service".into(),
                base_branch: "trunk".into(),
                branch: None,
                title: None,
                model: None,
                reasoning_effort: None,
                spawn_source: "user".into(),
                owner_participant_id: participant_id,
                user_id: "user-1".into(),
                scm_user_id: None,
                scm_login: Some("kevin".into()),
                scm_name: Some("Kevin".into()),
                scm_email: Some("kevin@example.test".into()),
                avatar_url: None,
            })
            .unwrap();
        let app = build_router(state.clone());

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{}/pr", session.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "title": "Implement GitLab",
                            "body": "MR body",
                            "headBranch": "open-inspect/session-2",
                            "draft": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["changeRequest"]["provider"], "gitlab");
        assert_eq!(value["artifact"]["type"], "merge_request");
        assert!(
            value["artifact"]["url"]
                .as_str()
                .unwrap()
                .starts_with("https://gitlab.internal/group/service/-/merge_requests/new?")
        );
    }

    #[tokio::test]
    async fn scm_credentials_route_returns_repo_scoped_provider_token() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        state
            .database
            .ensure_sandbox(&session_id, "sandbox-1", "sandbox-token")
            .unwrap();
        state
            .database
            .set_repo_secrets(
                state.secret_cipher.as_ref().unwrap(),
                &crate::config::ScmProviderKind::GitHub,
                "acme",
                "api",
                [("GITHUB_TOKEN".to_string(), "ghp_local".to_string())]
                    .into_iter()
                    .collect(),
            )
            .unwrap();
        let app = build_router(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/scm-credentials"))
                    .header(header::AUTHORIZATION, "Bearer sandbox-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["username"], "x-access-token");
        assert_eq!(value["password"], "ghp_local");
        assert!(value["expires_at_epoch_ms"].as_i64().unwrap() > crate::db::now_ms());
    }

    #[tokio::test]
    async fn openai_token_refresh_requires_configured_secret() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        state
            .database
            .ensure_sandbox(&session_id, "sandbox-1", "sandbox-token")
            .unwrap();
        let app = build_router(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/openai-token-refresh"))
                    .header(header::AUTHORIZATION, "Bearer sandbox-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"], "OPENAI_OAUTH_REFRESH_TOKEN not configured");
    }

    #[test]
    fn extract_openai_account_id_reads_supported_claims() {
        let direct = OpenAiTokenResponse {
            id_token: Some(make_jwt(json!({ "chatgpt_account_id": "acct_direct" }))),
            access_token: "invalid".into(),
            refresh_token: "refresh".into(),
            expires_in: Some(3600),
        };
        assert_eq!(
            extract_openai_account_id(&direct).as_deref(),
            Some("acct_direct")
        );

        let nested = OpenAiTokenResponse {
            id_token: None,
            access_token: make_jwt(json!({
                "https://api.openai.com/auth": { "chatgpt_account_id": "acct_nested" }
            })),
            refresh_token: "refresh".into(),
            expires_in: Some(3600),
        };
        assert_eq!(
            extract_openai_account_id(&nested).as_deref(),
            Some("acct_nested")
        );

        let organization = OpenAiTokenResponse {
            id_token: None,
            access_token: make_jwt(json!({ "organizations": [{ "id": "org_123" }] })),
            refresh_token: "refresh".into(),
            expires_in: Some(3600),
        };
        assert_eq!(
            extract_openai_account_id(&organization).as_deref(),
            Some("org_123")
        );
    }

    fn make_jwt(payload: Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        format!("{header}.{payload}.sig")
    }

    #[tokio::test]
    async fn scm_credentials_route_supports_gitlab_token_key() {
        let database = Database::in_memory().unwrap();
        let state = AppState {
            config: Config {
                addr: "127.0.0.1:0".parse().unwrap(),
                database_path: ":memory:".into(),
                media_root: std::env::temp_dir()
                    .join(format!("open-inspect-media-test-{}", Uuid::new_v4())),
                control_plane_url: "http://127.0.0.1:8787".into(),
                secret_key: Some([9; 32]),
                sandbox_provider: crate::config::SandboxProviderKind::Mock,
                aw_gateway_url: None,
                aw_gateway_target: "open-inspect".into(),
                aw_gateway_token: None,
                github_web_base_url: "https://github.internal".into(),
                gitlab_web_base_url: "https://gitlab.internal".into(),
                gitlab_api_base_url: "https://gitlab.internal/api/v4".into(),
                gitlab_webhook_secret: None,
                gitlab_callbacks_enabled: false,
                teams_activity_secret: None,
                teams_callback_url: None,
                local_repos: vec![LocalRepo {
                    provider: crate::config::ScmProviderKind::GitLab,
                    owner: "group".into(),
                    name: "service".into(),
                    default_branch: "trunk".into(),
                }],
            },
            sessions: SessionManager::new(
                database.clone(),
                Arc::new(MockSandboxProvider),
                Some(SecretCipher::new([9; 32])),
            ),
            database,
            secret_cipher: Some(SecretCipher::new([9; 32])),
        };
        let participant_id = Uuid::new_v4().to_string();
        let session = state
            .database
            .create_session(NewSession {
                repo_provider: crate::config::ScmProviderKind::GitLab,
                repo_owner: "group".into(),
                repo_name: "service".into(),
                base_branch: "trunk".into(),
                branch: None,
                title: None,
                model: None,
                reasoning_effort: None,
                spawn_source: "user".into(),
                owner_participant_id: participant_id,
                user_id: "user-1".into(),
                scm_user_id: None,
                scm_login: Some("kevin".into()),
                scm_name: Some("Kevin".into()),
                scm_email: Some("kevin@example.test".into()),
                avatar_url: None,
            })
            .unwrap();
        state
            .database
            .ensure_sandbox(&session.id, "sandbox-1", "sandbox-token")
            .unwrap();
        state
            .database
            .set_repo_secrets(
                state.secret_cipher.as_ref().unwrap(),
                &crate::config::ScmProviderKind::GitLab,
                "group",
                "service",
                [("GITLAB_TOKEN".to_string(), "glpat_local".to_string())]
                    .into_iter()
                    .collect(),
            )
            .unwrap();
        let app = build_router(state);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{}/scm-credentials", session.id))
                    .header(header::AUTHORIZATION, "Bearer sandbox-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["username"], "oauth2");
        assert_eq!(value["password"], "glpat_local");
    }

    #[tokio::test]
    async fn secrets_routes_store_only_keys_in_responses() {
        let state = test_state();
        let app = build_router(state.clone());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/secrets")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "secrets": {
                                "anthropic_api_key": "secret-global"
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["keys"], json!(["ANTHROPIC_API_KEY"]));
        assert!(!value.to_string().contains("secret-global"));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/secrets")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["secrets"], json!(["ANTHROPIC_API_KEY"]));
    }

    #[tokio::test]
    async fn repo_secret_routes_include_global_keys_without_values() {
        let app = build_router(test_state());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/secrets")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "secrets": {
                                "GLOBAL_TOKEN": "global-secret"
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/repos/github/acme/api/secrets")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "secrets": {
                                "REPO_TOKEN": "repo-secret"
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/repos/github/acme/api/secrets")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["secrets"], json!(["REPO_TOKEN"]));
        assert_eq!(value["globalSecrets"], json!(["GLOBAL_TOKEN"]));
        assert!(!value.to_string().contains("repo-secret"));
        assert!(!value.to_string().contains("global-secret"));
    }

    #[tokio::test]
    async fn sandbox_can_upload_and_fetch_media_artifacts() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        state
            .database
            .ensure_sandbox(&session_id, "sandbox-1", "secret")
            .unwrap();
        let app = build_router(state.clone());

        let boundary = "BOUNDARY";
        let mut body = Vec::new();
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"artifactType\"\r\n\r\nscreenshot\r\n",
        );
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"viewport\"\r\n\r\n{\"width\":1280,\"height\":720}\r\n",
        );
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"file\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\n",
        );
        body.extend_from_slice(b"png-bytes");
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/sessions/{session_id}/media"))
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let uploaded: Value = serde_json::from_slice(&body).unwrap();
        let artifact_id = uploaded["artifactId"].as_str().unwrap();
        assert!(
            uploaded["objectKey"]
                .as_str()
                .unwrap()
                .ends_with(&format!("{artifact_id}.png"))
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/sessions/{session_id}/media/{artifact_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(&body[..], b"png-bytes");

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/sessions/{session_id}/media/{artifact_id}"))
                    .header(header::RANGE, "bytes=0-2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(&body[..], b"png");

        let artifacts = state.database.artifacts(&session_id).unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].artifact_type, "screenshot");
        assert_eq!(
            artifacts[0]
                .metadata
                .as_ref()
                .unwrap()
                .pointer("/viewport/width"),
            Some(&json!(1280))
        );
        let events = state.database.list_event_rows(&session_id, 10).unwrap();
        assert_eq!(events[0].event_type, "artifact");
    }

    #[tokio::test]
    async fn browser_websocket_subscribes_with_replay() {
        let state = test_state();
        let (session_id, participant_id) = create_test_session(&state.database);
        let token = state
            .database
            .create_ws_token(&session_id, &participant_id)
            .unwrap();
        let app = build_router(state);
        let (base_url, server) = serve_live_app(app).await;

        let (mut ws, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token,
                "clientId": "client-1"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let first = ws.next().await.unwrap().unwrap();
        let TungsteniteMessage::Text(text) = first else {
            panic!("expected subscribed text frame");
        };
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(payload["type"], "subscribed");
        assert_eq!(payload["sessionId"], session_id);
        assert_eq!(payload["replay"]["events"].as_array().unwrap().len(), 0);

        server.abort();
    }

    #[tokio::test]
    async fn browser_websocket_broadcasts_presence_updates() {
        let state = test_state();
        let (session_id, participant_id) = create_test_session(&state.database);
        let token_1 = state
            .database
            .create_ws_token(&session_id, &participant_id)
            .unwrap();
        let participant_2 = state
            .database
            .upsert_participant(
                &session_id,
                ParticipantInput {
                    user_id: "user-2".into(),
                    scm_user_id: None,
                    scm_login: Some("second".into()),
                    scm_name: Some("Second User".into()),
                    scm_email: None,
                    avatar_url: None,
                },
            )
            .unwrap();
        let token_2 = state
            .database
            .create_ws_token(&session_id, &participant_2)
            .unwrap();
        let app = build_router(state);
        let (base_url, server) = serve_live_app(app).await;

        let (mut ws_1, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws_1.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token_1,
                "clientId": "client-1"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws_1).await["type"], "subscribed");
        let sync = next_ws_json(&mut ws_1).await;
        assert_eq!(sync["type"], "presence_sync");
        assert_eq!(sync["participants"].as_array().unwrap().len(), 1);

        let (mut ws_2, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws_2.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token_2,
                "clientId": "client-2"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws_2).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws_2).await["type"], "presence_sync");

        let update = next_ws_json(&mut ws_1).await;
        assert_eq!(update["type"], "presence_update");
        assert_eq!(update["participants"].as_array().unwrap().len(), 2);

        ws_2.close(None).await.unwrap();
        let update = next_ws_json(&mut ws_1).await;
        assert_eq!(update["type"], "presence_leave");
        assert_eq!(update["userId"], "user-2");

        server.abort();
    }

    #[tokio::test]
    async fn browser_websocket_keeps_presence_when_duplicate_tab_closes() {
        let state = test_state();
        let (session_id, participant_id) = create_test_session(&state.database);
        let token_1 = state
            .database
            .create_ws_token(&session_id, &participant_id)
            .unwrap();
        let token_2 = state
            .database
            .create_ws_token(&session_id, &participant_id)
            .unwrap();
        let app = build_router(state);
        let (base_url, server) = serve_live_app(app).await;

        let (mut ws_1, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws_1.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token_1,
                "clientId": "client-1"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws_1).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws_1).await["type"], "presence_sync");

        let (mut ws_2, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws_2.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token_2,
                "clientId": "client-2"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws_2).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws_2).await["type"], "presence_sync");

        let update = next_ws_json(&mut ws_1).await;
        assert_eq!(update["type"], "presence_update");
        assert_eq!(update["participants"].as_array().unwrap().len(), 1);

        ws_2.close(None).await.unwrap();
        let update = next_ws_json(&mut ws_1).await;
        assert_eq!(update["type"], "presence_update");
        assert_eq!(update["participants"].as_array().unwrap().len(), 1);

        server.abort();
    }

    #[tokio::test]
    async fn browser_websocket_broadcasts_presence_status_changes() {
        let state = test_state();
        let (session_id, participant_id) = create_test_session(&state.database);
        let token_1 = state
            .database
            .create_ws_token(&session_id, &participant_id)
            .unwrap();
        let participant_2 = state
            .database
            .upsert_participant(
                &session_id,
                ParticipantInput {
                    user_id: "user-2".into(),
                    scm_user_id: None,
                    scm_login: Some("second".into()),
                    scm_name: Some("Second User".into()),
                    scm_email: None,
                    avatar_url: None,
                },
            )
            .unwrap();
        let token_2 = state
            .database
            .create_ws_token(&session_id, &participant_2)
            .unwrap();
        let app = build_router(state);
        let (base_url, server) = serve_live_app(app).await;

        let (mut ws_1, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws_1.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token_1,
                "clientId": "client-1"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws_1).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws_1).await["type"], "presence_sync");

        let (mut ws_2, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws_2.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token_2,
                "clientId": "client-2"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws_2).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws_2).await["type"], "presence_sync");
        assert_eq!(next_ws_json(&mut ws_1).await["type"], "presence_update");

        ws_2.send(TungsteniteMessage::Text(
            json!({
                "type": "presence",
                "status": "idle"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let update = next_ws_json(&mut ws_1).await;
        assert_eq!(update["type"], "presence_update");
        let participants = update["participants"].as_array().unwrap();
        let second = participants
            .iter()
            .find(|participant| participant["userId"] == "user-2")
            .unwrap();
        assert_eq!(second["status"], "idle");

        server.abort();
    }

    #[tokio::test]
    async fn browser_typing_warms_sandbox() {
        let state = test_state();
        let (session_id, participant_id) = create_test_session(&state.database);
        let token = state
            .database
            .create_ws_token(&session_id, &participant_id)
            .unwrap();
        let app = build_router(state);
        let (base_url, server) = serve_live_app(app).await;

        let (mut ws, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token,
                "clientId": "client-1"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws).await["type"], "presence_sync");

        ws.send(TungsteniteMessage::Text(
            json!({ "type": "typing" }).to_string().into(),
        ))
        .await
        .unwrap();

        assert_eq!(next_ws_json(&mut ws).await["type"], "sandbox_warming");

        server.abort();
    }

    #[tokio::test]
    async fn browser_viewer_can_subscribe_but_not_prompt() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        let viewer_id = state
            .database
            .upsert_participant_with_role(
                &session_id,
                ParticipantInput {
                    user_id: "viewer-1".into(),
                    scm_user_id: None,
                    scm_login: Some("viewer".into()),
                    scm_name: Some("Viewer".into()),
                    scm_email: None,
                    avatar_url: None,
                },
                ParticipantRole::Viewer,
            )
            .unwrap();
        let token = state
            .database
            .create_ws_token(&session_id, &viewer_id)
            .unwrap();
        let app = build_router(state);
        let (base_url, server) = serve_live_app(app).await;

        let (mut ws, _) = connect_async(format!("{base_url}/sessions/{session_id}/ws"))
            .await
            .unwrap();
        ws.send(TungsteniteMessage::Text(
            json!({
                "type": "subscribe",
                "token": token,
                "clientId": "viewer-client"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws).await["type"], "subscribed");
        assert_eq!(next_ws_json(&mut ws).await["type"], "presence_sync");

        ws.send(TungsteniteMessage::Text(
            json!({
                "type": "prompt",
                "content": "try to write"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let error = next_ws_json(&mut ws).await;
        assert_eq!(error["type"], "error");
        assert_eq!(error["code"], "forbidden");

        server.abort();
    }

    #[tokio::test]
    async fn sandbox_websocket_persists_events_and_acks_critical_messages() {
        let state = test_state();
        let (session_id, _) = create_test_session(&state.database);
        state
            .database
            .ensure_sandbox(&session_id, "sandbox-1", "secret")
            .unwrap();
        let app = build_router(state.clone());
        let (base_url, server) = serve_live_app(app).await;

        let mut request = format!("{base_url}/sessions/{session_id}/ws?type=sandbox")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", "Bearer secret".parse().unwrap());
        request
            .headers_mut()
            .insert("x-sandbox-id", "sandbox-1".parse().unwrap());

        let (mut ws, _) = connect_async(request).await.unwrap();
        ws.send(TungsteniteMessage::Text(
            json!({
                "type": "execution_complete",
                "messageId": "message-1",
                "success": true,
                "ackId": "ack-1"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let first = ws.next().await.unwrap().unwrap();
        let TungsteniteMessage::Text(text) = first else {
            panic!("expected ack text frame");
        };
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(payload, json!({ "type": "ack", "ackId": "ack-1" }));

        let events = state.database.list_event_rows(&session_id, 10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "execution_complete");

        server.abort();
    }
}
