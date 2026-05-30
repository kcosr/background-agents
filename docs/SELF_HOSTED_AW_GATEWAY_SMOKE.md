# Self-Hosted aw-gateway Smoke

This is the local-only smoke path for the self-hosted control plane and `aw-gateway`. It does not
use Modal, Cloudflare, GitHub, GitLab, Teams, Microsoft Graph, or hosted model provider APIs by
default.

## Build the Sandbox Image

Run from the repository root:

```bash
docker build \
  -f packages/self-hosted-control/examples/aw-gateway/Containerfile \
  -t open-inspect/sandbox-runtime:local \
  .
```

The image includes:

- `packages/sandbox-runtime`
- `python3 -m sandbox_runtime.entrypoint`
- OpenCode
- Node.js 22, pnpm, Bun, and the staged OpenCode plugin dependency cache
- code-server, ttyd, and agent-browser for the same runtime surface as Modal sandboxes
- Git and the Open-Inspect git credential helper

## Smoke Harness

The repository includes two local harnesses:

- a contract smoke that uses the real `aw-gateway` HTTP daemon with a fake local container runtime
- a full smoke that uses `aw-gateway`, a local container runtime, and the Open-Inspect sandbox image

## Contract Smoke

Run from the repository root:

```bash
packages/self-hosted-control/scripts/aw-gateway-contract-smoke.sh
```

This smoke starts `../aw-gateway/target/release/aw-gateway` when present, then
`../aw-gateway/target/debug/aw-gateway`, and builds `../aw-gateway` if neither binary exists. It
starts the self-hosted control plane with `OI_SELF_HOSTED_SANDBOX_PROVIDER=aw-gateway`, creates a
session, posts a prompt, and verifies that the real `aw-gateway` HTTP API accepted the adapter's
`POST /api/v1/run` request.

The contract smoke does not start Docker or any real container. It configures `aw-gateway` with a
fake local runtime executable that records the run and exec arguments. Passing this smoke proves:

- the self-hosted adapter can authenticate to the real `aw-gateway` bearer-auth HTTP listener
- `target`, `session_id`, `mode = "detach"`, and `command` are accepted by `POST /api/v1/run`
- the launched command includes the sandbox runtime entrypoint and required control-plane env vars
- the self-hosted session/message state is persisted locally while the launch is requested

It does not prove that the container runtime, target image, OpenCode, or the sandbox WebSocket
bridge works. Use the full smoke for that.

## Full Smoke

The full local harness has a dry-run mode:

```bash
packages/self-hosted-control/scripts/aw-gateway-smoke.sh --dry-run
```

The dry-run validates the local image/config/runtime artifacts and prints the run plan without
starting the container runtime, `aw-gateway`, or the self-hosted daemon. It also prints the selected
runtime, CLI path, default runtime usability, and local `aw-gateway` binary path.

By default the full harness asks `aw-gateway` to use its Docker-compatible runtime shape and points
that runtime at local `podman` when Podman is installed. This avoids Podman's SELinux `:Z` bind
mount suffixes in rootless environments while still keeping execution local. The harness falls back
to an isolated temporary containers storage config when the host's default containers store is
unusable, and applies `--security-opt label=disable` when the selected CLI is Podman. Override these
when a deployment uses a different local runtime:

```bash
OI_SMOKE_CONTAINER_RUNTIME=docker \
OI_SMOKE_CONTAINER_CLI=docker \
OI_SMOKE_CONTAINER_SECURITY_OPT= \
  packages/self-hosted-control/scripts/aw-gateway-smoke.sh --build-image --run
```

For repeated image-build attempts on a host whose default containers store is broken, use a
persistent local fallback store:

```bash
OI_SMOKE_CONTAINER_STORAGE_DIR="$PWD/.cache/open-inspect-smoke/containers" \
  packages/self-hosted-control/scripts/aw-gateway-smoke.sh --build-image --run
```

To run the local smoke after the image exists:

```bash
packages/self-hosted-control/scripts/aw-gateway-smoke.sh --run
```

To build the image first and then run the local smoke:

```bash
packages/self-hosted-control/scripts/aw-gateway-smoke.sh --build-image --run
```

The run mode starts only local processes and local containers. The harness writes a local repo
secret `OPENINSPECT_SKIP_GIT_SYNC=1` before creating the session, so the sandbox supervisor boots
without cloning GitHub or GitLab. It does not call hosted backends unless the prompt execution
itself is configured with provider secrets that make the sandbox agent call a model provider.

For an opt-in real OpenCode/model completion smoke, pass the required provider secret from the host
environment into the repo secret store and require a successful `execution_complete` event:

```bash
ANTHROPIC_API_KEY=... \
OI_SMOKE_PASS_ENV_KEYS=ANTHROPIC_API_KEY \
OI_SMOKE_MODEL=anthropic/claude-haiku-4-5 \
OI_SMOKE_REQUIRE_EXECUTION_COMPLETE=true \
OI_SMOKE_TIMEOUT_SECONDS=300 \
  packages/self-hosted-control/scripts/aw-gateway-smoke.sh --run
```

Use the equivalent provider key/model pair for a different OpenCode backend. This mode is
intentionally not part of default CI because it calls the configured model provider.

For a browser-level local smoke, run the web Playwright suite. It starts the self-hosted control
plane with the mock sandbox provider, starts Next.js in local-auth mode, signs in through the
browser, creates a session through the UI, and verifies the session through the web API:

```bash
npm run test:e2e:self-hosted -w @open-inspect/web
```

If the full smoke times out after creating a container, inspect the printed `aw-gateway status` and
container log tails first. A status with `agent_ready: false` or `status: not-running` means the
failure is in the local `aw-gateway` container readiness/exec path, before the sandbox runtime has
connected back to the self-hosted control plane.

## Prepare aw-gateway

Install or build the adjacent `../aw-gateway` repository first. The harness rewrites the sample
config so container bootstrap mounts use the local `../aw-gateway/target/{release,debug}` helper
binaries and `../aw-gateway/assets` files.

The full `--run` smoke requires a local `aw-gateway` binary and container runtime access for the
local ephemeral target. The harness uses `aw-gateway` on `PATH` when available, then the adjacent
`../aw-gateway` release/debug build outputs. If the image has not already been built, run the
harness with `--build-image --run`.

Start the HTTP gateway with the sample target:

```bash
aw-gateway --config packages/self-hosted-control/examples/aw-gateway/aw-gateway.open-inspect.toml http
```

The sample config enables:

- `POST /api/v1/run`
- bearer token auth with token `change-me`
- ephemeral target `open-inspect`
- image `open-inspect/sandbox-runtime:local`

## Start the Self-Hosted Control Plane

In another terminal:

```bash
export OI_SELF_HOSTED_SANDBOX_PROVIDER=aw-gateway
export OI_AW_GATEWAY_URL=http://127.0.0.1:8080
export OI_AW_GATEWAY_TARGET=open-inspect
export OI_AW_GATEWAY_TOKEN=change-me
export OI_SELF_HOSTED_SECRET_KEY="$(openssl rand -base64 32)"
export OI_LOCAL_REPOS=github:local/workspace:main

cargo run --manifest-path packages/self-hosted-control/Cargo.toml
```

## Trigger a Local Sandbox

Create a session:

```bash
curl -sS http://127.0.0.1:8787/sessions \
  -H 'Content-Type: application/json' \
  -d '{
    "repoProvider": "github",
    "repoOwner": "local",
    "repoName": "workspace",
    "userId": "local-user",
    "title": "Local aw-gateway smoke"
  }'
```

Then post a prompt using the returned `sessionId`:

```bash
curl -sS http://127.0.0.1:8787/sessions/$SESSION_ID/prompt \
  -H 'Content-Type: application/json' \
  -d '{
    "authorId": "local-user",
    "content": "Say hello from the local sandbox runtime."
  }'
```

Expected local behavior:

- self-hosted control persists the session and message in SQLite
- self-hosted control calls `aw-gateway` `POST /api/v1/run`
- `aw-gateway` starts an ephemeral `open-inspect` container
- `python3 -m sandbox_runtime.entrypoint` starts the sandbox supervisor
- the harness-provided `OPENINSPECT_SKIP_GIT_SYNC=1` keeps the smoke from cloning any remote SCM
- the sandbox bridge connects to `/sessions/:id/ws?type=sandbox`
- the control plane marks the sandbox ready and dispatches the prompt

If no model provider secret is configured, the sandbox may fail at the model call. That still proves
the local control-plane to `aw-gateway` to sandbox-runtime connection path when the ready event and
prompt dispatch occur. Set `OI_SMOKE_REQUIRE_EXECUTION_COMPLETE=true` when you specifically need to
prove the model backend path.
