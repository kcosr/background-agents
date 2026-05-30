# Self-Hosted GitLab and Teams Integration

This guide covers the credential-ready integration surface for the Rust self-hosted control plane.
It does not require live GitLab or Microsoft credentials for local tests; live calls are only made
when the relevant URL, token, and enable flags are configured.

## Private GitLab

Configure the self-hosted daemon for your GitLab instance:

```bash
export OI_GITLAB_WEB_BASE_URL=https://gitlab.example.internal
export OI_GITLAB_API_BASE_URL=https://gitlab.example.internal/api/v4
export OI_GITLAB_WEBHOOK_SECRET="$(openssl rand -hex 32)"
export OI_GITLAB_ENABLE_CALLBACKS=true
```

Configure local repositories with provider-qualified names:

```bash
export OI_LOCAL_REPOS=gitlab:platform/service:main
```

Add a repo-scoped or global `GITLAB_TOKEN` secret in the self-hosted UI before enabling callbacks.
The same secret key is also used by the sandbox credential broker for GitLab clone credentials.

Create a GitLab project webhook that points at:

```text
https://YOUR-SELF-HOSTED-CONTROL/integrations/gitlab/webhook
```

Set the GitLab webhook secret token to the same value as `OI_GITLAB_WEBHOOK_SECRET`. Enable the
events you want to turn into sessions, typically merge request and note/comment events.

The daemon currently handles:

- `X-Gitlab-Token` verification when `OI_GITLAB_WEBHOOK_SECRET` is set
- `X-Gitlab-Webhook-UUID` or payload object IDs as idempotency keys
- project paths from GitLab project/repository payload fields
- commands beginning with `@open-inspect`, `/open-inspect`, `/inspect`, or `open-inspect:`
- optional merge-request note callbacks
- optional pending commit-status callbacks

GitLab retries are safe for successful deliveries: when the same external event ID is received
again, the daemon returns the existing integration event and session instead of spawning another
session.

Official references:

- GitLab webhooks: https://docs.gitlab.com/user/project/integrations/webhooks/
- GitLab Notes API: https://docs.gitlab.com/api/notes/
- GitLab Commit Status API: https://docs.gitlab.com/api/commits/

## Microsoft Teams

The self-hosted control plane exposes a durable local activity route:

```text
POST /integrations/teams/activities
```

This route is intentionally not the public Microsoft Bot Framework endpoint. Put a small Teams bot
adapter in front of it. The adapter should own Microsoft-specific concerns and forward normalized
activity JSON to the control plane.

Adapter responsibilities:

- receive Microsoft Bot Framework activities at the public bot messaging endpoint
- validate Bot Framework/Entra ID request authentication
- resolve or require a repository mapping
- forward message activities to `/integrations/teams/activities`
- store or pass through conversation references for replies/proactive messages
- acquire Microsoft/Bot Framework tokens when sending production replies

The local route accepts shared-secret auth for private network adapter calls:

```bash
export OI_TEAMS_ACTIVITY_SECRET="$(openssl rand -hex 32)"
```

The adapter should forward either:

```text
Authorization: Bearer $OI_TEAMS_ACTIVITY_SECRET
```

or:

```text
X-Open-Inspect-Teams-Secret: $OI_TEAMS_ACTIVITY_SECRET
```

Teams messages must identify a target repository because Teams conversations do not inherently map
to a source-control repo. The supported local shape is:

```json
{
  "type": "message",
  "id": "activity-id",
  "serviceUrl": "https://smba.trafficmanager.net/amer/",
  "conversation": { "id": "conversation-id" },
  "from": { "id": "aad-user-id", "name": "User Name" },
  "text": "<at>Open-Inspect</at> /inspect fix the failing test",
  "channelData": {
    "team": { "id": "team-id" },
    "channel": { "id": "channel-id" },
    "openInspect": { "repo": "gitlab:platform/service" }
  }
}
```

For local callback smoke tests, set:

```bash
export OI_TEAMS_CALLBACK_URL=http://127.0.0.1:9000/teams-callback
```

That callback is not production Bot Framework delivery. It exists so tests can verify the reply
payload shape without Microsoft credentials.

Teams retries are safe for successful deliveries: when the same activity ID is received again, the
daemon returns the existing integration event and session instead of spawning another session.

Official references:

- Teams bot concepts: https://learn.microsoft.com/en-us/microsoftteams/platform/bots/bot-concepts
- Teams proactive messages:
  https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/conversations/send-proactive-messages
- Bot Framework connector authentication:
  https://learn.microsoft.com/en-us/azure/bot-service/rest-api/bot-framework-rest-connector-authentication

## Local Verification Without Live Credentials

Run:

```bash
cargo test --manifest-path packages/self-hosted-control/Cargo.toml
```

The tests cover:

- GitLab webhook secret verification
- GitLab webhook session creation
- GitLab duplicate delivery idempotency
- GitLab note/status callback payloads against a dummy local HTTP server
- Teams activity secret verification
- Teams activity session creation
- Teams duplicate delivery idempotency
- Teams callback payloads against a dummy local HTTP server

## Credential-Gated Gaps

The following should be completed only when real private GitLab and Microsoft Teams credentials are
available:

- verify the exact GitLab webhook event mix from your private GitLab version
- validate GitLab token scopes for note creation, commit statuses, and clone credentials
- choose whether GitLab callback failures should fail webhook delivery or only audit a failed
  provider operation
- build/deploy the Teams adapter public endpoint
- validate Bot Framework JWTs in the Teams adapter
- package and upload the Teams app manifest
- implement production Bot Framework replies/proactive messages
