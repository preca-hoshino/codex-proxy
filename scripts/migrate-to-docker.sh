#!/usr/bin/env bash
set -euo pipefail

# ==============================================================================
# Codex Proxy: Host systemd binary (/opt/codex-proxy) -> Docker Compose (/docker/codex-proxy)
# ==============================================================================

SOURCE_DIR="${1:-/opt/codex-proxy}"
TARGET_DIR="${2:-/docker/codex-proxy}"
SERVICE_NAME="${3:-codex-proxy.service}"
TARGET_TAG="${4:-latest}"
BACKUP_DIR="${SOURCE_DIR}_backup_$(date +%Y%m%d_%H%M%S)"
IMAGE_REF="ghcr.io/preca-hoshino/codex-proxy:${TARGET_TAG}"

if [ "$(id -u)" -ne 0 ]; then
  SUDO="sudo"
else
  SUDO=""
fi

echo "===> 1. Checking Docker & pre-pulling ${IMAGE_REF}..."
if ! command -v docker >/dev/null 2>&1 || ! docker compose version >/dev/null 2>&1; then
  echo "[ERROR] Docker or Docker Compose V2 is not available!" >&2
  exit 1
fi
$SUDO docker pull "${IMAGE_REF}"

echo "===> 2. Backing up ${SOURCE_DIR} -> ${BACKUP_DIR}..."
if [ -d "${SOURCE_DIR}" ]; then
  $SUDO cp -a "${SOURCE_DIR}" "${BACKUP_DIR}"
  echo "Backup created: ${BACKUP_DIR}"
else
  echo "[ERROR] Source directory ${SOURCE_DIR} not found!" >&2
  exit 1
fi

echo "===> 3. Stopping and disabling systemd service (${SERVICE_NAME})..."
if $SUDO systemctl is-active --quiet "${SERVICE_NAME}" 2>/dev/null; then
  $SUDO systemctl stop "${SERVICE_NAME}"
fi
if $SUDO systemctl is-enabled --quiet "${SERVICE_NAME}" 2>/dev/null; then
  $SUDO systemctl disable "${SERVICE_NAME}"
fi
echo "Systemd service stopped and disabled."

echo "===> 4. Creating ${TARGET_DIR} layout..."
$SUDO mkdir -p "${TARGET_DIR}/data" "${TARGET_DIR}/examples"

for f in config.toml accounts.json; do
  if [ -f "${SOURCE_DIR}/${f}" ]; then
    echo "Copying ${SOURCE_DIR}/${f} -> ${TARGET_DIR}/data/${f}"
    $SUDO cp -a "${SOURCE_DIR}/${f}" "${TARGET_DIR}/data/${f}"
  fi
done

if [ -f "${SOURCE_DIR}/config.example.toml" ]; then
  $SUDO cp -a "${SOURCE_DIR}/config.example.toml" "${TARGET_DIR}/examples/config.example.toml"
fi

echo "===> 5. Adapting ${TARGET_DIR}/data/config.toml for container..."
CONFIG_FILE="${TARGET_DIR}/data/config.toml"
if [ -f "${CONFIG_FILE}" ]; then
  if grep -q 'host = "127.0.0.1"' "${CONFIG_FILE}"; then
    $SUDO sed -i 's/host = "127.0.0.1"/host = "0.0.0.0"/' "${CONFIG_FILE}"
  fi
  if grep -q 'accounts_file = "accounts.json"' "${CONFIG_FILE}"; then
    $SUDO sed -i 's|accounts_file = "accounts.json"|accounts_file = "/data/accounts.json"|' "${CONFIG_FILE}"
  fi
  if ! grep -q '^enable_web' "${CONFIG_FILE}"; then
    $SUDO sed -i '/^\[server\]/a enable_web = true' "${CONFIG_FILE}"
  fi
fi

echo "===> 6. Setting permissions for container user (UID 65532)..."
$SUDO chown -R 65532:65532 "${TARGET_DIR}/data"
$SUDO chmod 700 "${TARGET_DIR}/data"
$SUDO chmod 600 "${TARGET_DIR}/data/"* 2>/dev/null || true

echo "===> 7. Writing ${TARGET_DIR}/.env and ${TARGET_DIR}/docker-compose.yml..."
echo "CODEX_PROXY_TAG=${TARGET_TAG}" | $SUDO tee "${TARGET_DIR}/.env" >/dev/null
$SUDO chmod 600 "${TARGET_DIR}/.env"

USE_1PANEL_NET=false
if $SUDO docker network inspect 1panel-network >/dev/null 2>&1; then
  USE_1PANEL_NET=true
fi

if [ "${USE_1PANEL_NET}" = "true" ]; then
  $SUDO tee "${TARGET_DIR}/docker-compose.yml" >/dev/null << 'YAML'
services:
  codex-proxy:
    image: ghcr.io/preca-hoshino/codex-proxy:${CODEX_PROXY_TAG:-latest}
    container_name: codex-proxy
    restart: unless-stopped
    stop_grace_period: 30s
    ports:
      - "0.0.0.0:8318:8318"
    networks:
      - 1panel-network
    user: "65532:65532"
    read_only: true
    security_opt:
      - no-new-privileges:true
    cap_drop:
      - ALL
    tmpfs:
      - /tmp:rw,noexec,nosuid,size=16m
    volumes:
      - ./data:/data:rw
      - /etc/timezone:/etc/timezone:ro
      - /etc/localtime:/etc/localtime:ro
      - /etc/ssl/certs:/etc/ssl/certs:ro
      - /usr/local/share/ca-certificates:/usr/local/share/ca-certificates:ro
    extra_hosts:
      - "host.docker.internal:host-gateway"
    environment:
      CODEX_PROXY_API_KEY: ${CODEX_PROXY_API_KEY:-}
      CODEX_PROXY_WEB_PASSWORD: ${CODEX_PROXY_WEB_PASSWORD:-}
    deploy:
      resources:
        limits:
          cpus: "1.0"
          memory: 256M
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"

networks:
  1panel-network:
    external: true
YAML
else
  $SUDO tee "${TARGET_DIR}/docker-compose.yml" >/dev/null << 'YAML'
services:
  codex-proxy:
    image: ghcr.io/preca-hoshino/codex-proxy:${CODEX_PROXY_TAG:-latest}
    container_name: codex-proxy
    restart: unless-stopped
    stop_grace_period: 30s
    ports:
      - "0.0.0.0:8318:8318"
    user: "65532:65532"
    read_only: true
    security_opt:
      - no-new-privileges:true
    cap_drop:
      - ALL
    tmpfs:
      - /tmp:rw,noexec,nosuid,size=16m
    volumes:
      - ./data:/data:rw
      - /etc/timezone:/etc/timezone:ro
      - /etc/localtime:/etc/localtime:ro
      - /etc/ssl/certs:/etc/ssl/certs:ro
      - /usr/local/share/ca-certificates:/usr/local/share/ca-certificates:ro
    extra_hosts:
      - "host.docker.internal:host-gateway"
    environment:
      CODEX_PROXY_API_KEY: ${CODEX_PROXY_API_KEY:-}
      CODEX_PROXY_WEB_PASSWORD: ${CODEX_PROXY_WEB_PASSWORD:-}
    deploy:
      resources:
        limits:
          cpus: "1.0"
          memory: 256M
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
YAML
fi
$SUDO chmod 600 "${TARGET_DIR}/docker-compose.yml"

echo "===> 8. Validating configuration and starting container..."
cd "${TARGET_DIR}"
$SUDO docker compose run --rm codex-proxy --config /data/config.toml config check
$SUDO docker compose up -d

for i in $(seq 1 15); do
  if curl -fsS http://127.0.0.1:8318/healthz; then
    echo ""
    echo "===> Migration complete! Codex Proxy container is healthy."
    exit 0
  fi
  sleep 2
done

echo "[ERROR] Container health check failed!" >&2
$SUDO docker compose logs --tail=50 codex-proxy || true
exit 1
