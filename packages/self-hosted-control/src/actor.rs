use std::{collections::HashMap, sync::Arc};

use serde_json::{Value, json};
use tokio::sync::{RwLock, broadcast, mpsc, oneshot};
use uuid::Uuid;

use crate::{
    db::{
        Database, NewMessage, PendingMessage, extract_event_type, extract_execution_complete,
        extract_message_id, user_message_event,
    },
    models::{ParticipantPresence, SandboxStatus, ServerMessage},
    sandbox::{CreateSandboxConfig, SandboxProvider},
    secrets::SecretCipher,
};

const BROADCAST_BUFFER: usize = 1024;

#[derive(Clone)]
pub struct SessionManager {
    database: Database,
    sandbox_provider: Arc<dyn SandboxProvider>,
    secret_cipher: Option<SecretCipher>,
    actors: Arc<RwLock<HashMap<String, SessionActorHandle>>>,
}

impl SessionManager {
    pub fn new(
        database: Database,
        sandbox_provider: Arc<dyn SandboxProvider>,
        secret_cipher: Option<SecretCipher>,
    ) -> Self {
        Self {
            database,
            sandbox_provider,
            secret_cipher,
            actors: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn actor(&self, session_id: &str, control_plane_url: &str) -> SessionActorHandle {
        if let Some(handle) = self.actors.read().await.get(session_id).cloned() {
            return handle;
        }

        let mut actors = self.actors.write().await;
        if let Some(handle) = actors.get(session_id).cloned() {
            return handle;
        }

        let (tx, rx) = mpsc::channel(128);
        let (broadcast_tx, _) = broadcast::channel(BROADCAST_BUFFER);
        let handle = SessionActorHandle {
            tx,
            broadcast_tx: broadcast_tx.clone(),
        };
        let actor = SessionActor {
            session_id: session_id.to_string(),
            control_plane_url: control_plane_url.to_string(),
            database: self.database.clone(),
            sandbox_provider: self.sandbox_provider.clone(),
            secret_cipher: self.secret_cipher.clone(),
            rx,
            broadcast_tx,
            sandbox_tx: None,
            active_participants: HashMap::new(),
        };
        tokio::spawn(actor.run());
        actors.insert(session_id.to_string(), handle.clone());
        handle
    }
}

#[derive(Clone)]
pub struct SessionActorHandle {
    tx: mpsc::Sender<ActorCommand>,
    broadcast_tx: broadcast::Sender<ServerMessage>,
}

impl SessionActorHandle {
    pub fn subscribe(&self) -> broadcast::Receiver<ServerMessage> {
        self.broadcast_tx.subscribe()
    }

    pub async fn enqueue_prompt(
        &self,
        content: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
        author: ParticipantPresence,
        attachments: Option<Value>,
    ) -> anyhow::Result<()> {
        self.tx
            .send(ActorCommand::Prompt {
                content,
                model,
                reasoning_effort,
                author,
                attachments,
            })
            .await?;
        Ok(())
    }

    pub async fn set_sandbox_sender(
        &self,
        sandbox_tx: mpsc::UnboundedSender<String>,
    ) -> anyhow::Result<()> {
        self.tx
            .send(ActorCommand::SandboxConnected { sandbox_tx })
            .await?;
        Ok(())
    }

    pub async fn sandbox_disconnected(&self) -> anyhow::Result<()> {
        self.tx.send(ActorCommand::SandboxDisconnected).await?;
        Ok(())
    }

    pub async fn ingest_sandbox_event(&self, event: Value) -> anyhow::Result<()> {
        self.tx.send(ActorCommand::SandboxEvent { event }).await?;
        Ok(())
    }

    pub async fn stop(&self) -> anyhow::Result<()> {
        self.tx.send(ActorCommand::Stop).await?;
        Ok(())
    }

    pub async fn participant_connected(
        &self,
        participant: ParticipantPresence,
    ) -> anyhow::Result<Vec<ParticipantPresence>> {
        let (reply, receiver) = oneshot::channel();
        self.tx
            .send(ActorCommand::ParticipantConnected { participant, reply })
            .await?;
        receiver.await.map_err(Into::into)
    }

    pub async fn participant_disconnected(&self, participant_id: String) -> anyhow::Result<()> {
        self.tx
            .send(ActorCommand::ParticipantDisconnected { participant_id })
            .await?;
        Ok(())
    }

    pub async fn participant_presence(
        &self,
        participant_id: String,
        status: String,
    ) -> anyhow::Result<()> {
        self.tx
            .send(ActorCommand::ParticipantPresence {
                participant_id,
                status,
            })
            .await?;
        Ok(())
    }

    pub async fn typing(&self) -> anyhow::Result<()> {
        self.tx.send(ActorCommand::Typing).await?;
        Ok(())
    }
}

enum ActorCommand {
    Prompt {
        content: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
        author: ParticipantPresence,
        attachments: Option<Value>,
    },
    SandboxConnected {
        sandbox_tx: mpsc::UnboundedSender<String>,
    },
    SandboxDisconnected,
    SandboxEvent {
        event: Value,
    },
    ParticipantConnected {
        participant: ParticipantPresence,
        reply: oneshot::Sender<Vec<ParticipantPresence>>,
    },
    ParticipantDisconnected {
        participant_id: String,
    },
    ParticipantPresence {
        participant_id: String,
        status: String,
    },
    Typing,
    Stop,
}

#[derive(Clone)]
struct ActiveParticipant {
    participant: ParticipantPresence,
    connection_count: usize,
}

struct SessionActor {
    session_id: String,
    control_plane_url: String,
    database: Database,
    sandbox_provider: Arc<dyn SandboxProvider>,
    secret_cipher: Option<SecretCipher>,
    rx: mpsc::Receiver<ActorCommand>,
    broadcast_tx: broadcast::Sender<ServerMessage>,
    sandbox_tx: Option<mpsc::UnboundedSender<String>>,
    active_participants: HashMap<String, ActiveParticipant>,
}

impl SessionActor {
    async fn run(mut self) {
        while let Some(command) = self.rx.recv().await {
            let result = match command {
                ActorCommand::Prompt {
                    content,
                    model,
                    reasoning_effort,
                    author,
                    attachments,
                } => {
                    self.handle_prompt(content, model, reasoning_effort, author, attachments)
                        .await
                }
                ActorCommand::SandboxConnected { sandbox_tx } => {
                    self.sandbox_tx = Some(sandbox_tx);
                    let status_result = self.database.set_sandbox_status(
                        &self.session_id,
                        SandboxStatus::Ready,
                        None,
                        None,
                    );
                    match status_result {
                        Ok(()) => {
                            self.broadcast(ServerMessage::SandboxStatus {
                                status: SandboxStatus::Ready,
                            });
                            self.flush_pending_messages().await
                        }
                        Err(error) => Err(error),
                    }
                }
                ActorCommand::SandboxDisconnected => {
                    self.sandbox_tx = None;
                    self.database.set_sandbox_status(
                        &self.session_id,
                        SandboxStatus::Stopped,
                        None,
                        None,
                    )
                }
                ActorCommand::SandboxEvent { event } => self.handle_sandbox_event(event).await,
                ActorCommand::ParticipantConnected { participant, reply } => {
                    let participants = self.handle_participant_connected(participant);
                    let _ = reply.send(participants);
                    Ok(())
                }
                ActorCommand::ParticipantDisconnected { participant_id } => {
                    self.handle_participant_disconnected(&participant_id);
                    Ok(())
                }
                ActorCommand::ParticipantPresence {
                    participant_id,
                    status,
                } => {
                    self.handle_participant_presence(&participant_id, status);
                    Ok(())
                }
                ActorCommand::Typing => self.handle_typing().await,
                ActorCommand::Stop => self.send_to_sandbox(json!({ "type": "stop" })).await,
            };

            if let Err(error) = result {
                tracing::error!(
                    session_id = %self.session_id,
                    error = %error,
                    "session actor command failed"
                );
                self.broadcast(ServerMessage::Error {
                    code: "actor_error".to_string(),
                    message: error.to_string(),
                });
            }
        }
    }

    async fn handle_prompt(
        &mut self,
        content: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
        author: ParticipantPresence,
        attachments: Option<Value>,
    ) -> anyhow::Result<()> {
        let message = self.database.create_message(NewMessage {
            session_id: self.session_id.clone(),
            author_id: author.participant_id.clone(),
            content: content.clone(),
            source: "web".to_string(),
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
            attachments,
        })?;

        let event = self.database.append_event(
            &self.session_id,
            "user_message",
            user_message_event(&message.id, &content, &author),
            Some(message.id.clone()),
        )?;

        self.broadcast(ServerMessage::PromptQueued {
            message_id: message.id.clone(),
            position: 0,
        });
        self.broadcast(ServerMessage::SandboxEvent { event });
        self.broadcast(ServerMessage::ProcessingStatus {
            is_processing: true,
        });

        self.ensure_sandbox().await?;
        self.flush_pending_messages().await
    }

    async fn ensure_sandbox(&mut self) -> anyhow::Result<()> {
        if self.sandbox_tx.is_some() {
            return Ok(());
        }

        if let Some(sandbox) = self.database.sandbox(&self.session_id)? {
            match sandbox.status {
                SandboxStatus::Failed | SandboxStatus::Stale | SandboxStatus::Stopped => {}
                _ => return Ok(()),
            }
        }

        let session = self
            .database
            .session(&self.session_id)?
            .ok_or_else(|| anyhow::anyhow!("session disappeared: {}", self.session_id))?;
        let session_state = self
            .database
            .session_state(&self.session_id)?
            .ok_or_else(|| anyhow::anyhow!("session state disappeared: {}", self.session_id))?;
        let sandbox_id = format!("local-{}", Uuid::new_v4());
        let sandbox_auth_token = Uuid::new_v4().to_string();

        self.database
            .ensure_sandbox(&self.session_id, &sandbox_id, &sandbox_auth_token)?;
        self.broadcast(ServerMessage::SandboxStatus {
            status: SandboxStatus::Spawning,
        });
        let user_env_vars = self
            .secret_cipher
            .as_ref()
            .map(|cipher| {
                self.database.resolve_secrets_for_repo(
                    cipher,
                    &session.repo_provider,
                    &session.repo_owner,
                    &session.repo_name,
                )
            })
            .transpose()?
            .unwrap_or_default();

        let config = CreateSandboxConfig {
            session_id: self.session_id.clone(),
            sandbox_id: sandbox_id.clone(),
            repo_provider: session.repo_provider.to_string(),
            repo_owner: session.repo_owner.clone(),
            repo_name: session.repo_name.clone(),
            control_plane_url: self.control_plane_url.clone(),
            sandbox_auth_token,
            provider: session_state
                .model
                .as_deref()
                .and_then(|model| {
                    model
                        .split_once('/')
                        .map(|(provider, _)| provider.to_string())
                })
                .unwrap_or_else(|| "anthropic".to_string()),
            model: session_state
                .model
                .clone()
                .unwrap_or_else(|| "anthropic/claude-haiku-4-5".to_string()),
            branch: session.branch_name,
            user_env_vars,
        };
        let request = config.redacted_for_audit();
        let result = self.sandbox_provider.create_sandbox(config).await;

        match result {
            Ok(created) => {
                self.database.record_provider_operation(
                    &self.session_id,
                    self.sandbox_provider.name(),
                    "create_sandbox",
                    request,
                    Some(serde_json::to_value(&created)?),
                    "completed",
                )?;
                self.database.set_sandbox_status(
                    &self.session_id,
                    SandboxStatus::try_from(created.status.as_str())
                        .unwrap_or(SandboxStatus::Spawning),
                    created.provider_object_id.as_deref(),
                    None,
                )?;
                self.broadcast(ServerMessage::SandboxStatus {
                    status: SandboxStatus::try_from(created.status.as_str())
                        .unwrap_or(SandboxStatus::Spawning),
                });
                Ok(())
            }
            Err(error) => {
                self.database.record_provider_operation(
                    &self.session_id,
                    self.sandbox_provider.name(),
                    "create_sandbox",
                    request,
                    Some(json!({ "error": error.to_string() })),
                    "failed",
                )?;
                self.database.set_sandbox_status(
                    &self.session_id,
                    SandboxStatus::Failed,
                    None,
                    Some(&error.to_string()),
                )?;
                self.broadcast(ServerMessage::SandboxError {
                    error: error.to_string(),
                });
                Err(error)
            }
        }
    }

    async fn flush_pending_messages(&mut self) -> anyhow::Result<()> {
        let Some(_) = self.sandbox_tx else {
            return Ok(());
        };

        for pending in self.database.pending_messages(&self.session_id)? {
            self.dispatch_prompt(pending).await?;
        }
        Ok(())
    }

    async fn dispatch_prompt(&mut self, pending: PendingMessage) -> anyhow::Result<()> {
        self.database
            .mark_message_processing(&self.session_id, &pending.id)?;
        let command = json!({
            "type": "prompt",
            "messageId": pending.id,
            "content": pending.content,
            "model": pending.model,
            "reasoningEffort": pending.reasoning_effort,
            "author": {
                "userId": pending.user_id.unwrap_or(pending.author_id),
                "scmName": pending.scm_name,
                "scmEmail": pending.scm_email,
            },
        });
        self.send_to_sandbox(command).await
    }

    async fn handle_sandbox_event(&mut self, event: Value) -> anyhow::Result<()> {
        let event_type = extract_event_type(&event)?;
        let message_id = extract_message_id(&event);
        let persisted = self.database.append_event(
            &self.session_id,
            &event_type,
            event.clone(),
            message_id.clone(),
        )?;

        if let Some((message_id, success, error)) = extract_execution_complete(&event) {
            self.database.complete_message(
                &self.session_id,
                &message_id,
                success,
                error.as_deref(),
            )?;
            self.broadcast(ServerMessage::ProcessingStatus {
                is_processing: false,
            });
        }

        if event_type == "ready" {
            self.database
                .set_sandbox_status(&self.session_id, SandboxStatus::Ready, None, None)?;
            self.broadcast(ServerMessage::SandboxReady);
        }

        self.broadcast(ServerMessage::SandboxEvent { event: persisted });
        Ok(())
    }

    async fn send_to_sandbox(&mut self, command: Value) -> anyhow::Result<()> {
        let Some(sender) = &self.sandbox_tx else {
            return Ok(());
        };
        sender.send(command.to_string())?;
        Ok(())
    }

    fn handle_participant_connected(
        &mut self,
        participant: ParticipantPresence,
    ) -> Vec<ParticipantPresence> {
        let entry = self
            .active_participants
            .entry(participant.participant_id.clone())
            .or_insert_with(|| ActiveParticipant {
                participant: participant.clone(),
                connection_count: 0,
            });
        entry.participant = participant;
        entry.connection_count += 1;
        let participants = self.active_presence();
        self.broadcast(ServerMessage::PresenceUpdate {
            participants: participants.clone(),
        });
        participants
    }

    fn handle_participant_disconnected(&mut self, participant_id: &str) {
        let Some(entry) = self.active_participants.get_mut(participant_id) else {
            return;
        };
        entry.connection_count = entry.connection_count.saturating_sub(1);
        if entry.connection_count == 0 {
            let removed = self.active_participants.remove(participant_id);
            if let Some(removed) = removed {
                self.broadcast(ServerMessage::PresenceLeave {
                    user_id: removed.participant.user_id,
                });
            }
            return;
        }
        self.broadcast(ServerMessage::PresenceUpdate {
            participants: self.active_presence(),
        });
    }

    fn handle_participant_presence(&mut self, participant_id: &str, status: String) {
        let Some(entry) = self.active_participants.get_mut(participant_id) else {
            return;
        };
        entry.participant.status = normalize_presence_status(&status).to_string();
        entry.participant.last_seen = crate::db::now_ms();
        self.broadcast(ServerMessage::PresenceUpdate {
            participants: self.active_presence(),
        });
    }

    async fn handle_typing(&mut self) -> anyhow::Result<()> {
        if self.sandbox_tx.is_some() || self.sandbox_is_starting()? {
            return Ok(());
        }
        self.broadcast(ServerMessage::SandboxWarming);
        self.ensure_sandbox().await
    }

    fn sandbox_is_starting(&self) -> anyhow::Result<bool> {
        Ok(self
            .database
            .sandbox(&self.session_id)?
            .map(|sandbox| {
                !matches!(
                    sandbox.status,
                    SandboxStatus::Failed | SandboxStatus::Stale | SandboxStatus::Stopped
                )
            })
            .unwrap_or(false))
    }

    fn active_presence(&self) -> Vec<ParticipantPresence> {
        let mut participants = self
            .active_participants
            .values()
            .map(|entry| entry.participant.clone())
            .collect::<Vec<_>>();
        participants.sort_by(|left, right| {
            left.last_seen
                .cmp(&right.last_seen)
                .then_with(|| left.participant_id.cmp(&right.participant_id))
        });
        participants
    }

    fn broadcast(&self, message: ServerMessage) {
        let _ = self.broadcast_tx.send(message);
    }
}

fn normalize_presence_status(status: &str) -> &str {
    match status {
        "active" | "idle" | "away" => status,
        _ => "active",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::SecretCipher;
    use crate::{
        db::NewSession,
        sandbox::{CreateSandboxConfig, CreateSandboxResult},
    };
    use async_trait::async_trait;
    use std::{
        collections::BTreeMap,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct CountingProvider {
        calls: AtomicUsize,
        last_env: Mutex<Option<BTreeMap<String, String>>>,
    }

    #[async_trait]
    impl SandboxProvider for CountingProvider {
        fn name(&self) -> &'static str {
            "counting"
        }

        async fn create_sandbox(
            &self,
            config: CreateSandboxConfig,
        ) -> anyhow::Result<CreateSandboxResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.last_env.lock().unwrap() = Some(config.user_env_vars);
            Ok(CreateSandboxResult {
                sandbox_id: config.sandbox_id,
                provider_object_id: Some("provider-1".into()),
                status: "ready".into(),
                code_server_url: None,
                code_server_password: None,
                ttyd_url: None,
                tunnel_urls: None,
            })
        }
    }

    #[tokio::test]
    async fn prompt_is_persisted_and_dispatched_when_sandbox_connects() {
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
                scm_name: Some("Alice".into()),
                scm_email: Some("alice@example.test".into()),
                avatar_url: None,
            })
            .unwrap();
        let provider = Arc::new(CountingProvider {
            calls: AtomicUsize::new(0),
            last_env: Mutex::new(None),
        });
        let manager = SessionManager::new(db.clone(), provider.clone(), None);
        let handle = manager.actor(&session.id, "http://127.0.0.1:8787").await;
        let participant = db.participant_presence(&participant_id).unwrap().unwrap();
        handle
            .enqueue_prompt("fix it".into(), None, None, participant, None)
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert_eq!(db.list_messages(&session.id).unwrap().len(), 1);

        let (sandbox_tx, mut sandbox_rx) = mpsc::unbounded_channel();
        handle.set_sandbox_sender(sandbox_tx).await.unwrap();
        let outbound = tokio::time::timeout(std::time::Duration::from_secs(1), sandbox_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(outbound.contains("\"type\":\"prompt\""));
    }

    #[tokio::test]
    async fn prompt_after_stale_sandbox_spawns_replacement() {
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
                scm_name: Some("Alice".into()),
                scm_email: Some("alice@example.test".into()),
                avatar_url: None,
            })
            .unwrap();
        db.ensure_sandbox(&session.id, "old-sandbox", "old-token")
            .unwrap();
        db.set_sandbox_status(&session.id, SandboxStatus::Stale, None, None)
            .unwrap();

        let provider = Arc::new(CountingProvider {
            calls: AtomicUsize::new(0),
            last_env: Mutex::new(None),
        });
        let manager = SessionManager::new(db.clone(), provider.clone(), None);
        let handle = manager.actor(&session.id, "http://127.0.0.1:8787").await;
        let participant = db.participant_presence(&participant_id).unwrap().unwrap();
        handle
            .enqueue_prompt("recover".into(), None, None, participant, None)
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        let sandbox = db.sandbox(&session.id).unwrap().unwrap();
        assert_ne!(sandbox.sandbox_id, "old-sandbox");
        assert_eq!(sandbox.status, SandboxStatus::Ready);
    }

    #[tokio::test]
    async fn prompt_injects_resolved_secrets_into_sandbox_config() {
        let db = Database::in_memory().unwrap();
        let cipher = SecretCipher::new([3; 32]);
        let mut global = BTreeMap::new();
        global.insert("ANTHROPIC_API_KEY".to_string(), "global-value".to_string());
        global.insert("SHARED_TOKEN".to_string(), "global-shared".to_string());
        db.set_global_secrets(&cipher, global).unwrap();
        let mut repo = BTreeMap::new();
        repo.insert("SHARED_TOKEN".to_string(), "repo-shared".to_string());
        db.set_repo_secrets(
            &cipher,
            &crate::config::ScmProviderKind::GitHub,
            "acme",
            "api",
            repo,
        )
        .unwrap();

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
                scm_name: Some("Alice".into()),
                scm_email: Some("alice@example.test".into()),
                avatar_url: None,
            })
            .unwrap();
        let provider = Arc::new(CountingProvider {
            calls: AtomicUsize::new(0),
            last_env: Mutex::new(None),
        });
        let manager = SessionManager::new(db.clone(), provider.clone(), Some(cipher));
        let handle = manager.actor(&session.id, "http://127.0.0.1:8787").await;
        let participant = db.participant_presence(&participant_id).unwrap().unwrap();
        handle
            .enqueue_prompt("use secrets".into(), None, None, participant, None)
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let env = provider.last_env.lock().unwrap().clone().unwrap();
        assert_eq!(
            env.get("ANTHROPIC_API_KEY"),
            Some(&"global-value".to_string())
        );
        assert_eq!(env.get("SHARED_TOKEN"), Some(&"repo-shared".to_string()));
    }
}
