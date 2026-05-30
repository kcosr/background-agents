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

This route is intentionally not the public Microsoft Bot Framework endpoint. Put the Teams bot
adapter in `packages/teams-bot` in front of it. The adapter owns Microsoft-specific concerns and
forwards normalized activity JSON to the control plane.

Adapter responsibilities:

- receive Microsoft Bot Framework activities at the public bot messaging endpoint
- validate Bot Framework request JWTs with Microsoft OpenID/JWKS metadata
- resolve or require a repository mapping
- forward message activities to `/integrations/teams/activities`
- store or pass through conversation references for replies/proactive messages
- acquire Microsoft/Bot Framework tokens when sending production replies

The adapter exposes:

```text
GET  /health
POST /api/messages
POST /callbacks/session-started
```

Register `/api/messages` as the Teams bot messaging endpoint. Point the self-hosted control plane
callback to the adapter callback route:

```bash
export OI_TEAMS_CALLBACK_URL=https://YOUR-TEAMS-ADAPTER/callbacks/session-started
```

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
to a source-control repo. The adapter first honors `channelData.openInspect.repo`; if it is absent,
it resolves `TEAMS_REPO_MAPPINGS_JSON` keys in this order:

- `team:<team-id>`
- `channel:<channel-id>`
- `conversation:<conversation-id>`
- `default`

It then falls back to `TEAMS_DEFAULT_REPO`.

The supported local activity shape is:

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

Configure the adapter with:

```bash
export CONTROL_PLANE_URL=https://YOUR-SELF-HOSTED-CONTROL
export OI_TEAMS_ACTIVITY_SECRET="$(openssl rand -hex 32)"
export MICROSOFT_APP_ID=00000000-0000-0000-0000-000000000000
export MICROSOFT_APP_PASSWORD=bot-framework-client-secret
export TEAMS_REPO_MAPPINGS_JSON='{"team:team-id":"gitlab:platform/service"}'
```

For credential-free local adapter tests, set:

```bash
export TEAMS_LOCAL_TEST_SECRET=local-adapter-secret
```

When this local-test secret is set, the adapter accepts the local bearer/header secret instead of
Microsoft JWTs. Do not use that mode for internet-facing production traffic.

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
- package and upload the Teams app manifest
- run a live Teams app smoke test with a real tenant, app ID, and bot secret
- choose whether proactive delivery needs Microsoft Graph app installation support beyond direct Bot
  Framework conversation replies
