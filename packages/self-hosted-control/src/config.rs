use std::{env, net::SocketAddr, path::PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxProviderKind {
    Mock,
    AwGateway,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ScmProviderKind {
    #[serde(rename = "github")]
    GitHub,
    #[serde(rename = "gitlab")]
    GitLab,
}

impl std::fmt::Display for ScmProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GitHub => f.write_str("github"),
            Self::GitLab => f.write_str("gitlab"),
        }
    }
}

impl std::str::FromStr for ScmProviderKind {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "github" => Ok(Self::GitHub),
            "gitlab" => Ok(Self::GitLab),
            other => bail!("unsupported SCM provider: {other}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalRepo {
    pub provider: ScmProviderKind,
    pub owner: String,
    pub name: String,
    pub default_branch: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub addr: SocketAddr,
    pub database_path: PathBuf,
    pub media_root: PathBuf,
    pub control_plane_url: String,
    pub secret_key: Option<[u8; 32]>,
    pub sandbox_provider: SandboxProviderKind,
    pub aw_gateway_url: Option<String>,
    pub aw_gateway_target: String,
    pub aw_gateway_token: Option<String>,
    pub github_web_base_url: String,
    pub gitlab_web_base_url: String,
    pub gitlab_api_base_url: String,
    pub gitlab_webhook_secret: Option<String>,
    pub gitlab_callbacks_enabled: bool,
    pub teams_activity_secret: Option<String>,
    pub teams_callback_url: Option<String>,
    pub local_repos: Vec<LocalRepo>,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let addr = env::var("OI_SELF_HOSTED_ADDR")
            .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
            .parse()
            .context("OI_SELF_HOSTED_ADDR must be a socket address")?;

        let database_path = env::var("OI_SELF_HOSTED_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(".open-inspect/self-hosted-control.sqlite3"));
        let media_root = env::var("OI_SELF_HOSTED_MEDIA_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(".open-inspect/media"));

        let control_plane_url =
            env::var("OI_SELF_HOSTED_CONTROL_URL").unwrap_or_else(|_| format!("http://{addr}"));
        let secret_key = env::var("OI_SELF_HOSTED_SECRET_KEY")
            .ok()
            .map(|value| parse_secret_key(&value))
            .transpose()?;

        let sandbox_provider = match env::var("OI_SELF_HOSTED_SANDBOX_PROVIDER")
            .as_deref()
            .unwrap_or("mock")
        {
            "mock" => SandboxProviderKind::Mock,
            "aw-gateway" => SandboxProviderKind::AwGateway,
            other => bail!("unsupported OI_SELF_HOSTED_SANDBOX_PROVIDER: {other}"),
        };

        let aw_gateway_url = env::var("OI_AW_GATEWAY_URL").ok();
        let aw_gateway_target =
            env::var("OI_AW_GATEWAY_TARGET").unwrap_or_else(|_| "open-inspect".to_string());
        if aw_gateway_target.trim().is_empty() {
            bail!("OI_AW_GATEWAY_TARGET must not be empty");
        }
        let aw_gateway_token = env::var("OI_AW_GATEWAY_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let github_web_base_url =
            env::var("OI_GITHUB_WEB_BASE_URL").unwrap_or_else(|_| "https://github.com".to_string());
        let gitlab_web_base_url =
            env::var("OI_GITLAB_WEB_BASE_URL").unwrap_or_else(|_| "https://gitlab.com".to_string());
        let gitlab_api_base_url = env::var("OI_GITLAB_API_BASE_URL")
            .unwrap_or_else(|_| "https://gitlab.com/api/v4".to_string());
        let gitlab_webhook_secret = env::var("OI_GITLAB_WEBHOOK_SECRET")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let gitlab_callbacks_enabled =
            parse_bool_env(&env::var("OI_GITLAB_ENABLE_CALLBACKS").unwrap_or_default());
        let teams_activity_secret = env::var("OI_TEAMS_ACTIVITY_SECRET")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let teams_callback_url = env::var("OI_TEAMS_CALLBACK_URL")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let local_repos = parse_local_repos(&env::var("OI_LOCAL_REPOS").unwrap_or_default())?;

        Ok(Self {
            addr,
            database_path,
            media_root,
            control_plane_url,
            secret_key,
            sandbox_provider,
            aw_gateway_url,
            aw_gateway_target,
            aw_gateway_token,
            github_web_base_url,
            gitlab_web_base_url,
            gitlab_api_base_url,
            gitlab_webhook_secret,
            gitlab_callbacks_enabled,
            teams_activity_secret,
            teams_callback_url,
            local_repos,
        })
    }
}

fn parse_bool_env(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn parse_secret_key(value: &str) -> anyhow::Result<[u8; 32]> {
    let value = value.trim();
    let bytes = if let Some(hex_value) = value.strip_prefix("hex:") {
        hex::decode(hex_value).context("OI_SELF_HOSTED_SECRET_KEY hex value is invalid")?
    } else if value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        hex::decode(value).context("OI_SELF_HOSTED_SECRET_KEY hex value is invalid")?
    } else {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(value)
            .context("OI_SELF_HOSTED_SECRET_KEY must be 32 bytes as base64 or 64 hex chars")?
    };

    let key: [u8; 32] = bytes.try_into().map_err(|_| {
        anyhow::anyhow!("OI_SELF_HOSTED_SECRET_KEY must decode to exactly 32 bytes")
    })?;
    Ok(key)
}

pub fn parse_local_repos(value: &str) -> anyhow::Result<Vec<LocalRepo>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(vec![LocalRepo {
            provider: ScmProviderKind::GitHub,
            owner: "local".to_string(),
            name: "workspace".to_string(),
            default_branch: "main".to_string(),
        }]);
    }

    trimmed
        .split(',')
        .map(|entry| {
            let parts = entry.split(':').map(str::trim).collect::<Vec<_>>();
            if parts.len() != 3 {
                bail!("invalid repo entry '{entry}', expected provider:owner/name:default_branch");
            }
            let provider = parts[0].parse::<ScmProviderKind>()?;
            let full_name = parts[1];
            let default_branch = parts[2];
            if default_branch.is_empty() {
                bail!("invalid repo entry '{entry}', default branch is required");
            }
            let (owner, name) = full_name
                .split_once('/')
                .with_context(|| format!("invalid repo entry '{entry}', expected owner/name"))?;
            Ok(LocalRepo {
                provider,
                owner: owner.to_string(),
                name: name.to_string(),
                default_branch: default_branch.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_repos() {
        let repos = parse_local_repos("github:acme/api:trunk,gitlab:acme/web:main").unwrap();
        assert_eq!(
            repos,
            vec![
                LocalRepo {
                    provider: ScmProviderKind::GitHub,
                    owner: "acme".into(),
                    name: "api".into(),
                    default_branch: "trunk".into()
                },
                LocalRepo {
                    provider: ScmProviderKind::GitLab,
                    owner: "acme".into(),
                    name: "web".into(),
                    default_branch: "main".into()
                }
            ]
        );
    }

    #[test]
    fn parses_secret_key_from_hex() {
        let key = parse_secret_key(&"ab".repeat(32)).unwrap();
        assert_eq!(key, [0xab; 32]);
    }
}
