#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: packages/self-hosted-control/scripts/aw-gateway-smoke.sh [--dry-run] [--build-image] [--run]

Local-only smoke harness for the self-hosted control plane and aw-gateway.

Default: --dry-run
  Validates local files and prerequisites without starting services.

Options:
  --dry-run      Validate local artifacts and print the run plan.
  --build-image Build open-inspect/sandbox-runtime:local before running.
  --run          Start local aw-gateway and self-hosted-control, then create a session and prompt.

Environment:
  OI_SMOKE_AW_GATEWAY_BIN      default: aw-gateway on PATH, then ../aw-gateway build outputs
  OI_SMOKE_CONTAINER_RUNTIME   default: docker
  OI_SMOKE_CONTAINER_CLI       default: podman when available, otherwise docker
  OI_SMOKE_CONTAINER_SECURITY_OPT
                                default: label=disable for podman, empty otherwise
  OI_SMOKE_CONTAINER_STORAGE_DIR
                                default: generated temp dir when default store is unusable
  OI_SMOKE_AW_GATEWAY_PORT     default: 18080
  OI_SMOKE_CONTROL_PORT        default: 18787
  OI_SMOKE_AW_GATEWAY_TOKEN    default: generated
  OI_SMOKE_CONTAINER_CONTROL_HOST
                                default: host.containers.internal for podman,
                                         host.docker.internal for docker
  OI_SMOKE_REPO_PROVIDER       default: github
  OI_SMOKE_REPO_OWNER          default: local
  OI_SMOKE_REPO_NAME           default: workspace
  OI_SMOKE_REPO_BRANCH         default: main
  OI_SMOKE_SKIP_GIT_SYNC       default: 1
  OI_SMOKE_PROMPT              default: local greeting prompt
  OI_SMOKE_MODEL               optional provider/model override for the prompt
  OI_SMOKE_PASS_ENV_KEYS       optional comma-separated env vars to copy into repo secrets
  OI_SMOKE_REQUIRE_EXECUTION_COMPLETE
                                default: false; when true, wait for successful model completion
  OI_SMOKE_TIMEOUT_SECONDS     default: 90
EOF
}

mode="dry-run"
build_image="false"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      mode="dry-run"
      ;;
    --build-image)
      build_image="true"
      ;;
    --run)
      mode="run"
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$repo_root"

containerfile="packages/self-hosted-control/examples/aw-gateway/Containerfile"
gateway_config_template="packages/self-hosted-control/examples/aw-gateway/aw-gateway.open-inspect.toml"
control_manifest="packages/self-hosted-control/Cargo.toml"
gateway_repo="../aw-gateway"

container_runtime="${OI_SMOKE_CONTAINER_RUNTIME:-docker}"
if [[ -n "${OI_SMOKE_CONTAINER_CLI:-}" ]]; then
  container_cli="$OI_SMOKE_CONTAINER_CLI"
elif command -v podman >/dev/null 2>&1; then
  container_cli="podman"
else
  container_cli="$container_runtime"
fi
container_security_opt="${OI_SMOKE_CONTAINER_SECURITY_OPT:-}"
if [[ -z "$container_security_opt" && "$(basename "$container_cli")" == "podman" ]]; then
  container_security_opt="label=disable"
fi
container_storage_dir="${OI_SMOKE_CONTAINER_STORAGE_DIR:-}"
container_control_host="${OI_SMOKE_CONTAINER_CONTROL_HOST:-}"
if [[ -z "$container_control_host" ]]; then
  case "$container_runtime" in
    docker)
      container_control_host="host.docker.internal"
      ;;
    *)
      container_control_host="host.containers.internal"
      ;;
  esac
fi
gateway_port="${OI_SMOKE_AW_GATEWAY_PORT:-18080}"
control_port="${OI_SMOKE_CONTROL_PORT:-18787}"
gateway_token="${OI_SMOKE_AW_GATEWAY_TOKEN:-$(openssl rand -hex 16 2>/dev/null || date +%s)}"
repo_provider="${OI_SMOKE_REPO_PROVIDER:-github}"
repo_owner="${OI_SMOKE_REPO_OWNER:-local}"
repo_name="${OI_SMOKE_REPO_NAME:-workspace}"
repo_branch="${OI_SMOKE_REPO_BRANCH:-main}"
smoke_user_id="${OI_SMOKE_USER_ID:-local-user}"
skip_git_sync="${OI_SMOKE_SKIP_GIT_SYNC:-1}"
smoke_prompt="${OI_SMOKE_PROMPT:-Say hello from the local sandbox runtime.}"
smoke_model="${OI_SMOKE_MODEL:-}"
pass_env_keys="${OI_SMOKE_PASS_ENV_KEYS:-}"
require_execution_complete="${OI_SMOKE_REQUIRE_EXECUTION_COMPLETE:-false}"
timeout_seconds="${OI_SMOKE_TIMEOUT_SECONDS:-90}"

require_file() {
  local path="$1"
  if [[ ! -f "$path" ]]; then
    echo "missing required file: $path" >&2
    exit 1
  fi
}

require_command_for_run() {
  local command="$1"
  if ! command -v "$command" >/dev/null 2>&1; then
    echo "missing required command for --run: $command" >&2
    exit 1
  fi
}

find_gateway_bin() {
  if [[ -n "${OI_SMOKE_AW_GATEWAY_BIN:-}" ]]; then
    printf '%s\n' "$OI_SMOKE_AW_GATEWAY_BIN"
    return
  fi
  if command -v aw-gateway >/dev/null 2>&1; then
    command -v aw-gateway
    return
  fi
  if [[ -x "$gateway_repo/target/release/aw-gateway" ]]; then
    printf '%s\n' "$gateway_repo/target/release/aw-gateway"
    return
  fi
  if [[ -x "$gateway_repo/target/debug/aw-gateway" ]]; then
    printf '%s\n' "$gateway_repo/target/debug/aw-gateway"
    return
  fi
}

select_gateway_bin_for_run() {
  local bin
  bin="$(find_gateway_bin || true)"
  if [[ -n "$bin" ]]; then
    printf '%s\n' "$bin"
    return
  fi
  require_command_for_run cargo
  require_file "$gateway_repo/Cargo.toml"
  cargo build --manifest-path "$gateway_repo/Cargo.toml" --bin aw-gateway
  printf '%s\n' "$gateway_repo/target/debug/aw-gateway"
}

container_runtime_available() {
  command -v "$container_cli" >/dev/null 2>&1 && "$container_cli" info >/dev/null 2>&1
}

prepare_container_runtime() {
  if container_runtime_available; then
    return 0
  fi
  if [[ -n "${CONTAINERS_STORAGE_CONF:-}" ]]; then
    echo "$container_cli is installed but unusable with CONTAINERS_STORAGE_CONF=$CONTAINERS_STORAGE_CONF" >&2
    "$container_cli" info >&2 || true
    exit 1
  fi

  local storage_root="${container_storage_dir:-$tmp_dir/containers-storage}"
  mkdir -p "$storage_root"
  cat >"$storage_root/storage.conf" <<EOF
[storage]
driver = "overlay"
graphroot = "$storage_root/graph"
runroot = "$storage_root/run"
EOF
  export CONTAINERS_STORAGE_CONF="$storage_root/storage.conf"

  if ! container_runtime_available; then
    echo "$container_cli is installed but not usable by this shell, even with local storage config" >&2
    "$container_cli" info >&2 || true
    exit 1
  fi
}

validate_static_artifacts() {
  require_file "$containerfile"
  require_file "$gateway_config_template"
  require_file "$control_manifest"
  require_file "packages/sandbox-runtime/pyproject.toml"
  require_file "packages/sandbox-runtime/src/sandbox_runtime/entrypoint.py"

  grep -q 'python3 -m sandbox_runtime.entrypoint' "docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md"
  grep -q 'open-inspect/sandbox-runtime:local' "$gateway_config_template"
  grep -q 'mode = "ephemeral"' "$gateway_config_template"
  grep -q 'enabled_actions = \["status", "targets", "run", "stop", "remove"\]' "$gateway_config_template"
  grep -q 'COPY packages/sandbox-runtime' "$containerfile"
  grep -q 'deb.nodesource.com/setup_22.x' "$containerfile"
  grep -q 'bun.sh/install' "$containerfile"
  grep -q 'agent-browser install' "$containerfile"
  grep -q '/app/opencode-deps' "$containerfile"
}

print_plan() {
  cat <<EOF
Local aw-gateway smoke plan:
  image:              open-inspect/sandbox-runtime:local
  containerfile:      $containerfile
  aw-gateway config:  $gateway_config_template
  aw-gateway URL:     http://127.0.0.1:$gateway_port
  control URL:        http://127.0.0.1:$control_port
  container control:  http://$container_control_host:$control_port
  repo:               $repo_provider:$repo_owner/$repo_name:$repo_branch
  user:               $smoke_user_id
  container runtime:  $container_runtime
  container CLI:      $container_cli
  container CLI path: $(command -v "$container_cli" 2>/dev/null || echo missing)
  security opt:       ${container_security_opt:-none}
  storage fallback:   ${container_storage_dir:-temporary}
  container usable:   $(container_runtime_available && echo yes || echo no)
  aw-gateway binary:  $(find_gateway_bin || echo missing)

Dry-run passed. To execute the local smoke:
  $0 --run

To build the image first:
  $0 --build-image --run
EOF
}

wait_http_ok() {
  local url="$1"
  local token="${2:-}"
  local deadline=$((SECONDS + timeout_seconds))
  while (( SECONDS < deadline )); do
    if [[ -n "$token" ]]; then
      if curl -fsS -H "Authorization: Bearer $token" "$url" >/dev/null 2>&1; then
        return 0
      fi
    elif curl -fsS "$url" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.5
  done
  echo "timed out waiting for $url" >&2
  return 1
}

json_field() {
  local field="$1"
  python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$field"
}

event_condition_met() {
  local mode="$1"
  python3 -c '
import json
import sys

mode = sys.argv[1]
payload = json.load(sys.stdin)
for event in payload.get("events", []):
    event_type = event.get("type") or event.get("eventType")
    data = event.get("data") or {}
    data_type = data.get("type") if isinstance(data, dict) else None
    if mode == "execution_complete":
        if event_type == "execution_complete" and data.get("success") is True:
            sys.exit(0)
        continue
    if event_type == "ready" or data_type == "ready" or event_type == "execution_complete":
        sys.exit(0)
sys.exit(1)
' "$mode"
}

run_smoke() {
  require_command_for_run cargo
  require_command_for_run curl
  require_command_for_run "$container_cli"
  require_command_for_run python3

  gateway_bin="$(select_gateway_bin_for_run)"
  if [[ ! -x "$gateway_bin" ]]; then
    echo "aw-gateway binary is not executable: $gateway_bin" >&2
    exit 1
  fi

  tmp_dir="$(mktemp -d)"
  cleanup() {
    set +e
    if [[ -n "${gateway_pid:-}" && -f "${database_path:-}" ]]; then
      while IFS= read -r sandbox_id; do
        [[ -z "$sandbox_id" ]] && continue
        curl -fsS "http://127.0.0.1:$gateway_port/api/v1/remove" \
          -H "Authorization: Bearer $gateway_token" \
          -H "Content-Type: application/json" \
          -d "{\"target\":\"open-inspect\",\"session_id\":\"$sandbox_id\"}" >/dev/null 2>&1 || true
      done < <(sqlite3 "$database_path" "SELECT sandbox_id FROM sandboxes" 2>/dev/null || true)
    fi
    if [[ -n "${control_pid:-}" ]]; then kill "$control_pid" 2>/dev/null; wait "$control_pid" 2>/dev/null; fi
    if [[ -n "${gateway_pid:-}" ]]; then kill "$gateway_pid" 2>/dev/null; wait "$gateway_pid" 2>/dev/null; fi
    if [[ -n "${CONTAINERS_STORAGE_CONF:-}" && "$CONTAINERS_STORAGE_CONF" == "$tmp_dir/"* ]]; then
      "$container_cli" system reset -f >/dev/null 2>&1 || true
      "$container_cli" unshare rm -rf "$tmp_dir" >/dev/null 2>&1 || true
    fi
    rm -rf "$tmp_dir"
  }
  trap cleanup EXIT

  prepare_container_runtime

  if ! "$container_cli" image inspect open-inspect/sandbox-runtime:local >/dev/null 2>&1; then
    if [[ "$build_image" != "true" ]]; then
      echo "missing local image open-inspect/sandbox-runtime:local in $container_cli storage; rerun with --build-image" >&2
      exit 1
    fi
  fi
  if [[ "$build_image" == "true" ]]; then
    build_args=()
    if [[ -n "$container_security_opt" ]]; then
      build_args+=(--security-opt "$container_security_opt")
    fi
    "$container_cli" build "${build_args[@]}" -f "$containerfile" -t open-inspect/sandbox-runtime:local .
  fi

  gateway_config="$tmp_dir/aw-gateway.open-inspect.toml"
  database_path="$tmp_dir/self-hosted-control.sqlite3"
  media_root="$tmp_dir/media"
  gateway_log="$tmp_dir/aw-gateway.log"
  control_log="$tmp_dir/self-hosted-control.log"

  runtime_program="$(command -v "$container_cli")"
  gateway_bin_dir="$(cd "$(dirname "$gateway_bin")" && pwd)"
  bootstrap_bin="$gateway_bin_dir/aw-container-bootstrap"
  container_agent_bin="$gateway_bin_dir/aw-container-agent"
  ssh_filter_bin="$gateway_bin_dir/aw-ssh-command-filter"
  start_sshd_asset="$(cd "$gateway_repo/assets" && pwd)/start-container-sshd"
  sshd_config_asset="$(cd "$gateway_repo/assets" && pwd)/sshd_config_agent"
  require_file "$bootstrap_bin"
  require_file "$container_agent_bin"
  require_file "$ssh_filter_bin"
  require_file "$start_sshd_asset"
  require_file "$sshd_config_asset"
  extra_run_args=()
  if [[ -n "$container_security_opt" ]]; then
    extra_run_args+=(--security-opt "$container_security_opt")
  fi
  if [[ "$container_runtime" == "docker" && "$container_control_host" == "host.docker.internal" ]]; then
    extra_run_args+=(--add-host "host.docker.internal:host-gateway")
  fi

  extra_run_args_json="$(
    python3 -c 'import json,sys; print(json.dumps(sys.argv[1:]))' "${extra_run_args[@]}"
  )"

  python3 - "$gateway_config_template" "$gateway_config" "$gateway_port" "$gateway_token" "$container_runtime" "$runtime_program" "$extra_run_args_json" "$bootstrap_bin" "$container_agent_bin" "$ssh_filter_bin" "$start_sshd_asset" "$sshd_config_asset" <<'PY'
from pathlib import Path
import json
import sys

(
    src,
    dst,
    port,
    token,
    runtime,
    runtime_program,
    extra_run_args_json,
    bootstrap_bin,
    container_agent_bin,
    ssh_filter_bin,
    start_sshd_asset,
    sshd_config_asset,
) = sys.argv[1:]
extra_run_args = json.loads(extra_run_args_json)
text = Path(src).read_text()
text = text.replace('listen = "127.0.0.1:8080"', f'listen = "127.0.0.1:{port}"')
text = text.replace('token = "change-me"', f'token = "{token}"')
text = text.replace('level = "info"', 'level = "debug"', 1)
text = text.replace('cleanup = "always"', 'cleanup = "never"')
text = text.replace('remove_on_stop = true', 'remove_on_stop = false')
text = text.replace('/opt/aw-gateway/runtime/linux/aw-container-bootstrap', bootstrap_bin)
text = text.replace('/opt/aw-gateway/runtime/linux/aw-container-agent', container_agent_bin)
text = text.replace('/opt/aw-gateway/runtime/linux/aw-ssh-command-filter', ssh_filter_bin)
text = text.replace('/opt/aw-gateway/runtime/linux/start-container-sshd', start_sshd_asset)
text = text.replace('/opt/aw-gateway/runtime/linux/sshd_config_agent', sshd_config_asset)
text = text.replace('type = "docker"', f'type = "{runtime}"')
if runtime != "docker":
    text = "\n".join(line for line in text.splitlines() if not line.strip().startswith("docker_host = "))
else:
    text = text.replace('[target_defaults.container_agent]\nenabled = true',
                        '[target_defaults.container_agent]\nenabled = true\ncontrol_socket = false')
    text = text.replace('backend = "socket"', 'backend = "published_port"')
    text = text.replace('readiness = "agent_control"', 'readiness = "ssh_only"')
    text = text.replace('[target_defaults.container_agent.ssh_bridge]\nenabled = true',
                        '[target_defaults.container_agent.ssh_bridge]\nenabled = false')
text = text.replace(f'type = "{runtime}"', f'type = "{runtime}"\nprogram = "{runtime_program}"', 1)
if extra_run_args:
    text += f'\n[targets.open-inspect.runtime]\nextra_run_args = {json.dumps(extra_run_args)}\n'
Path(dst).write_text(text)
PY

  AW_GATEWAY_LOG_LEVEL="${OI_SMOKE_AW_GATEWAY_LOG_LEVEL:-debug}" \
    "$gateway_bin" --config "$gateway_config" http >"$gateway_log" 2>&1 &
  gateway_pid=$!
  wait_http_ok "http://127.0.0.1:$gateway_port/api/v1/targets" "$gateway_token"

  env \
    OI_SELF_HOSTED_ADDR="0.0.0.0:$control_port" \
    OI_SELF_HOSTED_DB="$database_path" \
    OI_SELF_HOSTED_MEDIA_ROOT="$media_root" \
    OI_SELF_HOSTED_CONTROL_URL="http://$container_control_host:$control_port" \
    OI_SELF_HOSTED_SECRET_KEY="$(openssl rand -base64 32 2>/dev/null || printf '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef')" \
    OI_SELF_HOSTED_SANDBOX_PROVIDER="aw-gateway" \
    OI_AW_GATEWAY_URL="http://127.0.0.1:$gateway_port" \
    OI_AW_GATEWAY_TARGET="open-inspect" \
    OI_AW_GATEWAY_TOKEN="$gateway_token" \
    OI_LOCAL_REPOS="$repo_provider:$repo_owner/$repo_name:$repo_branch" \
    cargo run --manifest-path "$control_manifest" >"$control_log" 2>&1 &
  control_pid=$!
  wait_http_ok "http://127.0.0.1:$control_port/health"

  secrets_payload="$tmp_dir/repo-secrets.json"
  OI_SMOKE_SKIP_GIT_SYNC="$skip_git_sync" OI_SMOKE_PASS_ENV_KEYS="$pass_env_keys" \
    python3 - >"$secrets_payload" <<'PY'
import json
import os

secrets = {}
if os.environ.get("OI_SMOKE_SKIP_GIT_SYNC") == "1":
    secrets["OPENINSPECT_SKIP_GIT_SYNC"] = "1"
for key in os.environ.get("OI_SMOKE_PASS_ENV_KEYS", "").split(","):
    key = key.strip()
    if key and key in os.environ:
        secrets[key] = os.environ[key]
print(json.dumps({"secrets": secrets}))
PY

  curl -fsS "http://127.0.0.1:$control_port/repos/$repo_provider/$repo_owner/$repo_name/secrets" \
    -X PUT \
    -H "Content-Type: application/json" \
    --data-binary "@$secrets_payload" >/dev/null

  session_response="$(
    curl -fsS "http://127.0.0.1:$control_port/sessions" \
      -H "Content-Type: application/json" \
      -d "{
        \"repoProvider\": \"$repo_provider\",
        \"repoOwner\": \"$repo_owner\",
        \"repoName\": \"$repo_name\",
        \"userId\": \"$smoke_user_id\",
        \"title\": \"Local aw-gateway smoke\"
      }"
  )"
  session_id="$(printf '%s' "$session_response" | json_field sessionId)"

  prompt_payload="$tmp_dir/prompt.json"
  python3 - "$smoke_prompt" "$smoke_model" "$smoke_user_id" >"$prompt_payload" <<'PY'
import json
import sys

body = {"content": sys.argv[1], "authorId": sys.argv[3]}
if sys.argv[2]:
    body["model"] = sys.argv[2]
print(json.dumps(body))
PY

  curl -fsS "http://127.0.0.1:$control_port/sessions/$session_id/prompt" \
    -H "Content-Type: application/json" \
    --data-binary "@$prompt_payload" >/dev/null

  echo "created session: $session_id"
  echo "control log: $control_log"
  echo "gateway log: $gateway_log"
  echo "polling for sandbox activity for up to ${timeout_seconds}s"

  wait_mode="ready"
  if [[ "$require_execution_complete" == "true" ]]; then
    wait_mode="execution_complete"
  fi

  deadline=$((SECONDS + timeout_seconds))
  while (( SECONDS < deadline )); do
    events="$(curl -fsS "http://127.0.0.1:$control_port/sessions/$session_id/events")"
    if printf '%s' "$events" | event_condition_met "$wait_mode"; then
      echo "observed sandbox event stream activity"
      return 0
    fi
    sleep 1
  done

  echo "timed out waiting for sandbox ready/execution events" >&2
  echo "control log tail:" >&2
  tail -80 "$control_log" >&2 || true
  echo "gateway log tail:" >&2
  tail -80 "$gateway_log" >&2 || true
  if command -v sqlite3 >/dev/null 2>&1; then
    while IFS= read -r sandbox_id; do
      [[ -z "$sandbox_id" ]] && continue
      echo "aw-gateway status for $sandbox_id:" >&2
      curl -fsS "http://127.0.0.1:$gateway_port/api/v1/status?target=open-inspect&session_id=$sandbox_id" \
        -H "Authorization: Bearer $gateway_token" >&2 || true
      echo >&2
      if command -v "$container_cli" >/dev/null 2>&1; then
        echo "container logs for open-inspect-$sandbox_id:" >&2
        "$container_cli" logs "open-inspect-$sandbox_id" >&2 || true
      fi
      workspace="$HOME/.cache/aw-gateway/workspaces/open-inspect-$sandbox_id"
      runtime_log="$workspace/.aw-gateway/open-inspect-runtime.log"
      if [[ -f "$runtime_log" ]]; then
        echo "sandbox runtime log for $sandbox_id:" >&2
        tail -160 "$runtime_log" >&2 || true
      elif command -v "$container_cli" >/dev/null 2>&1; then
        echo "sandbox runtime log for $sandbox_id:" >&2
        "$container_cli" unshare cat "$runtime_log" >&2 || true
      fi
    done < <(sqlite3 "$database_path" "SELECT sandbox_id FROM sandboxes" 2>/dev/null || true)
  fi
  return 1
}

validate_static_artifacts

if [[ "$mode" == "dry-run" ]]; then
  print_plan
else
  run_smoke
fi
