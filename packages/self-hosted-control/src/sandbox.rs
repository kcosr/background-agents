use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandboxConfig {
    pub session_id: String,
    pub sandbox_id: String,
    pub repo_provider: String,
    pub repo_owner: String,
    pub repo_name: String,
    pub control_plane_url: String,
    pub sandbox_auth_token: String,
    pub provider: String,
    pub model: String,
    pub branch: Option<String>,
    pub user_env_vars: BTreeMap<String, String>,
}

impl CreateSandboxConfig {
    pub fn redacted_for_audit(&self) -> Value {
        json!({
            "sessionId": self.session_id,
            "sandboxId": self.sandbox_id,
            "repoProvider": self.repo_provider,
            "repoOwner": self.repo_owner,
            "repoName": self.repo_name,
            "controlPlaneUrl": self.control_plane_url,
            "provider": self.provider,
            "model": self.model,
            "branch": self.branch,
            "userEnvKeys": self.user_env_vars.keys().cloned().collect::<Vec<_>>(),
            "userEnvCount": self.user_env_vars.len(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CreateSandboxResult {
    pub sandbox_id: String,
    pub provider_object_id: Option<String>,
    pub status: String,
    pub code_server_url: Option<String>,
    pub code_server_password: Option<String>,
    pub ttyd_url: Option<String>,
    pub tunnel_urls: Option<Value>,
}

#[async_trait]
pub trait SandboxProvider: Send + Sync {
    fn name(&self) -> &'static str;

    async fn create_sandbox(
        &self,
        config: CreateSandboxConfig,
    ) -> anyhow::Result<CreateSandboxResult>;
}

#[derive(Default)]
pub struct MockSandboxProvider;

#[async_trait]
impl SandboxProvider for MockSandboxProvider {
    fn name(&self) -> &'static str {
        "mock"
    }

    async fn create_sandbox(
        &self,
        config: CreateSandboxConfig,
    ) -> anyhow::Result<CreateSandboxResult> {
        Ok(CreateSandboxResult {
            sandbox_id: config.sandbox_id,
            provider_object_id: Some(format!("mock-{}", Uuid::new_v4())),
            status: "ready".to_string(),
            code_server_url: None,
            code_server_password: None,
            ttyd_url: None,
            tunnel_urls: None,
        })
    }
}

pub struct AwGatewaySandboxProvider {
    base_url: String,
    target: String,
    bearer_token: Option<String>,
    client: reqwest::Client,
}

impl AwGatewaySandboxProvider {
    pub fn new(base_url: String, target: String, bearer_token: Option<String>) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            target,
            bearer_token,
            client: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl SandboxProvider for AwGatewaySandboxProvider {
    fn name(&self) -> &'static str {
        "aw-gateway"
    }

    async fn create_sandbox(
        &self,
        config: CreateSandboxConfig,
    ) -> anyhow::Result<CreateSandboxResult> {
        let session_config = json!({
                    "session_id": config.session_id,
                    "repo_provider": config.repo_provider,
                    "repo_owner": config.repo_owner,
                    "repo_name": config.repo_name,
                    "branch": config.branch,
                    "provider": config.provider,
                    "model": model_id_for_provider(&config.provider, &config.model),
        })
        .to_string();
        let body = json!({
            "target": &self.target,
            "session_id": config.sandbox_id,
            "mode": "detach",
            "command": sandbox_command(&config, session_config),
        });

        let mut request = self
            .client
            .post(format!("{}/api/v1/run", self.base_url))
            .json(&body);
        if let Some(token) = &self.bearer_token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            anyhow::bail!("aw-gateway create sandbox failed: HTTP {status}: {text}");
        }

        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        if parsed.get("ok").is_some_and(|ok| ok == false) {
            let message = parsed
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("aw-gateway returned ok=false");
            anyhow::bail!("aw-gateway create sandbox failed: {message}");
        }
        Ok(CreateSandboxResult {
            sandbox_id: config.sandbox_id,
            provider_object_id: parsed
                .get("operation_id")
                .or_else(|| parsed.get("id"))
                .or_else(|| parsed.get("containerId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            status: "spawning".to_string(),
            code_server_url: parsed
                .get("codeServerUrl")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            code_server_password: parsed
                .get("codeServerPassword")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            ttyd_url: parsed
                .get("ttydUrl")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            tunnel_urls: parsed.get("tunnelUrls").cloned(),
        })
    }
}

const SANDBOX_RUNTIME_LOG: &str = "/root/.aw-gateway/open-inspect-runtime.log";

fn sandbox_command(config: &CreateSandboxConfig, session_config: String) -> Vec<String> {
    let mut command = Vec::with_capacity(config.user_env_vars.len() + 11);
    command.push("env".to_string());
    for (key, value) in &config.user_env_vars {
        command.push(format!("{key}={value}"));
    }
    command.push(format!("SANDBOX_ID={}", config.sandbox_id));
    command.push(format!("CONTROL_PLANE_URL={}", config.control_plane_url));
    command.push(format!("SANDBOX_AUTH_TOKEN={}", config.sandbox_auth_token));
    command.push(format!("SESSION_CONFIG={session_config}"));
    command.push(format!("REPO_OWNER={}", config.repo_owner));
    command.push(format!("REPO_NAME={}", config.repo_name));
    command.push(format!(
        "VCS_HOST={}",
        vcs_host_for_provider(&config.repo_provider)
    ));
    command.push("bash".to_string());
    command.push("-lc".to_string());
    command.push(format!(
        "mkdir -p /root/.aw-gateway && exec python3 -m sandbox_runtime.entrypoint >>{} 2>&1",
        SANDBOX_RUNTIME_LOG
    ));
    command
}

fn vcs_host_for_provider(provider: &str) -> &'static str {
    match provider {
        "gitlab" => "gitlab.com",
        _ => "github.com",
    }
}

fn model_id_for_provider(provider: &str, model: &str) -> String {
    model
        .strip_prefix(&format!("{provider}/"))
        .unwrap_or(model)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::post,
    };
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct GatewayCapture {
        requests: Arc<Mutex<Vec<(Option<String>, Value)>>>,
        status: StatusCode,
        body: Value,
    }

    #[tokio::test]
    async fn mock_provider_returns_requested_sandbox_id() {
        let provider = MockSandboxProvider;
        let result = provider
            .create_sandbox(CreateSandboxConfig {
                session_id: "s1".into(),
                sandbox_id: "sb1".into(),
                repo_provider: "github".into(),
                repo_owner: "acme".into(),
                repo_name: "api".into(),
                control_plane_url: "http://127.0.0.1:8787".into(),
                sandbox_auth_token: "secret".into(),
                provider: "anthropic".into(),
                model: "claude".into(),
                branch: None,
                user_env_vars: BTreeMap::new(),
            })
            .await
            .unwrap();
        assert_eq!(result.sandbox_id, "sb1");
        assert_eq!(result.status, "ready");
    }

    #[test]
    fn audit_payload_redacts_secret_values() {
        let mut user_env_vars = BTreeMap::new();
        user_env_vars.insert("ANTHROPIC_API_KEY".to_string(), "secret-value".to_string());
        let config = CreateSandboxConfig {
            session_id: "s1".into(),
            sandbox_id: "sb1".into(),
            repo_provider: "github".into(),
            repo_owner: "acme".into(),
            repo_name: "api".into(),
            control_plane_url: "http://127.0.0.1:8787".into(),
            sandbox_auth_token: "sandbox-secret".into(),
            provider: "anthropic".into(),
            model: "claude".into(),
            branch: None,
            user_env_vars,
        };
        let audit = config.redacted_for_audit();
        assert_eq!(audit["userEnvKeys"], json!(["ANTHROPIC_API_KEY"]));
        assert!(!audit.to_string().contains("secret-value"));
        assert!(!audit.to_string().contains("sandbox-secret"));
    }

    #[tokio::test]
    async fn aw_gateway_provider_uses_http_run_contract() {
        let capture = GatewayCapture {
            requests: Arc::new(Mutex::new(Vec::new())),
            status: StatusCode::ACCEPTED,
            body: json!({
                "ok": true,
                "mode": "detach",
                "status": "accepted",
                "operation_id": "op-1"
            }),
        };
        let base_url = serve_gateway_capture(capture.clone()).await;
        let provider = AwGatewaySandboxProvider::new(
            base_url,
            "open-inspect".to_string(),
            Some("gateway-token".to_string()),
        );
        let mut user_env_vars = BTreeMap::new();
        user_env_vars.insert("ANTHROPIC_API_KEY".to_string(), "secret".to_string());

        let result = provider
            .create_sandbox(CreateSandboxConfig {
                session_id: "session-1".into(),
                sandbox_id: "sandbox-1".into(),
                repo_provider: "gitlab".into(),
                repo_owner: "group".into(),
                repo_name: "service".into(),
                control_plane_url: "http://127.0.0.1:8787".into(),
                sandbox_auth_token: "sandbox-token".into(),
                provider: "anthropic".into(),
                model: "anthropic/claude-haiku-4-5".into(),
                branch: Some("feature/local".into()),
                user_env_vars,
            })
            .await
            .unwrap();

        assert_eq!(result.provider_object_id.as_deref(), Some("op-1"));
        assert_eq!(result.status, "spawning");

        let requests = capture.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let (authorization, body) = &requests[0];
        assert_eq!(authorization.as_deref(), Some("Bearer gateway-token"));
        assert_eq!(body["target"], "open-inspect");
        assert_eq!(body["session_id"], "sandbox-1");
        assert_eq!(body["mode"], "detach");
        let command = body["command"].as_array().unwrap();
        assert_eq!(command[0], "env");
        assert!(command.contains(&json!("ANTHROPIC_API_KEY=secret")));
        assert!(command.contains(&json!("SANDBOX_ID=sandbox-1")));
        assert!(command.contains(&json!("CONTROL_PLANE_URL=http://127.0.0.1:8787")));
        assert!(command.contains(&json!("SANDBOX_AUTH_TOKEN=sandbox-token")));
        assert!(command.contains(&json!("REPO_OWNER=group")));
        assert!(command.contains(&json!("REPO_NAME=service")));
        assert!(command.contains(&json!("VCS_HOST=gitlab.com")));
        assert!(command.contains(&json!("bash")));
        assert!(
            command
                .iter()
                .filter_map(Value::as_str)
                .any(|entry| entry.contains("sandbox_runtime.entrypoint")
                    && entry.contains("/root/.aw-gateway/open-inspect-runtime.log"))
        );
        let session_config = command
            .iter()
            .filter_map(Value::as_str)
            .find_map(|entry| entry.strip_prefix("SESSION_CONFIG="))
            .unwrap();
        let session_config: Value = serde_json::from_str(session_config).unwrap();
        assert_eq!(session_config["repo_provider"], "gitlab");
        assert_eq!(session_config["repo_owner"], "group");
        assert_eq!(session_config["repo_name"], "service");
        assert_eq!(session_config["provider"], "anthropic");
        assert_eq!(session_config["model"], "claude-haiku-4-5");
    }

    #[tokio::test]
    async fn aw_gateway_provider_rejects_gateway_error_envelope() {
        let capture = GatewayCapture {
            requests: Arc::new(Mutex::new(Vec::new())),
            status: StatusCode::OK,
            body: json!({
                "ok": false,
                "error": {
                    "code": "invalid_request",
                    "message": "target is required"
                }
            }),
        };
        let base_url = serve_gateway_capture(capture).await;
        let provider = AwGatewaySandboxProvider::new(base_url, "open-inspect".to_string(), None);

        let error = provider
            .create_sandbox(CreateSandboxConfig {
                session_id: "session-1".into(),
                sandbox_id: "sandbox-1".into(),
                repo_provider: "github".into(),
                repo_owner: "acme".into(),
                repo_name: "api".into(),
                control_plane_url: "http://127.0.0.1:8787".into(),
                sandbox_auth_token: "sandbox-token".into(),
                provider: "anthropic".into(),
                model: "anthropic/claude-haiku-4-5".into(),
                branch: None,
                user_env_vars: BTreeMap::new(),
            })
            .await
            .unwrap_err();

        assert!(error.to_string().contains("target is required"));
    }

    async fn serve_gateway_capture(capture: GatewayCapture) -> String {
        async fn handler(
            State(capture): State<GatewayCapture>,
            headers: HeaderMap,
            Json(body): Json<Value>,
        ) -> (StatusCode, Json<Value>) {
            let authorization = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(ToOwned::to_owned);
            capture.requests.lock().unwrap().push((authorization, body));
            (capture.status, Json(capture.body.clone()))
        }

        let app = Router::new()
            .route("/api/v1/run", post(handler))
            .with_state(capture);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }
}
