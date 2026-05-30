# Self-Hosted Control Plane

This package is the local durable control plane for Open-Inspect.

It replaces Cloudflare Workers, Durable Objects, D1, and cloud sandbox providers for the self-hosted
deployment shape. It does not replace the existing cloud control plane package.

## Run

```bash
cargo run --manifest-path packages/self-hosted-control/Cargo.toml
```

Default configuration:

- listen address: `127.0.0.1:8787`
- SQLite path: `.open-inspect/self-hosted-control.sqlite3`
- media root: `.open-inspect/media`
- sandbox provider: `mock`

Useful environment variables:

- `OI_SELF_HOSTED_ADDR`
- `OI_SELF_HOSTED_DB`
- `OI_SELF_HOSTED_MEDIA_ROOT`
- `OI_SELF_HOSTED_CONTROL_URL`
- `OI_SELF_HOSTED_SECRET_KEY`
- `OI_SELF_HOSTED_SANDBOX_PROVIDER=mock|aw-gateway`
- `OI_AW_GATEWAY_URL`
- `OI_AW_GATEWAY_TARGET=open-inspect`
- `OI_AW_GATEWAY_TOKEN`
- `OI_GITHUB_WEB_BASE_URL`
- `OI_GITLAB_WEB_BASE_URL`
- `OI_GITLAB_API_BASE_URL`
- `OI_GITLAB_WEBHOOK_SECRET`
- `OI_GITLAB_ENABLE_CALLBACKS=true|false`
- `OI_TEAMS_ACTIVITY_SECRET`
- `OI_TEAMS_CALLBACK_URL`
- `OI_LOCAL_REPOS=github:owner/name:main,gitlab:group/project:trunk`

Default tests are local-only and use temp SQLite databases plus mocked providers.

## Secrets

Secret storage requires a 32-byte key:

```bash
export OI_SELF_HOSTED_SECRET_KEY="$(openssl rand -base64 32)"
```

The key can also be 64 hex characters, optionally prefixed with `hex:`.

Supported routes:

```text
GET    /secrets
PUT    /secrets
DELETE /secrets/:key
GET    /repos/:provider/:owner/:name/secrets
PUT    /repos/:provider/:owner/:name/secrets
DELETE /repos/:provider/:owner/:name/secrets/:key
```

`PUT` bodies use:

```json
{
  "secrets": {
    "ANTHROPIC_API_KEY": "..."
  }
}
```

List/update/delete responses return keys only. Global secrets are merged into every sandbox; repo
secrets override global secrets with the same key. Provider operation audit records store only
secret key names and counts.

## Source Control

Local repository configuration is explicit about the SCM provider:

```bash
export OI_LOCAL_REPOS=github:acme/api:main,gitlab:platform/service:trunk
```

Session creation uses the same explicit provider shape:

```json
{
  "repoProvider": "github",
  "repoOwner": "acme",
  "repoName": "api"
}
```

The self-hosted daemon does not call GitHub or GitLab in default tests. It provides local provider
behavior for:

```text
POST /sessions/:id/pr
POST /sessions/:id/scm-credentials
GET  /sessions/:id/participants
POST /sessions/:id/participants
```

`POST /sessions/:id/pr` creates a durable local artifact. GitHub repositories receive a manual pull
request compare URL; GitLab repositories receive a manual merge-request URL.

`POST /sessions/:id/scm-credentials` is sandbox-authenticated and returns credentials for the
sandbox git credential helper. Configure `GITHUB_TOKEN` or `GITLAB_TOKEN` as repo/global secrets for
the corresponding provider.

Participants are durable session members. The session creator is the `owner`; added users can be
`member` or `viewer`. Owners can add participants and update session metadata. Members can prompt
and stop. Viewers can connect and read the live stream, but write attempts are rejected.

## Integrations

GitLab and Teams ingress is local and normalized. They persist the raw inbound payload in SQLite,
create a session, enqueue the prompt, and link the integration event to the session:

```text
POST /integrations/gitlab/events
POST /integrations/gitlab/webhook
POST /integrations/teams/messages
POST /integrations/teams/activities
GET  /integrations/events?source=gitlab|teams
```

GitLab input uses a project path and always creates a GitLab-backed session. For a privately hosted
GitLab instance, set both web/API bases, for example:

```bash
export OI_GITLAB_WEB_BASE_URL=https://gitlab.internal
export OI_GITLAB_API_BASE_URL=https://gitlab.internal/api/v4
export OI_GITLAB_WEBHOOK_SECRET=shared-webhook-token
```

`POST /integrations/gitlab/webhook` accepts GitLab webhook payloads with `X-Gitlab-Event`,
`X-Gitlab-Webhook-UUID`, and optional `X-Gitlab-Token` verification. It recognizes bot commands
starting with `@open-inspect`, `/open-inspect`, `/inspect`, or `open-inspect:`; otherwise it creates
a review prompt from the GitLab event title. When `OI_GITLAB_ENABLE_CALLBACKS=true` and a repo or
global `GITLAB_TOKEN` secret is configured, the daemon can call the configured GitLab API base to
post a merge-request note and pending commit status. Tests cover this with a dummy local HTTP API,
not a live GitLab server. Successful deliveries are idempotent by external GitLab event ID, so
GitLab retries do not create duplicate sessions.

The lower-level normalized route remains useful for trusted internal adapters:

```json
{
  "eventId": "gitlab-event-1",
  "projectPath": "platform/service",
  "prompt": "Investigate this merge request thread",
  "objectKind": "note"
}
```

Teams input includes the target repository explicitly. `POST /integrations/teams/activities` accepts
Bot Framework-style message activities, verifies `Authorization: Bearer $OI_TEAMS_ACTIVITY_SECRET`
or `X-Open-Inspect-Teams-Secret` when configured, and expects
`channelData.openInspect.repo = "provider:owner/name"` because Teams messages do not inherently
identify a repository. `OI_TEAMS_CALLBACK_URL` enables a local/dummy callback endpoint for smoke
tests and future Bot Framework reply plumbing. Successful deliveries are idempotent by Teams
activity/message ID, so adapter retries do not create duplicate sessions.

```json
{
  "eventId": "teams-event-1",
  "repoProvider": "github",
  "repoOwner": "acme",
  "repoName": "api",
  "prompt": "Handle this Teams request"
}
```

The Teams path currently stops short of full Microsoft Entra ID/Bot Framework JWT validation and
proactive-message token acquisition. Those should sit in a small adapter in front of this durable
activity route.

For private GitLab and Teams setup details, see
[`docs/integrations/SELF_HOSTED_GITLAB_TEAMS.md`](../../docs/integrations/SELF_HOSTED_GITLAB_TEAMS.md).

## Model Preferences

Enabled model preferences are stored durably in SQLite:

```text
GET /model-preferences
PUT /model-preferences
```

`GET` returns the same `enabledModels` shape used by the web app. `PUT` accepts:

```json
{
  "enabledModels": ["anthropic/claude-sonnet-4-6", "openai/gpt-5.4"]
}
```

The daemon validates model IDs, deduplicates them in request order, rejects empty model sets, and
falls back to the shared default model list until preferences are saved.

## Media

Sandbox screenshots and videos are stored on the local filesystem under `OI_SELF_HOSTED_MEDIA_ROOT`.

Supported routes:

```text
POST /sessions/:id/media
GET  /sessions/:id/media/:artifactId
```

Uploads require the sandbox bearer token and multipart form data with a `file` field plus
`artifactType=screenshot|video`. The daemon stores the bytes locally, creates a durable artifact row
in SQLite, and appends an `artifact` event. Downloads support byte ranges for video playback.

## aw-gateway Provider Contract

Set:

```bash
export OI_SELF_HOSTED_SANDBOX_PROVIDER=aw-gateway
export OI_AW_GATEWAY_URL=http://127.0.0.1:8080
export OI_AW_GATEWAY_TARGET=open-inspect
# Set OI_AW_GATEWAY_TOKEN when aw-gateway uses [http.auth] type = "bearer".
```

The adapter calls:

```text
POST /api/v1/run
```

with `mode: "detach"` and a command equivalent to:

```bash
env \
  SANDBOX_ID=... \
  CONTROL_PLANE_URL=... \
  SANDBOX_AUTH_TOKEN=... \
  SESSION_CONFIG=... \
  python3 -m sandbox_runtime.entrypoint
```

The HTTP request body includes `target`, `session_id`, `mode = "detach"`, and `command`. When
`OI_AW_GATEWAY_TOKEN` is set, the adapter sends `Authorization: Bearer ...`. The adapter expects the
standard aw-gateway success envelope and records the returned `operation_id` as the provider object
ID.

The configured `aw-gateway` target image must include the Open-Inspect sandbox runtime and OpenCode.
Default tests do not start `aw-gateway`; they use the mock provider only.

Local sample artifacts:

- `examples/aw-gateway/Containerfile`
- `examples/aw-gateway/aw-gateway.open-inspect.toml`
- `scripts/aw-gateway-contract-smoke.sh`
- `scripts/aw-gateway-smoke.sh`
- `docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md`

Use `scripts/aw-gateway-contract-smoke.sh` to verify the adapter against the real local `aw-gateway`
HTTP daemon without a container runtime. Use `scripts/aw-gateway-smoke.sh --run` for the full local
container path once the sandbox image and local container runtime are available. The full smoke
injects `OPENINSPECT_SKIP_GIT_SYNC=1` as a local repo secret so it does not clone GitHub or GitLab.

## Restart Recovery

On startup, the daemon normalizes interrupted durable state:

- messages left as `processing` return to `pending`
- session `is_processing` is cleared
- live sandbox statuses become `stale`

The next prompt against a `stale`, `stopped`, or `failed` sandbox creates a replacement sandbox.
