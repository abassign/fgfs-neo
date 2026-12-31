#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# docker-entrypoint.sh — entrypoint of the fgfs-neo image.
#
#   launcher    start fg-launcher (127.0.0.1:8041) behind a TCP proxy on
#               0.0.0.0:8040, so the page is reachable from Windows/macOS/Linux
#   bootstrap   download the external data (fgdata, scenery, AI model)
#   shell       interactive shell inside the container
#   <command>   exec the command as-is (e.g. fgviewer --help)
# ---------------------------------------------------------------------------
set -euo pipefail

case "${1:-launcher}" in
    launcher)
        if [[ ! -d ${FG_ROOT:-/data/fgdata}/Aircraft ]]; then
            echo "fgfs-neo: ${FG_ROOT:-/data/fgdata}/Aircraft is missing — run the bootstrap first:"
            echo "fgfs-neo:   docker compose --profile tools run --rm bootstrap"
        fi

        # The launcher binds 127.0.0.1 only; socat exposes it on the container
        # interface without changing the Rust code.
        /app/target/release/fg-launcher --port 8041 --open=false &
        launcher_pid=$!
        socat TCP-LISTEN:8040,bind=0.0.0.0,fork,reuseaddr TCP:127.0.0.1:8041 &
        proxy_pid=$!

        cleanup() {
            kill "$launcher_pid" "$proxy_pid" 2>/dev/null || true
        }
        trap cleanup TERM INT

        wait -n "$launcher_pid" "$proxy_pid" || true
        cleanup
        ;;
    bootstrap)
        shift
        exec /app/scripts/bootstrap-data.sh "$@"
        ;;
    shell)
        exec bash
        ;;
    *)
        exec "$@"
        ;;
esac
