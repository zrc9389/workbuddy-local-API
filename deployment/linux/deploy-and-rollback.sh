#!/usr/bin/env bash
# WorkBuddy Rust 4.0 local-only Linux deployment & instant rollback helper.
# Strictly binds 127.0.0.1 (no public exposure, no gateway API key).
#
# Usage:
#   ./deploy-and-rollback.sh --deploy <wb-app-bin> <web-dir> [legacy-data-dir]
#   ./deploy-and-rollback.sh --rollback [backup-dir]
set -euo pipefail

APP_ROOT="/opt/workbuddy-v4"
BIN_DIR="$APP_ROOT/bin"
DATA_DIR="$APP_ROOT/data"
WEB_DIR="$APP_ROOT/web"
BACKUP_ROOT="$APP_ROOT/backups"
UNIT_NAME="workbuddy-v4.service"
UNIT_PATH="/etc/systemd/system/$UNIT_NAME"
LEGACY_UNIT="workbuddy-local.service"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

rollback() {
  local bdir="${1:-}"
  echo "[rollback] Stopping $UNIT_NAME..."
  systemctl stop "$UNIT_NAME" 2>/dev/null || true
  systemctl disable "$UNIT_NAME" 2>/dev/null || true

  if [[ -n "$bdir" && -d "$bdir" ]]; then
    if [[ -f "$bdir/wb-app.prev" ]]; then
      cp -f "$bdir/wb-app.prev" "$BIN_DIR/wb-app"
      chmod 755 "$BIN_DIR/wb-app"
      echo "[rollback] Restored previous wb-app binary from $bdir"
    fi
  fi

  if systemctl list-unit-files "$LEGACY_UNIT" --no-legend 2>/dev/null | grep -q "$LEGACY_UNIT"; then
    echo "[rollback] Re-enabling legacy $LEGACY_UNIT..."
    systemctl enable --now "$LEGACY_UNIT"
    echo "[rollback] Legacy service restarted."
  else
    echo "[rollback] Legacy unit $LEGACY_UNIT not found; stopped $UNIT_NAME only."
  fi
}

deploy() {
  local new_bin="${1:?missing wb-app binary path}"
  local new_web="${2:?missing web directory path}"
  local legacy_data="${3:-}"
  local ts
  ts="$(date +%Y%m%d-%H%M%S)"
  local bdir="$BACKUP_ROOT/$ts"

  [[ -f "$new_bin" ]] || { echo "[deploy] ERROR: binary not found: $new_bin" >&2; exit 1; }
  [[ -d "$new_web" ]] || { echo "[deploy] ERROR: web dir not found: $new_web" >&2; exit 1; }

  mkdir -p "$BIN_DIR" "$DATA_DIR" "$WEB_DIR" "$bdir"

  if [[ -f "$BIN_DIR/wb-app" ]]; then
    cp -f "$BIN_DIR/wb-app" "$bdir/wb-app.prev"
  fi
  if [[ -d "$DATA_DIR" && -n "$(ls -A "$DATA_DIR" 2>/dev/null || true)" ]]; then
    tar -czf "$bdir/v4-data-backup.tar.gz" -C "$DATA_DIR" .
  fi
  if [[ -n "$legacy_data" && -d "$legacy_data" ]]; then
    tar -czf "$bdir/legacy-data-backup.tar.gz" -C "$legacy_data" .
    echo "[deploy] Backed up legacy data to $bdir/legacy-data-backup.tar.gz"
  fi

  # Stop legacy Go service before binding 127.0.0.1:27863
  if systemctl is-active --quiet "$LEGACY_UNIT" 2>/dev/null; then
    echo "[deploy] Stopping legacy $LEGACY_UNIT..."
    systemctl stop "$LEGACY_UNIT"
  fi

  install -m 755 "$new_bin" "$BIN_DIR/wb-app"
  rm -rf "$WEB_DIR.next"
  cp -a "$new_web" "$WEB_DIR.next"
  rm -rf "$WEB_DIR.prev"
  if [[ -d "$WEB_DIR" ]]; then
    mv "$WEB_DIR" "$WEB_DIR.prev"
  fi
  mv "$WEB_DIR.next" "$WEB_DIR"

  if [[ ! -f "$DATA_DIR/config.json" && -f "$SCRIPT_DIR/config.json.example" ]]; then
    install -m 600 "$SCRIPT_DIR/config.json.example" "$DATA_DIR/config.json"
  fi

  install -m 644 "$SCRIPT_DIR/$UNIT_NAME" "$UNIT_PATH"
  systemctl daemon-reload
  systemctl enable "$UNIT_NAME"
  systemctl restart "$UNIT_NAME"

  echo "[deploy] Waiting for local healthcheck..."
  local ok=0
  for _ in $(seq 1 10); do
    sleep 1
    if bash "$SCRIPT_DIR/healthcheck.sh" "http://127.0.0.1:27863/healthz"; then
      ok=1
      break
    fi
  done

  if [[ "$ok" -ne 1 ]]; then
    echo "[deploy] ERROR: healthcheck failed; triggering automatic rollback!" >&2
    rollback "$bdir"
    exit 1
  fi

  echo "[deploy] SUCCESS · WorkBuddy Rust 4.0 running on 127.0.0.1:27863 (backup: $bdir)"
}

case "${1:-}" in
  --deploy)
    shift
    deploy "$@"
    ;;
  --rollback)
    shift
    rollback "${1:-}"
    ;;
  *)
    echo "Usage: $0 --deploy <wb-app-bin> <web-dir> [legacy-data-dir] | --rollback [backup-dir]" >&2
    exit 2
    ;;
esac
