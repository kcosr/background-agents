use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    config::{LocalRepo, ScmProviderKind},
    models::Session,
};

#[derive(Debug, Clone)]
pub struct ScmConfig {
    pub github_web_base_url: String,
    pub gitlab_web_base_url: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateChangeRequest {
    pub title: String,
    pub body: String,
    pub head_branch: Option<String>,
    pub base_branch: Option<String>,
    pub draft: Option<bool>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestArtifact {
    pub provider: ScmProviderKind,
    pub artifact_type: String,
    pub title: String,
    pub body: String,
    pub head_branch: String,
    pub base_branch: String,
    pub url: String,
    pub state: String,
    pub draft: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CredentialHelperAuth {
    pub username: String,
    pub password: String,
    pub expires_at_epoch_ms: i64,
}

impl ChangeRequestArtifact {
    pub fn metadata(&self) -> Value {
        json!({
            "provider": self.provider,
            "title": self.title,
            "body": self.body,
            "headBranch": self.head_branch,
            "baseBranch": self.base_branch,
            "state": self.state,
            "draft": self.draft,
        })
    }
}

pub fn credential_secret_key(provider: &ScmProviderKind) -> &'static str {
    match provider {
        ScmProviderKind::GitHub => "GITHUB_TOKEN",
        ScmProviderKind::GitLab => "GITLAB_TOKEN",
    }
}

pub fn create_credential_helper_auth(
    provider: &ScmProviderKind,
    token: String,
    expires_at_epoch_ms: i64,
) -> anyhow::Result<CredentialHelperAuth> {
    if token.trim().is_empty() {
        anyhow::bail!("SCM token is empty");
    }
    let username = match provider {
        ScmProviderKind::GitHub => "x-access-token",
        ScmProviderKind::GitLab => "oauth2",
    };
    Ok(CredentialHelperAuth {
        username: username.to_string(),
        password: token,
        expires_at_epoch_ms,
    })
}

pub fn create_change_request_artifact(
    config: &ScmConfig,
    repo: &LocalRepo,
    session: &Session,
    request: CreateChangeRequest,
) -> anyhow::Result<ChangeRequestArtifact> {
    let title = normalize_required_text("title", request.title, 200)?;
    let body = normalize_required_text("body", request.body, 20_000)?;
    let head_branch = request
        .head_branch
        .or_else(|| session.branch_name.clone())
        .unwrap_or_else(|| format!("open-inspect/{}", session.id));
    validate_branch("headBranch", &head_branch)?;
    let base_branch = request
        .base_branch
        .unwrap_or_else(|| session.base_branch.clone());
    validate_branch("baseBranch", &base_branch)?;
    let draft = request.draft.unwrap_or(false);

    let (artifact_type, url) = match repo.provider {
        ScmProviderKind::GitHub => (
            "pull_request".to_string(),
            github_compare_url(
                &config.github_web_base_url,
                &repo.owner,
                &repo.name,
                &base_branch,
                &head_branch,
            ),
        ),
        ScmProviderKind::GitLab => (
            "merge_request".to_string(),
            gitlab_new_merge_request_url(
                &config.gitlab_web_base_url,
                &repo.owner,
                &repo.name,
                &base_branch,
                &head_branch,
                &title,
                &body,
                draft,
            ),
        ),
    };

    Ok(ChangeRequestArtifact {
        provider: repo.provider.clone(),
        artifact_type,
        title,
        body,
        head_branch,
        base_branch,
        url,
        state: "draft_local".to_string(),
        draft,
    })
}

fn normalize_required_text(name: &str, value: String, max_chars: usize) -> anyhow::Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        anyhow::bail!("{name} must be a non-empty string");
    }
    if trimmed.chars().count() > max_chars {
        anyhow::bail!("{name} must be {max_chars} characters or fewer");
    }
    Ok(trimmed.to_string())
}

fn validate_branch(name: &str, branch: &str) -> anyhow::Result<()> {
    if branch.is_empty()
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.contains("..")
        || branch.chars().any(char::is_whitespace)
    {
        anyhow::bail!("{name} is not a valid branch name");
    }
    Ok(())
}

fn github_compare_url(
    base_url: &str,
    owner: &str,
    name: &str,
    base_branch: &str,
    head_branch: &str,
) -> String {
    format!(
        "{}/{}/{}/compare/{}...{}?expand=1",
        base_url.trim_end_matches('/'),
        owner,
        name,
        url_escape(base_branch),
        url_escape(head_branch)
    )
}

fn gitlab_new_merge_request_url(
    base_url: &str,
    owner: &str,
    name: &str,
    base_branch: &str,
    head_branch: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> String {
    let title = if draft && !title.starts_with("Draft: ") {
        format!("Draft: {title}")
    } else {
        title.to_string()
    };
    format!(
        "{}/{}/{}/-/merge_requests/new?merge_request%5Bsource_branch%5D={}&merge_request%5Btarget_branch%5D={}&merge_request%5Btitle%5D={}&merge_request%5Bdescription%5D={}",
        base_url.trim_end_matches('/'),
        owner,
        name,
        url_escape(head_branch),
        url_escape(base_branch),
        url_escape(&title),
        url_escape(body)
    )
}

fn url_escape(value: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::LocalRepo,
        models::{Session, SessionStatus},
    };

    fn session(branch_name: Option<&str>) -> Session {
        Session {
            id: "session-1".to_string(),
            title: None,
            repo_provider: ScmProviderKind::GitHub,
            repo_owner: "acme".to_string(),
            repo_name: "api".to_string(),
            base_branch: "main".to_string(),
            branch_name: branch_name.map(ToOwned::to_owned),
            base_sha: None,
            current_sha: None,
            opencode_session_id: None,
            status: SessionStatus::Active,
            parent_session_id: None,
            spawn_source: "user".to_string(),
            spawn_depth: 0,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn builds_github_manual_pull_request_artifact() {
        let artifact = create_change_request_artifact(
            &ScmConfig {
                github_web_base_url: "https://github.internal".to_string(),
                gitlab_web_base_url: "https://gitlab.internal".to_string(),
            },
            &LocalRepo {
                provider: ScmProviderKind::GitHub,
                owner: "acme".to_string(),
                name: "api".to_string(),
                default_branch: "main".to_string(),
            },
            &session(Some("feature/local-change")),
            CreateChangeRequest {
                title: "Add feature".to_string(),
                body: "Details".to_string(),
                head_branch: None,
                base_branch: None,
                draft: Some(true),
            },
        )
        .unwrap();

        assert_eq!(artifact.artifact_type, "pull_request");
        assert_eq!(artifact.provider, ScmProviderKind::GitHub);
        assert_eq!(
            artifact.url,
            "https://github.internal/acme/api/compare/main...feature%2Flocal-change?expand=1"
        );
    }

    #[test]
    fn builds_gitlab_manual_merge_request_artifact() {
        let artifact = create_change_request_artifact(
            &ScmConfig {
                github_web_base_url: "https://github.internal".to_string(),
                gitlab_web_base_url: "https://gitlab.internal".to_string(),
            },
            &LocalRepo {
                provider: ScmProviderKind::GitLab,
                owner: "group".to_string(),
                name: "service".to_string(),
                default_branch: "main".to_string(),
            },
            &session(None),
            CreateChangeRequest {
                title: "Implement MR".to_string(),
                body: "MR body".to_string(),
                head_branch: Some("open-inspect/session-1".to_string()),
                base_branch: Some("trunk".to_string()),
                draft: Some(true),
            },
        )
        .unwrap();

        assert_eq!(artifact.artifact_type, "merge_request");
        assert_eq!(artifact.provider, ScmProviderKind::GitLab);
        assert!(
            artifact
                .url
                .starts_with("https://gitlab.internal/group/service/-/merge_requests/new?")
        );
        assert!(
            artifact
                .url
                .contains("merge_request%5Btitle%5D=Draft%3A%20Implement%20MR")
        );
        assert!(
            artifact
                .url
                .contains("merge_request%5Btarget_branch%5D=trunk")
        );
    }

    #[test]
    fn rejects_bad_branch_names() {
        let result = create_change_request_artifact(
            &ScmConfig {
                github_web_base_url: "https://github.internal".to_string(),
                gitlab_web_base_url: "https://gitlab.internal".to_string(),
            },
            &LocalRepo {
                provider: ScmProviderKind::GitHub,
                owner: "acme".to_string(),
                name: "api".to_string(),
                default_branch: "main".to_string(),
            },
            &session(None),
            CreateChangeRequest {
                title: "Title".to_string(),
                body: "Body".to_string(),
                head_branch: Some("bad branch".to_string()),
                base_branch: None,
                draft: None,
            },
        );

        assert!(result.is_err());
    }
}
