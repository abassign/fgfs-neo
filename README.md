# fgfs-neo — FlightGear 2026 renderer (Rust)

Nuovo renderer per FlightGear, sviluppato in parallelo al simulatore
FlightGear/OSG esistente. La direzione è quella descritta in
[`docs/renderer-2026.md`](docs/renderer-2026.md): **sim core di FG + renderer
Rust** (wgpu), con l'obiettivo di arrivare a un prodotto 2026 costruito con
l'AI, riusando il meglio di FG (JSBSim, Nasal, dati, algoritmi, shader).

Stato attuale: **F0** (fondamenta) + **F1** (terreno, statico) + **F2** in corso
(ponte sim: stato e animazioni live). Ci sono già due pipeline complete,
offscreen e deterministiche:

- AC3D (aerei) → scena → wgpu → PNG;
- BTG (scenery) → `decode_binobj` → OBJ → scena → wgpu → PNG.

## Repository e dati esterni

Questo repository è **solo** il workspace Rust: sorgenti, shader, docs, script,
asset di test (`assets/`) e riferimenti (`assets/reference/`). Non contiene il
simulatore FG, `fgdata`, i modelli degli aerei né i binari di SimGear/OSG: sono
input esterni. Il checkout può stare ovunque (`~/fgfs-neo` nella configurazione
di riferimento); l'albero FlightGear è `~/fgfs/new` — sorgenti, `build/`,
`install/` — oppure un clone ufficiale. Nulla di FG viene modificato: si legge e
si esegue soltanto.

Percorsi risolti a **run time** (`fg_sim::paths` nel codice, `scripts/env.sh` per
gli script), sempre sovrascrivibili da ambiente:

| variabile | default | cosa |
|---|---|---|
| `FG_PREFIX` | `~/fgfs/new/install/flightgear` | dove sta FG (`…/install/flightgear`) |
| `FG_ROOT` | `<prefix>/fgdata` | albero dati FG |
| `FG_TREE` | `<prefix>/../..` → `~/fgfs/new` | albero di lavoro FG: sorgenti, `run_fgfs.sh`, `test/` |
| `JSBSIM` | `<prefix>/bin/JSBSim` | il binario JSBSim (**C++**, quello del build FG) |
| `DECODE` | `<FG_TREE>/build/simgear/simgear/io/decode_binobj` | tile WS2 → OBJ |
| `SIMGEAR_DIR` | `<FG_TREE>/simgear` | sorgenti SimGear (oracolo Nasal) |
| `AIRCRAFT_ROOT` | `~/fgfs-airplane` | modelli degli aerei in uso |

Nessun percorso è compilato dentro i binari: spostare il checkout o l'albero FG
non richiede ricompilare (`--jsbsim`, `--fgdata`, `--aircraft-root` restano le
scorciatoie per un caso singolo).

Il log di lavoro del periodo OSG (`CHANGES.md`) e gli script A/B che guidano
FlightGear (`test/abshot.sh`) vivono **fuori** da questo repository, nell'albero
`FG_TREE`: i riferimenti `../docs/CHANGES.md` e `../test/abshot.sh` sono lì.

Licenza: GPL-2.0-or-later (vedi `LICENSE`), la stessa di FlightGear.

## Docker (Windows, macOS, Linux)

There is a container image with `fgviewer` and `fg-launcher`: the launcher is a
local web page, so a tester on Windows or macOS only needs Docker — no Rust
toolchain, no FlightGear build, nothing installed on the host. Rust itself is
built **inside** Docker (`rust:1.99.1-bookworm`, kept in sync with
`rust-toolchain.toml`); there is no `cargo`/`rustup` on the host and the host
environment is never modified. Everything external (fgdata, aircraft, scenery)
lives in the host folder `./data` and is downloaded/updated by the bootstrap;
the AI service (Ollama) is always running but **no model is downloaded** until
someone asks for one.

### 0. Prerequisites

- **Docker Desktop (Windows/macOS) or Docker Engine + Compose plugin (Linux),
  installed before this step and kept updated.** The install scripts only use
  `docker` and `docker compose`; they assume Docker is already installed and
  running (update it from Docker Desktop, or with your package manager on
  Linux). The image itself is Linux (`debian:bookworm-slim`) and works the same
  on Windows through Docker Desktop + WSL2.
- **Rust/compiler**: not required on the host (handled inside the Docker build).
- **AI service model (only if you pull one)**: a compact vision model needs a
  **GPU with at least 8 GB of VRAM** (recommended `qwen3-vl:4b`, ~3.3 GB, or
  `qwen2.5vl:3b`, ~3.2 GB). By default no model is downloaded and Ollama stays
  idle, so the stack starts fast even on a machine without a GPU. GPU
  acceleration for Ollama needs NVIDIA + Docker Desktop WSL2 GPU support on
  Windows, or NVIDIA Container Toolkit on Linux; **macOS Docker Desktop does
  not expose a GPU to Linux containers** (the model would run on CPU, slower).
- **Disk**: about 2.5 GB free for a minimal install (image + fgdata ~1.4 GB +
  c172p ~0.5 GB + LOWI scenery ~0.1 GB); add ~3.4 GB when you pull an AI model.
- **RAM**: 8 GB minimum, 16 GB recommended.

### 1. Install Docker

| system | what to install | link |
|---|---|---|
| **Windows** | Docker Desktop for Windows (requires WSL2) | <https://www.docker.com/products/docker-desktop/> |
| Windows | install guide / requirements | <https://docs.docker.com/desktop/setup/install/windows-install/> |
| Windows | WSL2 (only if Docker Desktop asks for it) | <https://learn.microsoft.com/windows/wsl/install> |
| Windows | GPU in containers (WSL2, NVIDIA driver) | <https://docs.docker.com/desktop/features/gpu/> |
| **macOS** | Docker Desktop for Mac (Apple Silicon or Intel) | <https://docs.docker.com/desktop/setup/install/mac-install/> |
| macOS | download page | <https://www.docker.com/products/docker-desktop/> |
| **Linux** | Docker Engine | <https://docs.docker.com/engine/install/> |
| Linux | Compose plugin | <https://docs.docker.com/compose/install/linux/> |
| Linux | NVIDIA Container Toolkit (for the AI model) | <https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html> |

The renderer image ships Mesa's software Vulkan driver (lavapipe), so it renders
everywhere with no GPU; for hardware rendering in the container see
<https://docs.docker.com/desktop/features/gpu/> (on Linux add `/dev/dri` and
the `render` group). No window is shown inside the container: the launcher
renders offscreen and shows the PNG in the page.

For the AI service the install scripts add `docker-compose.gpu.yml` (Ollama with
`gpus: all`) automatically when an NVIDIA GPU with at least 8 GB of VRAM is
detected and a model is being pulled; otherwise the model runs on CPU. Force it
with `--gpu` / `--no-gpu` (or `-Gpu` / `-NoGpu` on Windows).

### 2. Install from GitHub (one command)

Linux / macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/abassign/fgfs-neo/main/scripts/install.sh | bash
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/abassign/fgfs-neo/main/scripts/install.ps1 | iex
```

From a checkout (`git clone https://github.com/abassign/fgfs-neo.git`):

```bash
./scripts/install.sh                 # Linux / macOS
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1   # Windows
```

The command gets the repository, builds the image, runs the bootstrap
container and starts the stack. The bootstrap downloads into `./data`:

1. **fgdata** — FlightGear's data tree, sparse checkout (`Aircraft`, `Airports`,
   `Huds`, `Input`, `Materials`, `Models`, `Nasal`, `Textures`, `Translations`,
   `gui`, `Shaders`; ~1.4 GB instead of the full ~9 GB);
2. **aircraft** — the stock `c172p` from
   <https://github.com/c172p-team/c172p> into `./data/aircraft/c172p` (more
   with `AIRCRAFT_REPOS="url1 url2"`);
3. **scenery** — the LOWI TerraSync bucket (`Terrain/e010n40/e011n47`) from
   <https://terrasync.b-cdn.net> (other buckets: `TERRASYNC_BUCKETS` or
   `scripts/fetch-terrascenery.sh`);
4. **AI service model** — **not downloaded by default**. Ollama (`ai`
   container) is running, but no model is loaded: it stays as an unused service
   for the future automatic flight control (autopilot, route planning). Pull a
   model only when needed:
   - `./scripts/install.sh --ai` (or `-Ai` on Windows) pulls the recommended
     compact vision model `qwen3-vl:4b` (~3.3 GB);
   - `--ai-model NAME` (or `-AiModel NAME`) pulls another model;
   - after install: `docker compose exec ai ollama pull qwen3-vl:4b`.

   Models are kept in the `ollama` Docker volume, not in the repository.

Only the installation essentials live in the repository (Dockerfile, Compose
files, scripts, sources, README, LICENSE): `./data` — fgdata, aircraft, scenery,
and the model (which stays in the `ollama` volume) — is never committed and is
ignored by git.

Options:

```bash
./scripts/install.sh --ai                # also pull qwen3-vl:4b (needs >= 8 GB VRAM)
./scripts/install.sh --ai-model <name>   # pull another Ollama model
./scripts/install.sh --gpu               # force the Ollama GPU override
./scripts/install.sh --no-gpu            # run the model on CPU
./scripts/install.sh --no-data           # build + start only
./scripts/install.sh --no-pull           # no image updates, build as-is
./scripts/install.sh --no-start          # stop after the bootstrap
./scripts/install.sh --dir ~/fgfs-neo    # where to clone the repository
```

### Updates

Rerun the installer: it updates the repository, refreshes the Ollama image
(`docker compose pull ai`), rebuilds the workspace image with the current Rust
base (`docker compose build --pull`, so the Rust toolchain lives and updates
inside Docker) and runs the bootstrap again, which pulls fgdata/c172p updates
(`git pull`) and re-checks the LOWI scenery files. The pulled AI models stay in
the `ollama` volume and are not downloaded again.

```bash
./scripts/install.sh                     # Linux / macOS
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1   # Windows
```

### 3. Use it

Open <http://localhost:8040/>, choose an aircraft (`c172p` is in `./data/aircraft`), a
preset (LOWI 08/26/apron), then **Avvia renderer**: without a window the render
writes a PNG and the launcher shows it in the page. The *Property* tab and the
aircraft menus/dialogs work as on the host.

```bash
docker compose logs -f fgfs-neo          # launcher/renders log
docker compose logs -f ai                # Ollama log
docker compose run --rm fgfs-neo shell   # shell inside the container
docker compose down                      # stop (./data is kept)
docker compose up -d --build             # start again / rebuild after an update
# pull the AI model later (on request):
docker compose exec ai ollama pull qwen3-vl:4b
# GPU override (Linux/Windows NVIDIA):
docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d
```

Known limits of the container: no interactive window (offscreen PNG only), no
JSBSim binary (flight dynamics off; the log says so and animations stay frozen
unless overridden from the Property tab — mount a Linux `JSBSim` at
`/data/fg/bin/JSBSim` and set `JSBSIM` if you need it), no FlightGear/AB
comparison (`FG=1` requires a host FlightGear install).

## Documentazione

| documento | contenuto |
|---|---|
| [`docs/adr/0004-modular-architecture.md`](docs/adr/0004-modular-architecture.md) | **architettura per la manutenzione AI-assisted**: porte e adattatori, un meccanismo per file, limiti di righe verificati da script, piano S0–S7 |
| [`docs/adr/0005-one-tree-many-clients.md`](docs/adr/0005-one-tree-many-clients.md) | **l'albero delle proprietà come bus**: mappa dei moduli, tabella di proprietà dei sottoalberi, routing al posto del polling, milestone M1–M5 |
| [`docs/compat-ledger.md`](docs/compat-ledger.md) | ogni workaround censito: dove vive, perché (misurato), test che lo copre, **condizione di rimozione** |
| [`AGENTS.md`](AGENTS.md) | le regole che valgono per chiunque tocchi il codice (anche un agente) |
| [`docs/nasal-api.md`](docs/nasal-api.md) | **the Nasal API an aircraft expects**: what FG's C++ bindings and fgdata library give, what we implement, what is vendored, what is missing and what each gap costs |
| [`docs/nasal-rust.md`](docs/nasal-rust.md) · [`docs/interaction.md`](docs/interaction.md) · [`docs/world-precision.md`](docs/world-precision.md) | Nasal, cabina, precisione del mondo |
| [`docs/renderer-2026.md`](docs/renderer-2026.md) · [`docs/backlog.md`](docs/backlog.md) · [`docs/adr/`](docs/adr/) | il piano di fondo, il lavoro aperto con le misure, le decisioni |
| [`docs/hud.md`](docs/hud.md) | **l'HUD di FG** (`$FG_ROOT/Huds/*.xml`): come accenderlo, cosa disegna (etichette, import, condizioni, `sprintf`), cosa non è implementato, e perché la quota non si legge dall'altimetro del G91 |
| [`docs/airport-lights.md`](docs/airport-lights.md) | **luci aeroportuali come oggetti 3D** (C232/C233): dati `apt.dat` (riga 100, PAPI riga 21, eliporti riga 102), layout ICAO, avvicinamenti e lampeggianti, generatore `fg-assets::airport_lights`, tab **[Airport]** con `airport-lights.json` (distanza, 5 stati d'intensità, tabella angoli), verifica `scripts/airport-lights-check.sh` |

## Cosa fa oggi

```bash
export PATH="$HOME/.cargo/bin:$PATH"      # rustup installato in ~/.cargo

# modello G91 (ala/coda) — texture placeholder 16x16, utile per la geometria
cargo run --release -- \
  --ac ~/fgfs-airplane/G91-R1B_HD/Models/Parts/Tail/tail.ac \
  --out /tmp/tail.png --width 1280 --height 800

# C172 stock, con texture reali
cargo run --release -- \
  --ac "$FG_ROOT/Aircraft/c172p/Models/c172-common.ac" \
  --out /tmp/c172.png --width 1280 --height 800

# terreno: tile BTG -> OBJ (decode_binobj) -> PNG
./scripts/terrain.sh ~/.fgfs/TerraSync/Terrain/e010n40/e011n47/LOWI.btg.gz /tmp/lowi.png

# una valle intera: 3x3 tile attorno a quello indicato (+ il tile aeroporto).
# `--obj` è ripetibile: ognuno porta la sua origine `# gbs` (C156).
./scripts/terrain-block.sh ~/.fgfs/TerraSync/Terrain/e010n40/e011n47/3138129.btg.gz

# il mondo dallo scenario di FlightGear: STG + BTG nativi e, se presente, il
# fotoscenario satellitare (`Orthophotos/<bucket>.dds`). Senza `--scenery` e
# senza `--obj` le radici si trovano da sole: `~/fgfs-scenery/photoscenery`,
# `~/.fgfs/TerraSync`, `~/fgfs-scenery`, `$FG_ROOT/Scenery` (o `FG_SCENERY`).
./target/release/fgviewer \
  --aircraft $HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml \
  --aircraft-root $HOME/fgfs-airplane/G91-R1B_HD \
  --at 47.25883477,11.330976,584.5,80 \
  --eye 47.255,11.345,900 --look-at 47.2588,11.3309,585 \
  --out /tmp/world.png --width 1280 --height 800

# cielo: sole, alba/tramonto e luna seguono data/ora e posizione geografica
# (ephemeris.rs: sole NOAA ~0.01°, luna con elementi orbitali + perturbazioni
# ~0.3° e fase; alba/tramonto con disco caldo, bagliore sull'orizzonte e luna
# sagomata dalla fase; la visibilità del meteo attenua e arrossa sole e luna).

# meteo: la foschia segue la visibilità di FG (`/environment/visibility-m`);
# si può forzare da riga di comando (metri, oppure un METAR come FG)
./target/release/fgviewer --aircraft ... --at 47.2588,11.3310,584.5,80 \
  --prop /environment/visibility-m=2000 --out /tmp/fog.png --width 1280 --height 800
# oppure, come FlightGear: METAR grezzo in /environment/metar/data
# (tab «Meteo» del launcher: meteo locale manuale o METAR reale NOAA per ICAO;
#  le modifiche si applicano subito anche a una finestra già in esecuzione,
#  via canale di controllo del viewer)

# oppure radici esplicite (la prima che ha il tile vince) e `--no-photoscenery`;
# il fotoscenario (DDS BC1 con mip) copre erba e terreno, mentre piste, piazzali
# e segnaletica (`pa_*`/`pc_*`/`lf_*`) restano sulle texture FG, nitide da vicino.
./target/release/fgviewer --aircraft ... --scenery $HOME/fgfs-scenery/photoscenery \
  --scenery $HOME/.fgfs/TerraSync --scenery-radius 1 --at 47.2588,11.3310,584.5,80 --window
```

```text
scene: 26 mesh, 143337 vertici, 47779 triangoli, 26 materiali (26.1 ms)
adapter: AMD Radeon RX 7900 XTX (RADV NAVI31) backend=Vulkan
upload: 26 mesh, 47779 triangoli (121.4 ms)
render 1280x800 -> /tmp/c172.png (7.0 ms)
```

Terreno LOWI (tile aeroporto): 28 mesh, 45.093 vertici, 15.031 triangoli,
render 1280x800 in **6,8 ms**. Riferimenti in `assets/reference/`:

- `c172_1280x800.png` (aereo, texture reali)
- `g91_tail_1280x800.png` (geometria G91)
- `lowi_1280x800.png` (pista/taxiway/apron LOWI)

## Launcher (pagina locale)

Per non dover ricordare le variabili di `test.sh` c'è `fg-launcher`: porta in
Rust la logica del launcher di FlightGear (scelta aereo/scena/camera) con una
UI web locale, senza Qt/QML.

I menù e i **dialoghi PUI** dell'aereo si aprono dalla pagina: la barra è quella
di FG (11 menù, 111 voci, sottomenù compresi) e la striscia `Dialogs/*.xml` apre i
pannelli dell'aereo (17 per il G91) disegnati con i widget veri - group
hbox/vbox/table, text con `<live>`/`<format>`, button, input, checkbox, radio,
combo, slider, regoli. Dettagli e limiti: `../docs/CHANGES.md` C111.

```bash
./launcher.sh                 # compila e apre http://127.0.0.1:8040/
./launcher.sh --port 8050     # porta diversa
./launcher.sh --open=false    # solo server (apri l'URL a mano)
./launcher.sh --restart       # chiude il launcher attivo e riparte
```

Se un launcher risponde già su quella porta, `./launcher.sh` **non** finisce più in
`Address already in use`: riusa quello attivo (stampa il pid e apre la pagina).
`--restart` chiude il vecchio — e con lui la finestra che aveva avviato — e
riparte con il binario appena compilato (C124).

Dalla pagina: aereo, preset LOWI (08/26/apron), coordinate
ed eventuale altro tile, camera e risoluzione, **aereo completo** (`FULL`),
**carichi** (nessuno / 450 lb / 900 lb / PAN / Mk81 / Mk82), finestra/PNG,
stato live da FG. Pulsanti: **Avvia renderer**, A/B con FG, Avvia FG (httpd),
Stop tutto (più *Stop render*, che compare mentre un render gira). **Avvia fa
tutto da solo**: se i sorgenti del renderer sono più recenti del binario compila
prima (`cargo build --release`, la pillola mostra «in corso: build»), prepara
l'OBJ della tile se è vecchio, e poi parte. Non ci sono pulsanti separati per
compilare o preparare: erano due passi che l'utente doveva ricordare (e
l'endpoint `POST /api/build` resta per gli script). Il log del renderer è nella
stessa pagina (e quando un lavoro finisce male compare un avviso con il percorso
del log); il PNG
che il render produce resta in `/tmp/fg-launcher.png` (non lo si mostra più: un
riquadro immagine a tutta larghezza toglieva spazio senza dire niente di nuovo).
Dove finiscono i file — la pagina li mostra sotto il log e un clic li copia:

| file | cosa |
|---|---|
| `~/.config/fgfs-renderer/launcher-memory.json` | lo stato operativo: ultimo aereo, scena, camera, opzioni (C136), `exposure_ev` (C208), `gauge_uv_scale` (C212); `screenshot_dir` per F3 |
| `assets/cache/last-job.log` | il log dell'ultimo lavoro, con esito e ora UTC (C139) |
| `assets/cache/last-failure.log` | lo stesso, conservato quando è andata male: è l'artefatto da allegare a una segnalazione |
| `assets/cache/airplanes.json` | la lista aerei con nomi, varianti e anteprime (C129) |
| `assets/overlay/patches.txt` | correzioni **documentate** agli script degli aerei (bug nei dati, l'originale non si tocca); ogni regola che scatta finisce nel log (C143) |
| `assets/nasal/` | la libreria Nasal globale di FG (`string`, `geo`, costanti di unità), **incorporata** nel binario: senza di essa gli script degli aerei si fermano su `undefined symbol` (C142) |
Gli errori compaiono in un riquadro nella card *Avvio* (niente `alert()`: un
dialogo modale ferma la pagina), e se **Avvia** è disabilitato il
tooltip dice perché: con un render in corso compare accanto **Stop render**, che
chiude quella finestra/PNG e i processi che ha avviato (il JSBSim), mentre
**Stop tutto** ferma anche FlightGear.

La **fisica JSBSim è attiva di default** (`--jsbsim`): senza FDM ogni comando
animato dell'aereo resta fermo. Il file FDM è quello che l'aereo stesso dichiara
in `<sim><aero>` (la regola di FG, `FDM/JSBSim/JSBSim.cxx` →
`LoadModel(…, /sim/aero, …)`), quindi ogni variante usa il suo (MD-11:
`MD-11-GE`/`-PW`, `MD-11F-GE`/`-PW`); in mancanza, `<nome>.xml` o
`<nome>-JSBSim.xml` accanto al modello. Se l'FDM non può partire, il render si fa
lo stesso e il log lo dice (`FDM: JSBSim non avviato per … — animazioni ferme`):
è il caso degli aerei i cui impianti leggono proprietà che crea solo FlightGear
(l'MD-11 ne chiede più di 120: `/gear/gear[n]/wow`, `sim-time-sec`, i
`/systems/failures/…`, l'autothrottle `it-autoflight/…`). Quel verdetto è
**memoizzato** per modello (`~/.cache/fg-renderer/jsbsim/<aereo>-<porta>-unrunnable.txt`,
chiave = dimensione+mtime dell'XML), quindi il primo tentativo paga ~26 s di
tentativi e i successivi sono istantanei. `fgviewer --jsbsim-required` rende
l'assenza dell'FDM un errore invece che un avviso.

Tutto ciò che si sceglie nella pagina vive in
**`~/.config/fgfs-renderer/launcher-memory.json`**: ultimo aereo (chiave
`<cartella>/<set>`), scena (preset, coordinate, prua, tile), camera (dimensioni,
distanza, yaw/pitch, frames, vista), opzioni (carichi, finestra/PNG, live, fisica,
httpd di FG, `exposure_ev`) e la cartella degli aerei. Lo scrive la pagina a ogni modifica
(debounce 400 ms) **e** `/api/run` con i valori realmente usati, così "l'ultimo
aereo fatto volare" è registrato anche se il lancio è arrivato dall'API. Al
riavvio il launcher riparte da lì; un file parziale o scritto a mano si carica
lo stesso (i campi assenti prendono i default). Ora del giorno e meteo non ci sono
ancora: il renderer non ha quei comandi (il sole viene dall'efemeride di FG o da
un default), quindi sarebbero campi che nessuno legge.

La **cartella degli aerei** si sceglie dalla pagina (campo nella card *Aereo* +
**Cerca**/`Invio`, `~/…` ammesso) e resta memorizzata in
`~/.config/fgfs-renderer/aircraft-root`, così un riavvio riparte da lì. Senza
scelta si provano `$FG_AIRCRAFT_ROOT`, quella memorizzata, `~/fgfs-airplane`,
`~/fgfs-aircraft`, `fgfs-airplane` accanto a `new/`, `$FG_ROOT/Aircraft` e
`install/flightgear/fgdata/Aircraft`: vince la prima che contiene aerei. Da
riga di comando: `--aircraft-root <dir>`. Se nessuna ne ha, la pagina lo dice
con l'elenco delle cartelle provate (`POST /api/aircraft` rifà la scansione a
caldo, senza riavviare).

L'**UFO** è un punto di vista libero (non un aereo): si muove come l'UFO di
FlightGear (controlli smorzati, geodesica WGS84, passo fisso 120 Hz), parte da
fermo e **non scende mai sotto il terreno**. Si può usare da solo (voce `UFO` in
lista, oppure `--ufo`) **oppure con un aereo selezionato**, spuntando *vista
UFO* nella card *Camera e output*: l'aereo si carica normalmente e le **sue**
viste restano quelle dell'aereo (la vista 0 è il pilota; CTRL-V vi ritorna);
i due punti di vista dell'UFO sono in coda come viste **900** (dall'UFO) e
**901** (orbita esterna attorno all'aereo, trascina col tasto destro). In
modalità combinata i comandi dell'UFO sono separati
(`/sim/model/ufo/controls/*`) e non pilotano l'aereo. Tastiera: W/S avanti/indietro, **R/F o Home/End su/giù**, **A/D
laterale**, frecce (rollio/beccheggio), Z/X (timone), PageUp/PageDown
(motore), B (retromarcia).

**Come si riconosce un aereo** (regola di FG, non nostra): una cartella con almeno
un `*-set.xml`. Ogni `-set.xml` è un **set** (una variante) e i set dello stesso
modello stanno nella stessa cartella — l'MD-11 ne ha quattro (`MD-11-GE`,
`MD-11-PW`, `MD-11F-GE`, `MD-11F-PW`), legati da `<sim><variant-of>` e
`<sim><primary-set>`. La lista della card *Aereo* mostra **uno slot per aereo**: una
cartella con un solo set è una riga cliccabile (nome, immagine, descrizione come sottotitolo),
una cartella con più set si apre e ogni variante ha la sua riga, il suo nome
(`<sim><description>`) e la sua immagine. C'è il filtro per nome, e l'aereo
scelto è identificato da `<cartella>/<set>` (`G91-R1B_HDR/G91-R1B`), non dal solo
nome del set: due cartelle possono contenere un set con lo stesso nome.

**Le anteprime sono i dati dell'aereo**, nell'ordine in cui FG le cerca:
`<sim><previews><preview><path>` (quello che mostra il launcher di FG: MD-11,
un'immagine per variante), poi il vecchio `<sim><startup><splash-texture>`
(G91, cinque immagini), poi qualunque immagine in `<aereo>/Splash/`, poi
`<sim><thumbnail>`/`thumbnail.jpg`. La pagina le mostra nella card *Aereo* con le
frecce `◀ n/m ▶` (clic sull'immagine = originale), e la lista usa miniature
generate in `assets/cache/thumbs/` (480 px, nome derivato da file+dimensione+mtime:
se lo splash cambia, la miniatura si rigenera).

La scansione produce **`assets/cache/airplanes.json`**: root, data, e per ogni
cartella i set con nome, modello, anteprime e miniatura — la lista è un dato
rileggibile da altri strumenti, non solo pixel sul browser. Costa ~140 ms a
freddo (con le miniature) e ~18 ms a caldo su 3 aerei / 7 set.

Card *Aereo* e anteprima sono comprimibili (freccia in alto a destra); la scelta
resta nel browser (`localStorage`, chiavi `fg.ac.fold` / `fg.ac.preview`).

Una finestra resta viva a lungo e tiene il socket di controllo del viewer: se ne
è già aperta una (anche avviata a mano, non dal launcher), **Avvia renderer**
non fallisce più con un errore di porta occupata — chiede *«ci sono N istanze
attive: chiuderle tutte e lanciare quella nuova?»* con l'elenco dei pid, e solo
dopo la conferma chiude tutto (figli JSBSim compresi) e riparte. La pillola di
stato mostra le istanze vive non tracciate, e **Stop** chiude anche quelle
(C123).

Due tab: **Volo** (quanto sopra) e **Property**, l'ispettore dell'albero delle
proprietà:

- carica l'albero dell'aereo selezionato come fa `fgviewer` senza FG (default
  del `-set.xml` + script Nasal + le variabili **dichiarate dal modello
  JSBSim**, C121): sul G91 sono 2.828 proprietà (1.893 dal solo JSBSim), 23
  script, 4 errori, ~30 ms;
- **albero collassabile**: i rami si aprono uno per uno (`▸`/`▾`, anche con un
  clic sul nome), con *Espandi*/*Comprimi*, il numero di voci per ramo e solo i
  rami aperti nel DOM; l'area prende **tutta l'altezza della finestra** e
  scorre con la barra;
- filtro per percorso (con i rami dei risultati aperti da soli), tipi FG
  (`INT`/`DOUBLE`/`BOOL`/`STRING`), modifica con doppio clic sul valore
  (Invio conferma, Esc annulla), aggiunta di un percorso nuovo;
- ogni modifica è un **override** (arancione, con `↺` per annullarla) che viene
  passato al render successivo come `--prop percorso=valore`; «Annulla
  override» ricarica gli script Nasal e riparte dai valori veri.

La finestra del **log** (e l'anteprima) resta solo nella tab *Volo*.

API: `GET /api/props?aircraft=…`, `POST /api/prop {path,value,aircraft}`,
`POST /api/prop/clear {path|all}`.

I carichi passano da `--prop /fdm/jsbsim/systems/store/stations/<station>/type=N`:
sono `<model><condition>` come in FG, quindi con FG collegato (`--fg`) arrivano
dallo stato reale del simulatore.

## Nasal (la regia delle animazioni)

`crates/fg-nasal` è un porting di `simgear/nasal`: lessico, precedenze, scope,
chiusure, `var`/`return` come espressioni, argomenti con nome, 44 native della
libreria standard e la formattazione numerica a 16 cifre di FG. Serve perché
sono gli script degli aerei (livree, parti, strumenti) a decidere i valori che
le animazioni consumano.

```bash
cargo test -p fg-nasal                 # semantica (19 test)
./scripts/nasal-diff.sh                # stdout identico a nasal-bin (oracolo C)
./scripts/nasal-parse.sh               # copertura del parser sui .nas veri
```

Stato: corpus semantico **6/6 identico al C**, **445/455** `.nas` reali
(97.8%) parsati.

Con `fg-props` e i binding FG (`setprop`, `getprop`, `setlistener`, `settimer`,
`props.Node`, `io`, `math`) il renderer esegue **la regia dell'aereo senza
FlightGear**: legge il `-set.xml` (default delle proprietà, `include=`), esegue
gli script `<nasal>` e usa il risultato per le animazioni. Sul G91 sono 23
script e 878 proprietà: livrea, canopy, strumenti e carichi condizionati
compaiono come in FG.

In più l'albero contiene le **variabili che il modello JSBSim dichiara**
(`<property value=…>` e i `name=` dei componenti in `<flight_control>`/`<system>`,
`<system file=…>` compresi): sono lo stato del motore fisico, e in FG esistono
appena l'FDM è caricato. Sul G91: 1.893 percorsi, albero 942 → 2.828 nodi, e le
`<condition>` che li leggono non restano più "proprietà assente" (57 → 5, le
rimanenti sono di FG, non dell'aereo).

```bash
--no-nasal            # bisecare: solo i default del -set.xml
--dump-props PANR1    # vedere le proprietà che contengono "PANR1"
```

Le animazioni leggono **una sola sorgente**: `fg_props::Tree` (default del
`-set.xml` + script Nasal, sovrascritto dallo snapshot di FG e dai `--prop`).
Nella finestra interattiva senza FG la regia Nasal gira a ogni frame
(`pump_nasal`).

Animazioni complete: oltre a translate/rotate/spin/select/material/scale ci
sono **`locked-track`** (freno aria e hook stive: secondo passaggio sulle pose)
e **`dist-scale`** (scala in funzione della distanza dall'occhio).

`<submodels>` (proiettili, paracadute, fumo) sono generati su fronte di salita
di `<trigger>` con `--submodel-time <s>`; i valori **JSBSim** si possono
"congelare" da una sessione FG (`--save-props`, `test/props-dump.sh`) e
rigiocare (`--props-file`) senza simulatore.

**Un JSBSim per renderer, e muore con lui**: ogni viewer avvia il proprio figlio
`JSBSim` con `PR_SET_PDEATHSIG` (ADR 0003), quindi anche un `kill -9` del renderer
non lascia fisica orfana — prima restava viva e continuava a scrivere sugli stessi
port UDP, e il renderer successivo riceveva i valori di **due simulazioni**
mescolati (sintomo: un movimento "istantaneo" invece che lento, es. lo sportello
dello starter, C126). Ogni istanza è **etichettata** con il pid del proprietario:
`FDM: istanza G91-R1B-p230804-5510-5511`, e in `ps` si vede
`--root=…/jsbsim/G91-R1B-p230804-5510-5511`. All'avvio, come rete di sicurezza, gli
orfani della stessa matricola vengono chiusi
(`FDM: N stale JSBSim process(es) of this aircraft killed`) e le cartelle dei
proprietari morti vengono rimosse.

**What the aircraft sees of the FDM** (C155). FlightGear is one tree: a JSBSim
model reads its own state as `/fdm/jsbsim/…` *and* writes the FG-side group
`/engines/engine[i]/…` (`FGJSBsim::Run()`), which the model's own tables then read
with an absolute path (`ORPHEUS_MK_803.xml` drives its spool-up lookup from
`/engines/engine[0]/n1|n2`). Here the FDM is a separate process, so the bridge
mirrors the fields a stand-alone JSBSim actually exposes (`fg-sim`
`ENGINE_MIRROR`: `n1`, `n2`, `thrust_lb`, `fuel-flow-gph`, `fuel-flow_pph` with
FG's spelling) onto `/engines/engine[i]/…`, and those nodes are seeded before
JSBSim starts (its `set` only writes existing leaves). Two rules come with it:

- `…/gui/…` is the **scripts'** presentation state (the engine-start message is a
  string) and is never published from the FDM, or the model's numeric 0 would
  overwrite it every frame;
- mirrored values wake the aircraft's Nasal listeners but are **not** sent back to
  the FDM as commands (a command is what the script wrote, not what it was told);
- the rate-class cache records the request list it was learned for: a path added
  later is otherwise never streamed, `getprop` returns `nil`, and the mechanism
  stops without saying so.

Il livello Nasal ha anche le 32 primitive `_…` di `nasal-props.cxx` e le
estensioni di `NasalSys.cxx`: con `--nasal-core` (sperimentale) si caricano i
moduli di fgdata (`props.nas`, `globals.nas`, `std.nas`, `modules.nas`…).
Dettagli in [`docs/nasal-rust.md`](docs/nasal-rust.md).

## Come testarlo

Il modo più rapido è `./test.sh`: decodifica LOWI, carica il G91 e produce
`/tmp/g91-lowi.png` a 1663x1274.

```bash
./g91.sh                  # G91 "da solo" (senza FG): finestra, aereo completo, livrea
WINDOW=0 ./g91.sh --frames 10 --out /tmp/g91.png   # stesso giro, PNG
./g91.sh --prop /gear/gear/position-norm=1         # animazione forzata a mano
./g91.sh --prop /sim/G91/liveries/active/id=3      # altra livrea del catalogo

./test.sh                 # G91 (XML completo, statico sperimentale) su LOWI 08; apre il PNG
MODE=tail ./test.sh       # solo la coda del G91 (pulita, senza animazioni)
FG=1 ./test.sh            # stato + animazioni da FG (httpd 8080) + camera inseguitrice
WINDOW=1 FG=1 ./test.sh   # finestra live: l'aereo e le parti animate seguono FG
WINDOW=1 ./test.sh        # finestra interattiva: trascina per orbitare, rotella, Esc
# override di una proprietà per provare un'animazione (ripetibile):
./g91.sh --prop /gear/gear/position-norm=1 --prop /surface-positions/flap-pos-norm=1
OPEN=0 ./test.sh          # non aprire il PNG
W=1280 H=800 ./test.sh    # altra risoluzione
```

Con `FG=1` (FlightGear aperto con `--httpd=8080`) il renderer mette il G91 dove
è davvero, con la camera dietro. In **finestra** (`WINDOW=1 FG=1`) un thread
legge lo stato e le proprietà animate — dal websocket
`/PropertyTreeMirror` (default: FG manda solo i valori cambiati, ~4,5 kB/s)
oppure con il polling `/json/?d=4` (~1,7 MB per lettura, `--live http`) — e il
loop eventi non si blocca mai: l'aereo si sposta, ruota e le **parti animate**
(portelli, carrello, flap) seguono il property tree senza ricaricare le mesh. La `spin` (ventola, ruote) è
integrata nel tempo con la semantica di SimGear: il valore è un RPM
(`rate = value/60` giri/s).

Come funziona: terreno e aereo sono due *draw group* con la propria matrice
radice (`crates/fg-render::DrawGroup`); ogni mesh dell'aereo ha una matrice
locale in uno storage buffer (`update_mesh_models`), calcolata a ogni snapshot
da `fg_assets::live::LiveModel::evaluate` — `base` (offsets XML) più le
animazioni `translate`/`rotate`/`select` attive.

**Livree** (C71): due meccanismi, come in FG. Il primo è quello dei modelli
(`<animation><type>material</type>` con `<property-base>`/`<texture-prop>`): il
valore della proprietà sostituisce la texture degli oggetti elencati, quindi
funziona per ogni aereo che dichiara la livrea nell'XML (c172p, …). Il secondo è
la Canvas del G91 (`Nasal/set_livery.nas`), ricostruita offline: base + sporco
(`dirty_set`) + simboli composti in un PNG 4096² per lato, in cache sotto
`assets/cache/livery/`. Le `.dds` sono decodificate (BC1/BC2/BC3 in
`crates/fg-render/src/dds.rs`); quando esiste il PNG fratello si usa quello.
**Trasparenze**: le mesh sono classificate in `Blend::{Opaque, Alpha,
Additive}` da AC3D `trans`, `<transparency>` e `<effect inherits-from>`, e
disegnate in un pass separato (alpha blending, depth-write off, ordine
back-to-front). Le animazioni `<material>` (alpha, emission, diffuse)
aggiornano i parametri per-oggetto a ogni snapshot.

Gruppi di oggetti (`<animation><name>`) e `scale` sono supportati (è così che
si richiude il parafreno del G91). Restano fuori `light`/`billboard` (sprite:
pipeline effetti di F1), `texture`/LOD e `alpha-test`.

**Trasporto dello stato** (C70): con FG collegato il viewer usa il websocket
`/PropertyTreeMirror` di FG — l'albero arriva una volta e poi solo i valori
cambiati (~4,5 kB/s contro 17 MB/s del polling `/json/`). `--live http` torna
allo snapshot httpd, `--ws-path /sim` limita il mirror a un sottoalbero:

```bash
WINDOW=1 FG=1 ./test.sh          # mirror websocket (default)
WINDOW=1 FG=1 LIVE=http ./test.sh  # A/B col polling httpd
cargo run -p fg-sim --bin mirror-probe -- 127.0.0.1:8080 / 10   # misura
```

Due cose da sapere (dettagli in `docs/CHANGES.md` C70): FG aveva `created`
sempre `null` (patch di una riga in `MirrorPropertyTreeWebsocket.cxx`) e i
cambi di valore arrivano ai listener dei padri solo con
`/sim/property-locking/parent_listeners = true`, che il viewer accende da sé
via httpd. Se il websocket non è disponibile il viewer ripiega da solo sul
polling.

Diagnosi: `--bake-anim` applica le animazioni una volta come in F1 (A/B),
`--dump-anim [filtro]` stampa le matrici per mesh.

## Cockpit: clicking the switches

The aircraft's `<pick>` animations are data: the renderer runs them the way FG
does (ray through the pixel, the pick that covers that object, its `<binding>`s;
for `/fdm/jsbsim/**` also a `set` on the FDM socket). No per-aircraft code.
Rules, traps and open items: [`docs/interaction.md`](docs/interaction.md).

```bash
# what is clickable/draggable (object, button, mesh range, bindings)
./target/release/fgviewer --aircraft $HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml \
  --aircraft-root $HOME/fgfs-airplane/G91-R1B_HD --dump-picks

# the whole click, offscreen and verifiable: pixel -> binding -> JSBSim
./target/release/fgviewer --aircraft $HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml \
  --aircraft-root $HOME/fgfs-airplane/G91-R1B_HD --obj /tmp/fgviewer-test-lowi.obj \
  --at 47.25883477,11.330976,584.56,80 --view 0 --look-pitch=-35 --pick-at 592,410 \
  --jsbsim --fdm-port 5610 --ctrl-port 5611 --out /tmp/pick.png --width 900 --height 600

# find the coordinates of a piece (add to the options above)
#   --probe-objects --probe-find sw_south
```

In the window: **left click** asks the cockpit first - if a `<pick>` is under the
cursor the switch is operated and the camera does not start dragging, otherwise
the camera behaves as before. **Knobs and sliders** work the same way they do in
FlightGear: a click steps once on release, a horizontal **drag** steps every
`<drag-scale-px>` pixels (default 10), the **wheel** steps up/down, Shift
selects the second binding list, and the cursor follows the control. Hover,
`<hovered>` bindings and `<repeatable>` picks are in as well.

**CTRL+SHIFT+arrows** translate the viewpoint (C122), like a person walking
around the aircraft — inside the cockpit (leaning towards the panel) and outside
(walking towards or away from the aircraft): `Left`/`Right` step sideways,
`Up` **towards** the aircraft, `Down` away from it, `PageUp`/`PageDown` up and
down, `Alt` gives a 50 cm step instead of 10 cm, `Esc` puts the viewpoint back.
They move FG's own
`/sim/current-view/{x,y,z}-offset-m` (x right, y up, z back), the same three
properties a joystick axis or a script writes (`Input/Joysticks/Saitek/X52.xml`
does `setprop("/sim/current-view/x-offset-m", ±0.01 + …)`), so the camera never
needs a second source: `--prop /sim/current-view/x-offset-m=0.2` pans the
offscreen render too. The eye translates in camera space and the direction stays,
so the subject slides in the frame while the mouse keeps turning the view. Each
move is logged (`vista: punto di vista x=… y=… z=… m`); with
`RUST_LOG=fgviewer::window=trace` every key press is logged with the modifiers
it arrived with, which is the first thing to check when a chord "does nothing".
`CTRL+V` switches to the internal view (FG's shortcut: on the wire it arrives as a
control code, which is why a plain `"v"` comparison used to miss it) and the same
arrow chord then leans you around the cockpit — the panning is identical inside
and outside, only the point of view changes.

**Sensibilità visiva (EV)**: the tone mapper exposes the HDR frame with
`2^ev` (`/sim/rendering/exposure-ev`, default 0, clamped ±8 EV — a **logarithmic**
parameter: +1 EV doubles the radiance, −1 halves it). It is live-adjustable from
the launcher's **Debug** tab and persisted as `options.exposure_ev` in
`launcher-memory.json`; night ambient follows the sky palette (deep night is
nearly black except lamps and moonlight).

**F3** saves a PNG of the current frame (scene + HUD) as
`fgviewer-YYYYMMDD-HHMMSS.png`. The first time it asks for a folder
(`zenity`/`kdialog`/`yad`) and remembers it as `screenshot_dir` in
`~/.config/fgfs-renderer/launcher-memory.json`; **Shift+F3** asks for a new
folder and updates that entry. The path of each saved image is logged and shown
in the window title.

The camera **stops at the terrain** (C120): orbiting with the mouse (or zooming)
the eye is lifted along the local vertical as soon as it would go under the
scene, and keeps the aircraft framed - from below the ground the scenery is seen
through its back faces, which is not a view. The height under the eye is logged
once at startup (`ground: camera 8.02 m above the terrain under it`).

Benches without a mouse (window, same code path):

```bash
EXTRA="--jsbsim --view 0 --look-pitch=-35 --click-at 519,361"      # click a knob
EXTRA="--jsbsim --view 0 --look-pitch=-35 --click-at 519,361,40,0" # drag it 40 px
EXTRA="--jsbsim --view 0 --look-pitch=-35 --click-at 519,361,0,0,3" # wheel up
```

A switch is usually drawn at a position the **physics** computes
(`.../sw-bus0-bus1-battery-pos`, a JSBSim lag filter fed by the clicked input),
so the click needs an engine:

```bash
# with FlightGear: the click is replayed in FG through httpd /run.cgi
WINDOW=1 FG=1 ./test.sh
# stand-alone physics: the click goes to JSBSim and the position is read back
WINDOW=1 EXTRA="--jsbsim --view 0 --look-pitch=-35" ./g91.sh
```

Without an engine the position has no source and the log says so
(`… only a physics engine computes: run with --jsbsim or with FlightGear`).

Prerequisiti: Linux con Vulkan funzionante (`vulkaninfo --summary`), Rust
(`~/.cargo/bin` nel PATH). Per il terreno serve una tile TerraSync e
`decode_binobj` compilato (vedi `scripts/env.sh`: `DECODE`, `FG_ROOT`).

### 0. Big-world precision (after any camera/transform change)

```bash
./scripts/precision-check.sh     # must stay below 0.05% (currently 0.005%)
```

See `docs/world-precision.md`.

### 1. Test automatici (nessun display)

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
./scripts/smoke.sh
```

Atteso: `test result: ok` (5 test), `smoke: ok ... (640x400, ... byte)`.

### 2. Test visivi

```bash
# C172 stock: texture reali, 47.779 triangoli
./target/release/fgviewer --ac "$FG_ROOT/Aircraft/c172p/Models/c172-common.ac" --out /tmp/c172.png --width 1280 --height 800
xdg-open /tmp/c172.png

# G91 coda: geometria (texture 16x16 nera = placeholder livery Canvas)
./target/release/fgviewer --ac ~/fgfs-airplane/G91-R1B_HD/Models/Parts/Tail/tail.ac   --out /tmp/tail.png --width 1280 --height 800

# LOWI: BTG -> OBJ -> PNG
./scripts/terrain.sh ~/.fgfs/TerraSync/Terrain/e010n40/e011n47/LOWI.btg.gz /tmp/lowi.png
xdg-open /tmp/lowi.png
```

Cosa devi vedere: C172 con fusoliera/ala texture e ombreggiatura; coda G91
grigia/nera (livery non applicata); LOWI con pista 08/26 chiara, taxiway,
apron grigio e prato verde.

Varianti utili:

```bash
# camera orbitale
./target/release/fgviewer --obj /tmp/fgviewer-terrain.obj --out /tmp/lowi2.png   --yaw 120 --pitch 10 --zoom 1.4 --width 1920 --height 1080
```

### 2.b Confronto A/B con FlightGear

```bash
# FG aperto con --httpd=8080, G91 a LOWI
../test/abshot.sh                  # Chase View
VIEW=3 ../test/abshot.sh           # Tower View
DIST=18 HEIGHT=6 ../test/abshot.sh # camera piu' lontana
```
Salva in `../test/out/abshot-<data>/`: `fg.jpg`, `renderer.png`,
`overlay.png` (50/50), `diff.png`, `metrics.txt`. Le metriche “aereo” usano
una maschera (`--no-terrain`) e riguardano solo i pixel dell'aereo: il terreno
dipende dalle tile, che il renderer non carica ancora (F3).

Camera esplicita per altri confronti: `--eye lat,lon,alt --look-at lat,lon,alt
--fov deg`, oppure `--fg-view` (usa la vista corrente di FG; l'occhio è
esposto per le viste `lookfrom`/torre, per le `lookat` è approssimato).

### 3. Benchmark CPU+GPU

```bash
./scripts/bench.sh 300 1663 1274
```

Misura 300 frame offscreen (nessun vsync). Output:

```
[c172] PERF frames=300 size=1663x1274 frame_ms=0.085 submit_ms ... readback_ms=6.0
[lowi] PERF frames=300 size=1663x1274 frame_ms=0.069 submit_ms ... readback_ms=5.9
```

- `frame_ms` = tempo medio CPU+GPU (submit asincrono + `wait_idle`);
- `PERF gpu geometry=… tonemap=…` (solo con `RUST_LOG=fg_render=debug`, o nella
  finestra ogni 2 s) = millisecondi GPU per pass, da timestamp queries;
- `submit_ms` = solo CPU di invio comandi;
- `readback_ms` = lettura del frame in PNG (non è il costo di gioco);
- la catena è **HDR**: MSAA 4x su `Rgba16Float`, resolve, tone mapping ACES
  verso il target di presentazione; c'è un pass **cielo** (gradiente
  zenit/orizzonte + sole) e **nebbia** di distanza; il sole viene da
  `/ephemeris/sun/local` quando c'è `--fg`; le **ombre** sono CSM a 3 cascate
  (2048², PCF 3x3, `--no-shadows` per l'A/B) con culling per cascata e
  `noshadow` degli XML rispettato; il **terreno** usa i materiali di FG
  (`Materials/**`: nome → texture, con la regione scelta dalla posizione del
  tile) e texture con mipmap + anisotropia (`--fgdata` per puntare a fgdata);
  le **superfici di pista/taxiway** (`pa_*`/`pc_*`: soglie, aiming point,
  touchdown zone, apron) sono geometria **opaca** con la loro texture di zona
  mappata 0..1 dal BTG; le **linee** (`lf_*`) sono decal alpha con depth bias
  e sampler clamp per chi ha `<wrapu>false</wrapu>`; **UV convertite da
  OpenGL a wgpu** (`v -> 1-v`) in entrambi i loader; c'è **TAA** (jitter di
  Halton + storia ping-pong HDR, clamp 3x3);
- sono numeri **baseline**: serviranno come termine di paragone quando F1
  aggiungerà cielo atmosferico e ombre CSM.

### 4. Provare un tuo modello

```bash
# AC3D
./target/release/fgviewer --ac /percorso/modello.ac --out /tmp/mio.png --width 1280 --height 800

# OBJ (solo output di decode_binobj: indici 0-based)
./target/release/fgviewer --obj /percorso/tile.obj --out /tmp/tile.png
```

### 5. Problemi comuni

| sintomo | causa/rimedio |
|---|---|
| `decode_binobj non trovato` | `DECODE=/percorso` oppure compila SimGear (`./setup.sh build-sg`) |
| pista a mosaico / UV casuali | `decode_binobj` ricompilato da SimGear non patchato: ha un bug sull'indice delle texcoord (`tris_tc[0][i]` invece di `tris_tc[i][0]`), vedi `docs/CHANGES.md` C67 |
| `tile non trovato` | percorso TerraSync sbagliato; `find ~/.fgfs/TerraSync -name LOWI.btg.gz` |
| adapter `llvmpipe`/GL | Vulkan non disponibile o `DRI_PRIME` errato; controlla `vulkaninfo` |
| G91 nero | texture 16x16 placeholder: senza i dati della Canvas (niente FG/Nasal) resta la rimappatura dei placeholder, vedi C71 |
| z-fighting su G91 | superfici coplanari nello stesso punto (es. pannelli): atteso in F0, si risolve con decal/depth bias o meshlet |
| errore parse OBJ | il loader accetta l'output di `decode_binobj` (indici 0-based, ordine `v/vn/vt`), non OBJ generici |
| `salvataggio PNG` | la cartella di `--out` non esiste |

Log: `RUST_LOG=debug ./target/release/fgviewer ...`; backend forzato:
`WGPU_BACKEND=vulkan`.

### 6. Confronto con i riferimenti

```bash
python3 - <<'PY'
from PIL import Image, ImageChops
a=Image.open('assets/reference/lowi_1280x800.png').convert('RGB')
b=Image.open('/tmp/lowi.png').convert('RGB')
d=ImageChops.difference(a,b)
print('bbox differenze:', d.getbbox())
PY
```

## Fisica: JSBSim in un processo a parte

Il renderer non linka JSBSim: lo **esegue** e gli parla con `FGNetFDM` su UDP
(stato, 60 Hz) e con il socket `set`/`get` (comandi), cioè le due interfacce che
JSBSim ha per un front-end visivo. Niente FFI, niente `unsafe`.

Il processo è un **adattatore di una porta** (`fg_sim::live::SimLink`, ADR 0004):
il viewer non sa se lo stato arriva da JSBSim, dal mirror websocket di FG o
dall'httpd, e il loop (batching, sample-and-hold, classi di rate) è lo stesso per
tutti. Sostituire il trasporto è un file nuovo in `crates/fg-sim/src/live/`, non
una modifica all'applicazione.

```bash
# prova headless: 8 s di fisica, stato una volta al secondo
./target/release/fgviewer --aircraft $HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml \
  --aircraft-root $HOME/fgfs-airplane/G91-R1B_HD --obj /tmp/fgviewer-test-lowi.obj \
  --at 47.25883477,11.330976,584.5,80 --jsbsim --fdm-seconds 8

# nel viewer (finestra): stessa riga con --window e senza --fdm-seconds
```

Due trappole già pagate (C99): il CG iniziale va messo a `terreno + altezza dei
carrelli` (altrimenti i carrelli partono interrati e le molle sparano l'aereo;
`--gear-height-m` per forzarla), e **un JSBSim rimasto vivo da una sessione
precedente** va reclamato prima di avviarne un altro: il renderer lo fa da sé
(processi con la nostra cache root) e poi rifiuta di partire se le porte
5510/5511 sono ancora occupate, invece di ricevere pacchetti congelati.

Al primo avvio il renderer **scopre** le proprietà che il modello si aspetta da
FlightGear (`bushkit`, `/engines/engine[0]/n1`, …): le legge dal log di JSBSim una
per una e le mette in cache (`~/.cache/fg-renderer/jsbsim/<aereo>-<porta>.seed`).
Dettagli e limiti noti in `../docs/CHANGES.md` C73.

## Senza FlightGear

`g91.sh` è l'avvio "modello da solo": la regia Nasal dell'aereo gira a ogni
frame, la livrea viene presa dal catalogo dell'aereo e composta (C71/C72) e le
animazioni sono valutate dagli stessi valori che leggerebbe FG. Non c'è fisica:
i valori che in FG arrivano da JSBSim restano ai default, quindi si muove ciò che
il Nasal comanda o che si forza con `--prop`.

```bash
./g91.sh                                        # finestra (Esc per uscire)
WINDOW=0 ./g91.sh --frames 10 OUT=/tmp/g91.png  # PNG
FULL=0 ./g91.sh                                 # senza cabina/serbatoi (leggero)
./g91.sh --prop /gear/gear/position-norm=1      # carrello giù
```

`--prop path=value` è ripetibile e ha l'ultima parola su Nasal e sui default; il
log stampa `override <path> = <valore> (nell'albero: …)` così un path sbagliato
si vede subito.

## Latency: the cockpit answers in a frame or two

The physics link must never be polled: JSBSim **streams** the properties the
animations read (286 on the G91) as CSV datagrams, and the bridge puts them
straight into `/fdm/jsbsim/**`. The channel is **split by measured rate of
change** into **ten levels** (256, 192, 128, 96, 64, 48, 32, 24, 16, 8 Hz, scaled
by `--fdm-rate`), so the properties that move get the full rate and the fuel level
gets 8 Hz instead of wasting 256. What is drawn is passed through a first-order
filter (PT1) at the frame rate, so a needle sent at 8-48 Hz ramps instead of
stepping; commands (a jump over 5% of the value) are never smoothed. The split is learned from a derivative table, cached per aircraft
(`--reclassify` to redo it) and combined with a name-based floor so a measurement
taken while parked cannot starve flight data. A click never waits for the
physics. Measured: 3 streams, 316 samples/s, 266 values, `0 get` polling, ~25 ms
click-to-pixel, 5.5× less channel traffic than one flat 256 Hz stream.

What we write is **held** until the physics confirms it (sample-and-hold, like a
servo loop): a knob is drawn at the property the drag writes, and without the hold
the stream's pre-set value would fight it. JSBSim's CSV columns are mapped by its
own `<LABELS>` line, because the properties it cannot resolve are silently
dropped and would shift every following value. Rules and numbers in
[`docs/interaction.md`](docs/interaction.md) §"Reaction time", architecture in
[`docs/adr/0002-physics-in-process.md`](docs/adr/0002-physics-in-process.md).

## Big-world precision (important)

The scene is ECEF-relative to the tile origin: at 1,300 m the `f32` step is
**0.122 mm**, i.e. the thickness of the engraved-panel layers. That is why the
scene is shifted **close to the camera in `f64`** (floating origin) before the
GPU. Symptom to recognise: surfaces that "swap"/noise only while moving the
camera, only on objects with an underlying layer.
Read [`docs/world-precision.md`](docs/world-precision.md): the rule,
measurements, traps and prevention.

## Debug per pezzo

Isolare una parte dell'aereo (senza toccare gli XML) e guardarla da vicino:

```bash
./part.sh Radio/PTR175                    # un sotto-modello
./part.sh knob_freq_1                     # per nome di oggetto AC3D
```

`--only` filtra i file di geometria, `--only-object` gli oggetti dentro l'`.ac`,
`--center`/`--radius` tengono la stessa inquadratura cambiando selezione (il log
stampa i valori). Dettagli, limiti e il browser dei pezzi da fare:
[`docs/debug-parts.md`](docs/debug-parts.md). Scatti del primo uso (consolle
sinistra del G91): `assets/debug/parts/`.

## Struttura

| crate | ruolo |
|---|---|
| `crates/fg-scene` | tipi scena indipendenti dal renderer (`Mesh`, `Material`, `Aabb`) |
| `crates/fg-assets` | loader dei formati FG: AC3D (`.ac`), OBJ da `decode_binobj` (tile BTG), albero XML dell'aereo con piano animazioni (`live`) |
| `crates/fg-sim` | **sorgenti di stato live dietro una porta** (`live::SimLink`: processo JSBSim, mirror websocket di FG, httpd, fake) + il loop di politica; `snapshot_tree` per le letture puntuali |
| `crates/fg-render` | renderer wgpu: pipeline, upload, `DrawGroup` (matrice per gruppo, dynamic offset), render offscreen, readback PNG |
| `crates/fgviewer` | CLI/bin: carica un `.ac`, renderizza, salva; finestra interattiva con stato live da FG |
| `crates/fg-launcher` | launcher locale (server HTTP + pagina web): aereo, scena, camera, avvio renderer/FG, A/B, log e anteprima |
| `crates/fg-nasal` | interprete **Nasal** in Rust (porting di `simgear/nasal`): la "regia" che imposta le proprietà usate dalle animazioni — vedi [`docs/nasal-rust.md`](docs/nasal-rust.md) |
| `crates/fg-props` | albero delle proprietà tipo `SGPropertyNode` (tipi, indici `[n]`, alias, `include=`, listener, coda dei cambi) |
| `shaders/` | WGSL |
| `assets/cache/` | cache asset convertiti (non versionata) |
| `docs/adr/` | decision record |

### Modelli e animazioni

Lo strato che traduce i modelli FG/OSG (gerarchia `<model>`, `<offsets>`,
`<animation>`, gruppi, `<effect>`, materiali) in scena + pose è descritto in
[`docs/model-translation.md`](docs/model-translation.md): tabella di
traduzione, regole di montaggio, cosa non viene replicato del vecchio motore
e checklist per aggiungere un tipo di animazione.

Scelte F0:

- **wgpu 30** (Vulkan su Linux) — vedi [`docs/adr/0001-wgpu-vs-ash.md`](docs/adr/0001-wgpu-vs-ash.md);
- **smooth shading con crease angle** per gli AC3D, come il lettore di
  SimGear: `SURF 0x10` + `crease` dell'oggetto (default 61°), normali pesate
  per area e gruppi transitivi per vertice; i triangoli di earcut vengono
  riorientati sul verso del poligono (lo shader usa `front_facing`);
  vertici duplicati, meshlet in F1;
- **facce a una o due facce** come l'AC3D di SimGear: `SURF 0x20` →
  `Mesh::double_sided=true` (pipeline senza cull), il resto con `cull_mode=Back`;
- `<model><condition>` rispettato: il sottoalbero (serbatoi, bombe, hook,
  gauge, luci) è un *gate* valutato sullo snapshot, non geometria sempre
  disegnata — vedi
  [`docs/model-translation.md`](docs/model-translation.md) §2/§3.
- niente OSG, niente OpenGL, niente dipendenze dal simulatore: il renderer è
  un processo separato che parla con FG solo attraverso dati e (in F2) stato;
- output **offscreen** con readback: niente finestra, test e CI riproducibili.

## Build e test

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
./scripts/smoke.sh          # render C172 + controllo PNG
```

### HUD (velocità e quota a schermo)

L'HUD di FlightGear è un overlay 2D descritto dai suoi file
(`$FG_ROOT/Huds/*.xml`), non una scorciatoia per-aereo: `--enable-hud` alza
`/sim/hud/visibility[1]` e `/sim/hud/path` sceglie il file (default
`Huds/default.xml`). Per il decollo serve `Huds/developer.xml`, che ha le
etichette di velocità, quota, quota AGL e prua:

```bash
./target/release/fgviewer … --enable-hud --prop /sim/hud/path=Huds/developer.xml
```

Disegnati: etichette (`<label>`), i nastri `<tape>`/`<gauge>` (KIAS/AMSL/VS di
`Huds/default.xml`, `Huds/f16.xml`), la scala di beccheggio `<ladder>` e il canale
d'ingresso di FG (`factor`/`offset`/`min`/`max`/`damp`). Non disegnati, dichiarati
nel log: `dial`, `turn-bank-indicator`, `runway` e le opzioni della ladder che
chiedono dati che non calcoliamo (`velocity-vector`, `waypoint-marker`, …). Dettagli, misure, le due
ambiguità del dato HUD e il motivo per cui l'altimetro del G91 non si muove
(dato dell'aereo, uguale in FG): `docs/hud.md`.

## Limiti noti (F0)

- BTG solo via `decode_binobj` → OBJ (niente parser BTG nativo, niente STG/XML);
  materiali del terreno come colori, non texture WS2;
- niente animazioni, liveries Canvas, effetti `.eff`, ombre, atmosfera;
- doppioni coplanari di *altri* modelli possono ancora mostrare z-fighting
  (es. coda G91); quelli dentro `<model><condition>` non si sovrappongono più
  perché il gate li nasconde (prima ogni variante era disegnata insieme);
- niente finestra/event loop: solo `--out`;
- il caricamento tiene tutto in RAM (nessuna cache/streaming).

## Prossimi passi (F1)

1. Parser BTG nativo (o exporter batch con cache) + STG/edifici/alberi;
2. LOWI + dintorni, cursore camera, CSM, atmosfera, HDR, TAA;
3. G91 completo (XML + animazioni statiche) e liveries;
4. HUD profiler CPU/GPU per pass e confronto screenshot con FG HDR.

Vedi [`docs/renderer-2026.md`](docs/renderer-2026.md) per il piano completo.

### Ordine deciso dal manutentore (2026-11-20)

1. **far decollare il G91** — criterio: `pilot-ass-status-id` a `10.3`/`10.5`,
   `vcas > 30 kt` entro 20 s da *Take off*. È l'unica cosa aperta che riguarda
   l'uso dell'aereo; l'ultimo anello è nella dodicesima passata di
   [`docs/backlog.md`](docs/backlog.md);
2. **navigatore di rotte in Rust** — **fatto il nucleo** (2026-11-21): il crate
   `fg-route` porta `FlightPlan` (leghe, XML `<flightplan>` v2, stringa ICAO con
   `DCT`/airway, sequenziamento), `RoutePath` (course/distanza per lega, quota
   VNAV dei waypoint dinamici), `AircraftPerformance` (bracket dell'aereo,
   salita/discesa, CAS→Mach→GS), `/autopilot/route-manager/*` (mirror delle
   leghe, comandi `@CLEAR`/`@INSERT`, guida `wp[0]`/`wp[1]`/`wp-last`, `ete`) e
   il database in un crate proprio `fg-navdata` (aeroporti, piste,
   radioassistenze, waypoint, airways **linearizzate** come fa FG) e la
   **geometria delle virate** di `RoutePath` (fly-by/fly-over, archi di
   ingresso/uscita, compensazione, raggio dalla categoria dell'aereo). Restano:
   il GPS in **modo LEG** (LNAV: corso della lega, waypoint attivo, cono di
   sorpasso, sequenza) e le leghe dinamiche (`hdgToAlt`). Restano i delegati
   Nasal (`registerFlightPlanDelegate`, R4: SID/STAR/approccio — servono i file
   `Procedures/*.xml`, assenti nell'fgdata 2024 installato) e la guida fine del
   LNAV (cross-track/CDI, OBS, Direct-To). **Collegato** (R5): `fgviewer --flight-plan
   <file>` carica il piano e pubblica `/autopilot/route-manager/*` (leghe, guida
   `wp[0]`/`wp[1]`/`wp-last`, `ete`, quota del waypoint attivo) nel volo;`--activate-route`
   fa quello che fa il pulsante *Activate* del dialogo FG, e il **launcher** ha il
   pannello *Rotta* (`/api/route`): waypoint, leghe con distanza e quota, attiva,
   avanti, pulisci;
3. **Photoscenary** ([`github.com/abassign/Photoscenary`](https://github.com/abassign/Photoscenary)),
   da convertire in Rust e integrare come modulo: interfaccia mappe **e**
   fotoscenario del terreno (qualità tipo X-Plane). Oggi non riporta ancora il
   mondo (montagne, terreno), quindi viene dopo; il contratto va pensato come
   **dati** (rotte in XML `<flightplan>`, terreno per la scena), non come UI
   condivisa: il bus resta l'albero delle proprietà (ADR 0005).
