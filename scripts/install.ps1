# ---------------------------------------------------------------------------
# install.ps1 — one-command install/update of fgfs-neo from GitHub (Windows).
#
#   irm https://raw.githubusercontent.com/abassign/fgfs-neo/main/scripts/install.ps1 | iex
#
# Or from a checkout:
#   powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1
#
# Everything is built and run inside Docker: no Rust toolchain, no FlightGear
# build and no cargo/rustup are installed on the host. The Rust toolchain is the
# one in the builder image (kept in sync with rust-toolchain.toml) and is
# refreshed by `docker compose build --pull`.
#
# What it does:
#   1. checks Docker Desktop + the compose plugin (assumes Docker Desktop is
#      already installed and running — links in README.md section Docker);
#   2. gets/updates the repository (current checkout, else git clone / zip
#      download into $env:USERPROFILE\fgfs-neo);
#   3. refreshes the images: `docker compose pull ai` (Ollama) and
#      `docker compose build --pull` (base Rust image + workspace build);
#   4. runs the bootstrap container: downloads/updates fgdata, c172p and the
#      LOWI scenery bucket into .\data. The Ollama model is NOT downloaded
#      unless requested with -Ai or -AiModel;
#   5. starts the stack; the launcher is at http://localhost:8040/.
#
# Options:
#   -Dir DIR          checkout/install folder (default $env:USERPROFILE\fgfs-neo)
#   -Ai               also pull the recommended vision model (qwen3-vl:4b)
#   -AiModel NAME     also pull the Ollama model NAME
#   -NoAi             do not pull any model (default)
#   -NoData           skip the data bootstrap (build + start only)
#   -NoBuild          do not rebuild the image
#   -NoPull           do not pull base/Ollama image updates
#   -NoStart          stop after the bootstrap
#   -Gpu / -NoGpu     force / disable the GPU override for the AI service
#   -Port N           host port for the launcher (default 8040)
# ---------------------------------------------------------------------------
param(
    [string]$Dir = $(if ($env:FGFS_NEO_DIR) { $env:FGFS_NEO_DIR } else { Join-Path $env:USERPROFILE 'fgfs-neo' }),
    [string]$AiModel = $(if ($env:AI_MODEL) { $env:AI_MODEL } else { '' }),
    [switch]$Ai,
    [switch]$NoAi,
    [switch]$NoData,
    [switch]$NoBuild,
    [switch]$NoPull,
    [switch]$NoStart,
    [switch]$Gpu,
    [switch]$NoGpu,
    [int]$Port = $(if ($env:FGFS_NEO_PORT) { [int]$env:FGFS_NEO_PORT } else { 8040 })
)

$ErrorActionPreference = 'Stop'
$RepoUrl = if ($env:FGFS_NEO_REPO) { $env:FGFS_NEO_REPO } else { 'https://github.com/abassign/fgfs-neo.git' }
$ArchiveUrl = if ($env:FGFS_NEO_ARCHIVE) { $env:FGFS_NEO_ARCHIVE } else { 'https://github.com/abassign/fgfs-neo/archive/refs/heads/main.zip' }

function Die([string]$msg) {
    Write-Error "install.ps1: $msg"
    exit 1
}

if ($Ai) { $AiModel = 'qwen3-vl:4b' }
if ($NoAi) { $AiModel = '' }

# --- 1. Docker ---------------------------------------------------------------
if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {
    Die "Docker not found. Install Docker Desktop first (see README.md section Docker) and restart the terminal."
}
docker compose version *> $null
if ($LASTEXITCODE -ne 0) {
    Die "Docker Compose (v2 plugin) not found. It ships with Docker Desktop; see README.md section Docker."
}
docker info *> $null
if ($LASTEXITCODE -ne 0) {
    Die "The Docker daemon is not running: start Docker Desktop and wait for the whale icon to settle."
}

# --- 2. repository -----------------------------------------------------------
if ((Test-Path .\Cargo.toml) -and (Test-Path .\crates\fg-launcher)) {
    $WorkDir = (Get-Location).Path
    Write-Host "install.ps1: using the current checkout: $WorkDir"
    if (-not $NoPull -and (Test-Path (Join-Path $WorkDir '.git')) -and (Get-Command git -ErrorAction SilentlyContinue)) {
        git -C $WorkDir pull --ff-only
        if ($LASTEXITCODE -ne 0) { Write-Host 'install.ps1: checkout not updated (local changes or offline)' -ForegroundColor Yellow }
    }
} else {
    if (-not (Test-Path $Dir)) { New-Item -ItemType Directory -Path $Dir -Force | Out-Null }
    if (Test-Path (Join-Path $Dir 'Cargo.toml')) {
        $WorkDir = $Dir
        Write-Host "install.ps1: using $WorkDir"
    } elseif (Get-Command git -ErrorAction SilentlyContinue) {
        if (Test-Path (Join-Path $Dir '.git')) {
            Write-Host "install.ps1: updating $Dir"
            git -C $Dir pull --ff-only
        } else {
            Write-Host "install.ps1: cloning $RepoUrl into $Dir"
            git clone --depth 1 $RepoUrl $Dir
        }
        $WorkDir = $Dir
    } else {
        Write-Host "install.ps1: git not found, downloading $ArchiveUrl"
        $zip = Join-Path $env:TEMP 'fgfs-neo-main.zip'
        Invoke-WebRequest -Uri $ArchiveUrl -OutFile $zip
        $tmp = Join-Path $env:TEMP 'fgfs-neo-unzip'
        if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
        Expand-Archive -Path $zip -DestinationPath $tmp -Force
        $inner = Get-ChildItem -Path $tmp -Directory | Select-Object -First 1
        Copy-Item -Path (Join-Path $inner.FullName '*') -Destination $Dir -Recurse -Force
        $WorkDir = $Dir
    }
}
Set-Location $WorkDir

$env:AI_MODEL = $AiModel
$env:FGFS_NEO_PORT = "$Port"

# --- GPU prerequisite (only matters when an AI model is pulled) -------------
# The vision model needs a GPU with at least 8 GB of VRAM to be usable.
$Compose = @('compose')
if (-not $NoGpu -and ($Gpu -or $AiModel)) {
    $GpuAvailable = $false
    if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) {
        try {
            $vram = [int](nvidia-smi --query-gpu=memory.total --format=csv,noheader,nounits | Sort-Object -Descending | Select-Object -First 1)
        } catch { $vram = 0 }
        if ($vram -ge 8192) {
            $GpuAvailable = $true
            Write-Host "install.ps1: NVIDIA GPU detected ($vram MB VRAM): enabling the GPU override"
        } elseif ($vram -gt 0) {
            Write-Host "install.ps1: NVIDIA GPU detected but only $vram MB VRAM (< 8192 MB): the AI model will run on CPU (slow)" -ForegroundColor Yellow
        }
    }
    if ($Gpu) { $GpuAvailable = $true }
    if (-not $GpuAvailable) {
        Write-Host 'install.ps1: no NVIDIA GPU with >= 8 GB VRAM detected (see README.md section Docker): the AI model will run on CPU (slow)' -ForegroundColor Yellow
    }
    if ($GpuAvailable) {
        $Compose = @('compose', '-f', 'docker-compose.yml', '-f', 'docker-compose.gpu.yml')
    }
}

# --- 3. images: refresh base/Ollama, then build ------------------------------
if (-not $NoPull) {
    Write-Host 'install.ps1: refreshing the Ollama image (docker compose pull ai)'
    & docker @Compose pull ai
    if ($LASTEXITCODE -ne 0) { Write-Host 'install.ps1: could not refresh the Ollama image (offline?)' -ForegroundColor Yellow }
}
if (-not $NoBuild) {
    if (-not $NoPull) {
        Write-Host 'install.ps1: building the image (docker compose build --pull)'
        & docker @Compose build --pull
    } else {
        Write-Host 'install.ps1: building the image (docker compose build)'
        & docker @Compose build
    }
    if ($LASTEXITCODE -ne 0) { Die 'docker compose build failed' }
}

# --- 4. bootstrap (data; model only if requested) ---------------------------
if (-not $NoData) {
    $what = if ($AiModel) { "fgdata, c172p, LOWI scenery, AI model '$AiModel'" } else { 'fgdata, c172p, LOWI scenery; no AI model' }
    Write-Host "install.ps1: downloading/updating data ($what)"
    & docker @Compose --profile tools run --rm bootstrap
    if ($LASTEXITCODE -ne 0) { Die 'bootstrap failed' }
}

# --- 5. start ----------------------------------------------------------------
if (-not $NoStart) {
    & docker @Compose up -d ai fgfs-neo
    if ($LASTEXITCODE -ne 0) { Die 'docker compose up failed' }
    Write-Host ''
    Write-Host "fgfs-neo is up:  http://localhost:$Port/"
    if (-not $AiModel) {
        Write-Host '  AI model: none pulled yet - pull one later with:'
        Write-Host '    docker compose exec ai ollama pull qwen3-vl:4b'
    }
    Write-Host '  logs:    docker compose logs -f fgfs-neo'
    Write-Host '  update:  rerun .\scripts\install.ps1'
    Write-Host '  stop:    docker compose down'
}
