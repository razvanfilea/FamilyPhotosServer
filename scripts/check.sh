#!/usr/bin/env bash
# Runs every check before a merge, stopping at the first failure.
# Usage: scripts/check.sh [--port N] [--firefox] [--no-e2e]
#   --port N    e2e server port (default 8081)
#   --firefox   also run the e2e suite in Firefox; its failures are reported but not fatal
#   --no-e2e    skip the e2e suite
# Without DATABASE_URL (never read from .env) it uses a fresh <cargo target dir>/fp-check.sqlite.
set -euo pipefail
cd "$(dirname "$0")/.."

firefox=0 e2e=1
while [[ $# -gt 0 ]]; do
    case "$1" in
        --port) export FP_E2E_PORT="${2:?--port needs a value}"; shift ;;
        --firefox) firefox=1 ;;
        --no-e2e) e2e=0 ;;
        *) sed -n '3,6p' "$0" >&2; exit 2 ;;
    esac
    shift
done

if [[ -z "${DATABASE_URL:-}" ]]; then
    db="$(cargo metadata --format-version 1 --no-deps | node -p 'JSON.parse(require("fs").readFileSync(0)).target_directory')/fp-check.sqlite"
    rm -f "$db" "$db-shm" "$db-wal"
    export DATABASE_URL="sqlite:$db"
    sqlx database create
    sqlx migrate run
fi

logs="$(mktemp -d "${TMPDIR:-/tmp}/fp-check.XXXXXX")"
step() {
    local name="$1"; shift
    echo "==> $name"
    if ! "$@" >"$logs/$name.log" 2>&1; then
        tail -n 40 "$logs/$name.log" >&2
        echo "FAILED: $name (log: $logs/$name.log)" >&2
        exit 1
    fi
}

step build cargo build
step test cargo test
step clippy cargo clippy --all-targets -- -D warnings
step fmt cargo fmt --check
step sqlx cargo sqlx prepare --check
step css bash -c 'rm -f assets/css/main.css && npm run prod'
step typecheck npm run typecheck
step knip npm run knip
step unit npm run test:unit
if [[ $e2e -eq 1 ]]; then
    step e2e npm run test
    if [[ $firefox -eq 1 ]]; then
        echo "==> e2e in Firefox"
        FP_E2E_FIREFOX=1 npm run test -- --project=firefox >"$logs/firefox.log" 2>&1 ||
            { echo "Firefox failures (not fatal):"; grep -E '^\s+[0-9]+\) ' "$logs/firefox.log" | sort -u; }
    fi
fi
grep -hE '^test result:|^\s+[0-9]+ (passed|failed|flaky|skipped)' "$logs"/{test,unit,e2e,firefox}.log 2>/dev/null || true
echo "OK (logs: $logs)"
