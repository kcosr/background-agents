# Self-Hosted Migration Plan

This plan replaces cloud infrastructure in phases while keeping the existing cloud deployment
intact.

## Phase 1: Durable Local Control Plane

Add `packages/self-hosted-control` as a Rust daemon.

Deliverables:

- SQLite migrations
- session creation/list/read APIs
- participant and WebSocket token persistence
- message persistence
- sandbox event persistence
- browser WebSocket subscribe/replay
- sandbox WebSocket event ingest
- local-only tests

Exit criteria:

- a session can be created without Cloudflare
- a browser WebSocket can subscribe and replay durable history
- a sandbox-like WebSocket can connect and publish events
- a daemon restart does not lose sessions, messages, or events
- interrupted `processing` messages are recovered to `pending`
- previously live sandboxes are marked `stale` on daemon restart

## Phase 2: aw-gateway Sandbox Provider

Add the local sandbox provider.

Deliverables:

- `SandboxProvider` trait
- `AwGatewaySandboxProvider`
- provider operation audit table
- container environment contract for `sandbox_runtime.entrypoint`
- local mock provider tests
- optional manually-run aw-gateway smoke test

Exit criteria:

- prompt dispatch asks the provider to start a sandbox when no sandbox is connected
- provider results update durable sandbox state
- sandbox bridge can connect back using the persisted sandbox token
- stale/failed/stopped sandbox state causes a replacement sandbox to be created

Current adapter contract:

- `OI_SELF_HOSTED_SANDBOX_PROVIDER=aw-gateway`
- `OI_AW_GATEWAY_URL=http://127.0.0.1:<port>`
- `OI_AW_GATEWAY_TARGET=open-inspect`
- optional `OI_AW_GATEWAY_TOKEN` bearer auth
- `POST /api/v1/run`
- request includes `target`, `session_id`, `mode`, and `command`
- request mode `detach`
- `ok: false` response envelopes are treated as provider failures
- command starts `python3 -m sandbox_runtime.entrypoint` with the Open-Inspect sandbox environment
  injected via `env`
- local sample image/config in `packages/self-hosted-control/examples/aw-gateway/`
- local smoke harness in `packages/self-hosted-control/scripts/aw-gateway-smoke.sh`
- manual local smoke procedure in `docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md`

## Phase 3: Web Integration

Point the existing Next.js web app at the self-hosted control plane.

Deliverables:

- `.env` example for self-hosted mode
- local repository list configuration
- branch listing without hosted SCM calls
- session page compatibility with the self-hosted WebSocket protocol
- provider-explicit web repository selection, session creation, branch routes, and secret routes
- durable local model preferences route

Exit criteria:

- the app can create a local session
- session creation sends `repoProvider`, `repoOwner`, and `repoName`
- model selector preferences can load and save without cloud control-plane routes
- prompts flow through the browser WebSocket
- events stream back to the session page
- repo settings use `/api/repos/:provider/:owner/:name/...` proxy routes
- participant membership and role APIs gate self-hosted session access

## Phase 4: Git Operations

Add source-control operations needed for real work.

Deliverables:

- local GitHub token handling through encrypted `GITHUB_TOKEN` secrets
- local GitLab token handling through encrypted `GITLAB_TOKEN` secrets
- provider-explicit GitHub/GitLab repository and branch listing
- provider-explicit durable sessions and repo-scoped secret keys
- GitHub/GitLab clone credentials through the sandbox credential broker
- PR/MR artifact creation abstraction
- local tests using mocked SCM clients

Exit criteria:

- GitHub and GitLab sessions can clone through the sandbox credential broker
- branch and PR/MR metadata persist as artifacts

## Phase 5: Secrets and Media

Replace cloud secret and object storage dependencies.

Deliverables:

- encrypted SQLite secret store
- repo-scoped secret resolution
- filesystem-backed media store
- media upload/download routes

Exit criteria:

- sandbox receives only scoped secrets
- repo secrets override global secrets during sandbox spawn
- secret values are never returned by list/update/delete routes
- provider operation audit records do not contain secret values
- screenshots/videos can be uploaded and served locally

## Phase 6: Integrations

Add self-hosted bot integrations after the core runtime is durable.

Deliverables:

- internal bot session API
- normalized local GitLab ingress
- GitLab webhook route with shared-secret verification
- optional GitLab merge-request note and commit-status callbacks through configured private/public
  GitLab API base URLs
- normalized local Microsoft Teams ingress
- Teams Bot Framework-style activity route with local shared-secret verification
- Teams adapter package with Bot Framework JWT validation, repo routing, and reply delivery seams
- optional Teams callback hook for dummy/local smoke coverage
- durable integration-event storage in SQLite
- optional Slack/Linear self-hosted adapters

Exit criteria:

- bot integrations create sessions through the same durable API as the web app
- raw inbound integration payloads are persisted locally
- GitLab callbacks are mock-tested locally and disabled by default
- Teams callback shape and adapter Bot Framework auth are mock-tested locally with fake JWKS and
  dummy connector APIs

## Migration Rules

- Do not rewrite the existing Cloudflare control plane in place.
- Do not introduce dual-shape APIs unless a migration needs it explicitly.
- Keep cloud and self-hosted deployment modes as separate runtime packages.
- Reuse shared protocol types and the sandbox runtime contract.
- Keep tests local by default.

## Open Follow-Up Decisions

These are intentionally deferred until the remaining local runtime surfaces are stable:

- whether SQLite secrets use an environment master key or a file-backed master key
- how to package the Teams Bot Framework adapter and Entra ID credential flow around the durable
  local activity route
- whether aw-gateway needs new first-class APIs for environment injection and service URLs

## Current Implementation Status

Implemented:

- Rust self-hosted control-plane package
- SQLite schema and startup recovery
- encrypted SQLite global/repo secret store
- repo-scoped secret resolution into sandbox env
- local session create/list/read APIs
- local title, archive, unarchive, and child-list lifecycle APIs
- local secret settings APIs
- provider-explicit local GitHub/GitLab repo configuration
- sandbox-authenticated GitHub/GitLab credential broker backed by encrypted secrets
- local PR/MR artifact creation route with provider-specific manual URLs
- filesystem-backed screenshot/video media store
- sandbox-authenticated media upload route with artifact event persistence
- media download route with byte-range support
- Next.js local auth mode for self-hosted operation without GitHub OAuth
- provider-explicit Next.js repo selection, session creation, branch proxying, and secret proxying
- provider-aware session sidebar repository and branch links
- durable SQLite-backed model preferences API
- browser WebSocket subscribe, prompt, ping, history replay
- active participant presence, leave events, presence status updates, and typing-triggered sandbox
  warm-up
- durable participant list/add APIs, WebSocket token membership checks, and owner/member/viewer role
  enforcement for local session actions
- sandbox WebSocket authentication, command dispatch, event ingest, and ACK response
- durable integration-event table
- normalized local GitLab ingress route that creates sessions and enqueues prompts
- GitLab webhook route with `X-Gitlab-Token` verification and private-instance API base config
- optional GitLab merge-request note and commit-status callbacks through `GITLAB_TOKEN`
- GitLab duplicate delivery idempotency for successful external event IDs
- normalized local Teams ingress route that creates sessions and enqueues prompts
- Teams Bot Framework-style activity route with shared-secret verification and explicit repo routing
- optional dummy Teams callback hook
- Teams duplicate delivery idempotency for successful activity/message IDs
- Teams adapter package with local-test auth, Bot Framework JWT validation, repo mapping, control
  plane forwarding, and Bot Framework reply calls
- mocked local sandbox provider
- contract-tested `aw-gateway` HTTP adapter with target/session id/bearer auth support
- local `aw-gateway` Open-Inspect sandbox image and target config examples
- dry-run capable local `aw-gateway` smoke harness
- real `aw-gateway` HTTP contract smoke backed by a fake local runtime
- documented local `aw-gateway` smoke path
- local-only tests for persistence, restart recovery, provider dispatch, secret storage/injection,
  model preferences, media upload/download, integration ingress, aw-gateway request shape, HTTP
  basics, and loopback WebSockets

Not implemented yet:

- hosted PR/MR API creation
- full GitLab App/OAuth installation management; private GitLab uses configured URLs and repo/global
  tokens today
- full Microsoft Teams app manifest packaging/upload and live tenant smoke testing
- Microsoft Graph proactive app installation support, if direct Bot Framework conversation replies
  are not sufficient
- manual end-to-end aw-gateway container smoke test
