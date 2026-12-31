#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# bootstrap-data.sh — download the external inputs the renderer needs.
#
# Runs inside the container (or on a Linux host with git+curl):
#   1. fgdata  — FlightGear data tree, sparse checkout (~1.4 GB instead of the
#                full ~9 GB) with the folders the renderer reads;
#   2. scenery — the LOWI TerraSync bucket (Terrain/e010n40/e011n47);
#   3. AI model — pulled into the local Ollama service only when `AI_MODEL` is
#                set (empty by default: Ollama stays up with no model).
#
# Everything lands in DATA_DIR (default /data), a host bind-mount, so it is
# downloaded once. Env:
#   DATA_DIR, FGDATA_REPO, SKIP_FGDATA, SCENERY_DIR, TERRASYNC_BUCKETS,
#   AIRCRAFT_REPOS (space-separated git URLs cloned into /data/aircraft;
#                  default: the c172p stock aircraft),
#   AI_URL, AI_MODEL (empty = skip the AI model pull).
# ---------------------------------------------------------------------------
set -euo pipefail

DATA_DIR=${DATA_DIR:-/data}
FGDATA_DIR=$DATA_DIR/fgdata
SCENERY_DIR=${SCENERY_DIR:-$DATA_DIR/scenery}
AIRCRAFT_DIR=${AIRCRAFT_DIR:-$DATA_DIR/aircraft}
FGDATA_REPO=${FGDATA_REPO:-https://gitlab.com/flightgear/fgdata.git}
# Folders the renderer/launcher read from fgdata.
SPARSE=(Aircraft Airports Huds Input Materials Models Nasal Textures Translations gui Shaders)

log() { printf '\n[bootstrap] %s\n' "$*"; }

mkdir -p "$DATA_DIR" "$SCENERY_DIR" "$AIRCRAFT_DIR" "$DATA_DIR/models"

# --- 1. fgdata ---------------------------------------------------------------
if [[ -n ${SKIP_FGDATA:-} ]]; then
    log "fgdata: skipped (SKIP_FGDATA)"
else
    if [[ ! -d $FGDATA_DIR/.git ]]; then
        log "fgdata: sparse checkout from $FGDATA_REPO (this can take a few minutes)"
        mkdir -p "$FGDATA_DIR"
        git clone --depth 1 --filter=blob:none --sparse "$FGDATA_REPO" "$FGDATA_DIR"
    else
        log "fgdata: already present in $FGDATA_DIR (updating)"
        git -C "$FGDATA_DIR" pull --ff-only || log "fgdata: update skipped (local changes or offline)"
    fi
    git -C "$FGDATA_DIR" sparse-checkout set "${SPARSE[@]}"
    git -C "$FGDATA_DIR" checkout
    log "fgdata: ready in $FGDATA_DIR"
fi

# --- aircraft ---------------------------------------------------------------
# The stock c172p is its own repository (fgdata no longer ships it); more can
# be added with a space-separated list in AIRCRAFT_REPOS (empty = none).
for repo in ${AIRCRAFT_REPOS-https://github.com/c172p-team/c172p.git}; do
    name=$(basename "$repo" .git)
    if [[ -d $AIRCRAFT_DIR/$name ]]; then
        log "aircraft $name: already present (updating)"
        git -C "$AIRCRAFT_DIR/$name" pull --ff-only || log "aircraft $name: update skipped"
    else
        log "aircraft $name: cloning $repo"
        git clone --depth 1 "$repo" "$AIRCRAFT_DIR/$name"
    fi
done

# --- 2. scenery (TerraSync) --------------------------------------------------
log "scenery: downloading TerraSync bucket(s) '${TERRASYNC_BUCKETS:-Terrain/e010n40/e011n47}'"
SCENERY_DIR=$SCENERY_DIR /app/scripts/fetch-terrascenery.sh ${TERRASYNC_BUCKETS:-Terrain/e010n40/e011n47}

# --- 3. AI model (Ollama) ----------------------------------------------------
AI_URL=${AI_URL:-http://ai:11434}
AI_MODEL=${AI_MODEL:-}
if [[ -z $AI_MODEL ]]; then
    log "AI: no AI_MODEL set, skipping the model download (the Ollama service stays up with no model)"
    log "AI: pull a model later with: docker compose exec ai ollama pull qwen3-vl:4b"
else
    log "AI: waiting for the Ollama service at $AI_URL ..."
    for _ in $(seq 1 60); do
        if curl -fsS "$AI_URL/api/tags" >/dev/null 2>&1; then
            break
        fi
        sleep 2
    done
    if ! curl -fsS "$AI_URL/api/tags" >/dev/null 2>&1; then
        echo "[bootstrap] AI: Ollama not reachable at $AI_URL (is the 'ai' service up?)" >&2
        exit 1
    fi
    log "AI: pulling model '$AI_MODEL' (this can take a few minutes)"
    curl -fsS -X POST "$AI_URL/api/pull" \
        -H 'Content-Type: application/json' \
        -d "{\"model\":\"$AI_MODEL\",\"stream\":false}"
    log "AI: model '$AI_MODEL' ready"
fi

log "bootstrap complete: $DATA_DIR"
