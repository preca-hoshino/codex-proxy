#!/usr/bin/env bash
set -euo pipefail

IMAGE="${1:?Usage: $0 <image-tag> [expected-commit]}"
EXPECTED_COMMIT="${2:-}"
WORKDIR="$(mktemp -d)"
APP_NAME="codex-proxy-ci-$$-${RANDOM}"
HOST_PORT="${CODEX_PROXY_TEST_PORT:-18318}"

cleanup() {
  local rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "==> Container logs on failure (rc=${rc}):"
    docker logs "$APP_NAME" 2>&1 || true
  fi
  docker rm -f "$APP_NAME" >/dev/null 2>&1 || true
  if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    sudo rm -rf "$WORKDIR"
  else
    rm -rf "$WORKDIR"
  fi
}
trap cleanup EXIT

echo "==> 1. Verifying scratch image layout and metadata for ${IMAGE}"
docker save "$IMAGE" | python3 -c '
import io, json, sys, tarfile
outer = tarfile.open(fileobj=io.BytesIO(sys.stdin.buffer.read()), mode="r:*")
manifest = json.load(outer.extractfile("manifest.json"))
files, dirs = set(), set()
for layer_path in manifest[0]["Layers"]:
    layer_tar = tarfile.open(fileobj=outer.extractfile(layer_path), mode="r:*")
    for m in layer_tar.getmembers():
        name = m.name.lstrip("./")
        if not name:
            continue
        if m.isdir():
            dirs.add(name.rstrip("/"))
        else:
            files.add(name)
print("Image files:", sorted(files))
print("Image dirs:", sorted(dirs))
assert "codex-proxy" in files, f"Missing binary in image: {files}"
assert files <= {"codex-proxy", "etc/ssl/certs/ca-certificates.crt"}, f"Unexpected files in image: {files}"
'

IMG_USER="$(docker image inspect --format '{{.Config.User}}' "$IMAGE")"
IMG_WORKDIR="$(docker image inspect --format '{{.Config.WorkingDir}}' "$IMAGE")"
IMG_BYTES="$(docker image inspect --format '{{.Size}}' "$IMAGE")"
IMG_MIB="$(python3 -c "print(f'{${IMG_BYTES} / (1024 * 1024):.2f}')")"
echo "==> Image metadata: user=${IMG_USER}, workdir=${IMG_WORKDIR}, size=${IMG_MIB} MiB"
test "$IMG_USER" = "65532:65532"
test "$IMG_WORKDIR" = "/data"

if [ -n "$EXPECTED_COMMIT" ]; then
  IMAGE_COMMIT="$(docker image inspect "$IMAGE" --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}')"
  test "$IMAGE_COMMIT" = "$EXPECTED_COMMIT"
fi

echo "==> 2. Preparing writable /data fixture (UID 65532)"
mkdir -p "$WORKDIR/data"
cat > "$WORKDIR/data/config.toml" <<'EOF'
[server]
host = "0.0.0.0"
port = 8318
enable_web = true
accounts_file = "/data/accounts.json"
upstream_transport = "wss"
auto_prompt_cache = true
log_level = "info"
log_redact_secrets = false
api_key = "ci-secret-api-key"

[rotation]
strategy = "round_robin"
cooldown_ms = 60000

[retry]
max_attempts = 5
timeout_ms = 300000

[quota]
refresh_interval_ms = 300000
EOF
if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
  sudo chown -R 65532:65532 "$WORKDIR/data"
  sudo chmod 700 "$WORKDIR/data"
  sudo chmod 600 "$WORKDIR/data/config.toml"
else
  chown -R 65532:65532 "$WORKDIR/data"
  chmod 700 "$WORKDIR/data"
  chmod 600 "$WORKDIR/data/config.toml"
fi

echo "==> 3. Verifying CLI commands inside scratch container"
docker run --rm --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  -v "$WORKDIR/data:/data:rw" "$IMAGE" --version
docker run --rm --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  -v "$WORKDIR/data:/data:rw" "$IMAGE" --config /data/config.toml config check | grep -q "Configuration is valid"

echo "==> 4. Starting hardened container and probing healthz + Web UI"
docker run -d --name "$APP_NAME" \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /tmp:rw,noexec,nosuid,size=16m \
  -v "$WORKDIR/data:/data:rw" \
  -p "127.0.0.1:${HOST_PORT}:8318" \
  "$IMAGE" >/dev/null

READY=0
for _ in $(seq 1 30); do
  if body="$(curl -fsS "http://127.0.0.1:${HOST_PORT}/healthz" 2>/dev/null)"; then
    if echo "$body" | grep -q '"status":"ok"'; then
      READY=1
      break
    fi
  fi
  sleep 1
done
test "$READY" = "1"

IDLE_MEM="$(docker stats --no-stream --format '{{.MemUsage}}' "$APP_NAME")"
echo "==> Idle memory: ${IDLE_MEM}"

curl -fsS "http://127.0.0.1:${HOST_PORT}/" | grep -q "Codex Proxy Console"
test "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:${HOST_PORT}/api/status")" = "401"
test "$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:${HOST_PORT}/v1/models")" = "401"

echo "==> 5. Verifying Web auth, account persistence, and graceful SIGTERM shutdown"
COOKIE_JAR="$WORKDIR/cookies.txt"
curl -fsS -c "$COOKIE_JAR" -X POST "http://127.0.0.1:${HOST_PORT}/api/auth/login" \
  -H "Content-Type: application/json" \
  -d '{"password":"ci-secret-api-key"}' >/dev/null

curl -fsS -b "$COOKIE_JAR" -X POST "http://127.0.0.1:${HOST_PORT}/api/accounts/import" \
  -H "Content-Type: application/json" \
  -d '{"tokens":{"account_id":"ci-acc-1","access_token":"ci-access-1","refresh_token":"ci-refresh-1"}}' >/dev/null

curl -fsS -b "$COOKIE_JAR" -X POST "http://127.0.0.1:${HOST_PORT}/api/accounts/ci-acc-1/disable" >/dev/null
curl -fsS -b "$COOKIE_JAR" "http://127.0.0.1:${HOST_PORT}/api/accounts" | grep -q '"status":"disabled"'

# Graceful SIGTERM stop
docker stop -t 10 "$APP_NAME" >/dev/null
EXIT_CODE="$(docker inspect --format '{{.State.ExitCode}}' "$APP_NAME")"
test "$EXIT_CODE" = "0"
docker rm -f "$APP_NAME" >/dev/null

# Recreate and verify persistence across restarts
docker run -d --name "$APP_NAME" \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /tmp:rw,noexec,nosuid,size=16m \
  -v "$WORKDIR/data:/data:rw" \
  -p "127.0.0.1:${HOST_PORT}:8318" \
  "$IMAGE" >/dev/null

READY=0
for _ in $(seq 1 30); do
  if curl -fsS "http://127.0.0.1:${HOST_PORT}/healthz" >/dev/null 2>&1; then
    READY=1
    break
  fi
  sleep 1
done
test "$READY" = "1"

curl -fsS -H "Authorization: Bearer ci-secret-api-key" "http://127.0.0.1:${HOST_PORT}/api/accounts" | grep -q '"ci-acc-1"'

if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Container Verification (${IMAGE})"
    echo "- Image size: **${IMG_MIB} MiB**"
    echo "- Idle memory: \`${IDLE_MEM}\`"
    echo "- Verified: pure scratch layout, non-root \`65532:65532\`, \`config check\`, Web UI + Auth, account persistence across restart, graceful \`SIGTERM\` exit (${EXIT_CODE})."
  } >> "$GITHUB_STEP_SUMMARY"
fi

echo "==> ALL DOCKER CONTAINER CHECKS PASSED"
