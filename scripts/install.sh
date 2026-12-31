#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# install.sh — one-command install/update of fgfs-neo from GitHub
#              (Linux / macOS).
#
#   curl -fsSL https://raw.githubusercontent.com/abassign/fgfs-neo/main/scripts/install.sh | bash
#
# Everything is built and run inside Docker: no Rust toolchain, no FlightGear
# build and no cargo/rustup are installed on the host. The Rust toolchain is the
# one in the builder image (`rust:1.99.1-bookworm`, kept in sync with
# `rust-toolchain.toml`) and is refreshed by `docker compose build --pull`.
#
# What it does:
#   1. checks Docker + the compose plugin (assumes Docker is already installed
#      and running — links in README.md §Docker);
#   2. gets/updates the repository (uses the current checkout if there is one,
#      else clones/downloads it into $FGFS_NEO_DIR, default ~/fgfs-neo);
#   3. refreshes the images: `docker compose pull ai` (Ollama) and
#      `docker compose build --pull` (base Rust image + workspace build);
#   4. runs the bootstrap container: downloads/updates fgdata, c172p and the
#      LOWI scenery bucket into ./data. The Ollama model is **not** downloaded
#      unless requested with --ai / --ai-model;
#   5. starts the stack; the launcher is at http://localhost:8040/.
#
# Options / env:
#   --dir DIR         checkout/install folder (default ~/fgfs-neo)
#   --ai              also pull the recommended vision model (qwen3-vl:4b)
#   --ai-model NAME   also pull the Ollama model NAME (implies a model pull)
#   --no-ai           do not pull any model (default)
#   --no-data         skip the data bootstrap (build + start only)
#   --no-build        do not rebuild the image
#   --no-pull         do not pull base/Ollama image updates
#   --no-start        stop after the bootstrap
#   --gpu             force the Ollama GPU override (default: auto-detect)
#   --no-gpu          never use the GPU override (AI on CPU)
#   FGFS_NEO_PORT     host port for the launcher (default 8040)
#   AI_MODEL          same as --ai-model (empty = no model download, default)
#   FGFS_NEO_REPO     git URL (default https://github.com/abassign/fgfs-neo.git)
#   FGFS_NEO_ARCHIVE  tarball URL used when git is not available
# ---------------------------------------------------------------------------
set -euo pipefail

REPO_URL=${FGFS_NEO_REPO:-https://github.com/abassign/fgfs-neo.git}
ARCHIVE_URL=${FGFS_NEO_ARCHIVE:-https://github.com/abassign/fgfs-neo/archive/refs/heads/main.tar.gz}
DEST=${FGFS_NEO_DIR:-$HOME/fgfs-neo}
AI_MODEL=${AI_MODEL:-}
DO_DATA=1
DO_BUILD=1
DO_START=1
DO_PULL=1
GPU_MODE=auto
REQUESTED=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dir) DEST=$2; shift 2 ;;
        --ai) AI_MODEL=qwen3-vl:4b; REQUESTED=1; shift ;;
        --ai-model) AI_MODEL=$2; REQUESTED=1; shift 2 ;;
        --no-ai) AI_MODEL=""; shift ;;
        --no-data) DO_DATA=0; shift ;;
        --no-build) DO_BUILD=0; shift ;;
        --no-pull) DO_PULL=0; shift ;;
        --no-start) DO_START=0; shift ;;
        --gpu) GPU_MODE=1; shift ;;
        --no-gpu) GPU_MODE=0; shift ;;
        -h|--help) sed -n '2,42p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "install.sh: unknown option: $1" >&2; exit 2 ;;
    esac
done

die() { echo "install.sh: $*" >&2; exit 1; }

# --- 1. Docker ---------------------------------------------------------------
command -v docker >/dev/null 2>&1 \
    || die "Docker not found — install Docker Desktop/Engine first (see README.md §Docker)"
docker compose version >/dev/null 2>&1 \
    || die "Docker Compose (v2 plugin) not found — it ships with Docker Desktop; see README.md §Docker"
docker info >/dev/null 2>&1 \
    || die "the Docker daemon is not running — start Docker Desktop (or 'sudo systemctl start docker')"

# --- 2. repository -----------------------------------------------------------
if [[ -f ./Cargo.toml && -d ./crates/fg-launcher ]]; then
    DIR=$(pwd)
    echo "install.sh: using the current checkout: $DIR"
    if [[ $DO_PULL == 1 && -d $DIR/.git ]]; then
        git -C "$DIR" pull --ff-only || echo "install.sh: checkout not updated (local changes or offline)" >&2
    fi
else
    DIR=$DEST
    mkdir -p "$(dirname "$DIR")"
    if command -v git >/dev/null 2>&1; then
        if [[ -d $DIR/.git ]]; then
            echo "install.sh: updating $DIR"
            git -C "$DIR" pull --ff-only
        else
            echo "install.sh: cloning $REPO_URL into $DIR"
            git clone --depth 1 "$REPO_URL" "$DIR"
        fi
    elif [[ -f $DIR/Cargo.toml ]]; then
        echo "install.sh: using $DIR"
    else
        echo "install.sh: git not found, downloading $ARCHIVE_URL"
        mkdir -p "$DIR"
        curl -fsSL "$ARCHIVE_URL" | tar -xz --strip-components=1 -C "$DIR"
    fi
fi
cd "$DIR"

export AI_MODEL FGFS_NEO_PORT=${FGFS_NEO_PORT:-8040}

# --- GPU prerequisite (only matters when an AI model is pulled) -------------
# The vision model needs a GPU with at least 8 GB of VRAM to be usable. The
# renderer itself is CPU/software Vulkan by default, so the GPU is for Ollama.
COMPOSE=(docker compose)
if [[ $GPU_MODE != 0 ]] && { [[ $GPU_MODE == 1 ]] || [[ -n $AI_MODEL ]]; }; then
    if command -v nvidia-smi >/dev/null 2>&1; then
        vram_mb=$(nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits 2>/dev/null | sort -rn | head -1 || true)
        if [[ ${vram_mb:-0} =~ ^[0-9]+$ ]] && ((vram_mb >= 8192)); then
            echo "install.sh: NVIDIA GPU detected (${vram_mb} MB VRAM): enabling the GPU override"
            COMPOSE=(docker compose -f docker-compose.yml -f docker-compose.gpu.yml)
        else
            echo "install.sh: NVIDIA GPU detected but only ${vram_mb:-0} MB VRAM (< 8192 MB): the AI model will run on CPU (slow)" >&2
        fi
    else
        echo "install.sh: no NVIDIA GPU detected (the AI model needs >= 8 GB VRAM, see README.md §Docker); it will run on CPU (slow)" >&2
    fi
fi
if [[ $GPU_MODE == 1 ]]; then
    COMPOSE=(docker compose -f docker-compose.yml -f docker-compose.gpu.yml)
fi

# --- 3. images: refresh base/Ollama, then build ------------------------------
if ((DO_PULL)); then
    echo "install.sh: refreshing the Ollama image (docker compose pull ai)"
    "${COMPOSE[@]}" pull ai || echo "install.sh: could not refresh the Ollama image (offline?)" >&2
fi
if ((DO_BUILD)); then
    if ((DO_PULL)); then
        echo "install.sh: building the image (docker compose build --pull)"
        "${COMPOSE[@]}" build --pull
    else
        echo "install.sh: building the image (docker compose build)"
        "${COMPOSE[@]}" build
    fi
fi

# --- 4. bootstrap (data; model only if requested) ---------------------------
if ((DO_DATA)); then
    if [[ -n $AI_MODEL ]]; then
        echo "install.sh: downloading/updating data (fgdata, c172p, LOWI scenery, AI model '$AI_MODEL')"
    else
        echo "install.sh: downloading/updating data (fgdata, c172p, LOWI scenery; no AI model)"
    fi
    "${COMPOSE[@]}" --profile tools run --rm bootstrap
fi

# --- 5. start ----------------------------------------------------------------
if ((DO_START)); then
    "${COMPOSE[@]}" up -d ai fgfs-neo
    echo
    echo "fgfs-neo is up:  http://localhost:${FGFS_NEO_PORT}/"
    if [[ -z $AI_MODEL ]]; then
        echo "  AI model: none pulled yet — pull one later with:"
        echo "    docker compose exec ai ollama pull qwen3-vl:4b"
    fi
    echo "  logs:    docker compose logs -f fgfs-neo"
    echo "  update:  rerun ./scripts/install.sh"
    echo "  stop:    docker compose down"
fi
