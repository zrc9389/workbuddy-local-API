#!/usr/bin/env bash
set -euo pipefail

URL="${1:-http://127.0.0.1:27863/healthz}"
RESP="$(curl -fsS --max-time 5 "$URL")" || {
  echo "[healthcheck] FAIL: unable to reach $URL" >&2
  exit 1
}

if ! echo "$RESP" | grep -q '"ok":true'; then
  echo "[healthcheck] FAIL: ok!=true ($RESP)" >&2
  exit 1
fi

if ! echo "$RESP" | grep -q '"disk_guard_ok":true'; then
  echo "[healthcheck] FAIL: disk_guard_ok!=true ($RESP)" >&2
  exit 1
fi

RSS_BYTES="$(echo "$RESP" | sed -n 's/.*"rss_bytes":\([0-9]*\).*/\1/p')"
if [[ -n "$RSS_BYTES" ]]; then
  RSS_MB="$(awk -v b="$RSS_BYTES" 'BEGIN { printf "%.2f", b / 1048576 }')"
  echo "[healthcheck] OK · RSS=${RSS_MB} MB · $RESP"
else
  echo "[healthcheck] OK · $RESP"
fi
