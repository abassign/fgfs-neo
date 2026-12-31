# Renderer 2026 — perché OSG è il limite e quale architettura prendere

> Documento di **analisi e decisione**, non di implementazione. Nessuna modifica
> al prodotto è stata fatta per scriverlo: le misure vengono dal logger `PERF`
> (C45), dai contatori OSG e da prove A/B sull'istanza reale.
>
> Domanda: «FGFS usa OSG per il rendering; OSG è vecchio e non sfrutta le CPU
> moderne, creando colli di bottiglia con le GPU moderne. Prima di modificare,
> analizza il problema di fondo. Questo è un progetto alternativo alla linea di
> produzione: è benvenuta una riconfigurazione profonda, anche in Rust, per un
> prodotto 2026 costruito con l'AI, prendendo da FGFS il meglio.»

---

## 0. Sintesi per chi decide

1. **Il collo di bottiglia misurato è la CPU seriale del renderer, non la GPU.**
   Scena reale (G91 in cabina a LOWI, 1663x1274, HDR, 4x MSAA): 47-50 fps;
   `cull` 7,8 ms + `draw` 10,5 ms sullo stesso thread, GPU ~10 ms al 35-45% di
   utilizzo. La GPU ha almeno 2-3x di margine; il thread di rendering no.
2. **OSG 3.6.5 (agosto 2025) è un scene graph OpenGL.** Il suo threading è per
   *contesto grafico*: un thread di cull/draw per finestra/contesto. FG usa una
   finestra → un thread. OpenGL, anche 4.6, serializza la submission; OSG non
   ha command buffer registrabili da più thread, bindless, multi-draw indirect,
   meshlet, GPU culling, render graph con barrier automatiche.
3. **"Usare più CPU" non è la soluzione di per sé.** Lo abbiamo provato:
   spostare il main thread fuori da CPU 0 lo rallenta (perde la 3D V-Cache del
   7950X3D), `DrawThreadPerContext` si blocca, `CullDrawThreadPerContext` non
   guadagna. Il guadagno viene dall'**architettura** (batching, GPU-driven,
   parallelismo del lavoro CPU, frame graph), non dal numero di thread.
4. **Rust è una buona scelta per il nuovo renderer, ma non è una bacchetta
   magica.** Serve un renderer nuovo (wgpu/ash) con job system, command
   recording multi-thread, meshlet/indirect, bindless, frame graph. Il vantaggio
   di Rust è la sicurezza nella concorrenza e l'ecosistema (wgpu, rayon, ECS,
   asset), non "Rust = più fps".
5. **Raccomandazione: ibrido, non rewrite del simulatore.**
   - il **sim core** resta FG/JSBSim/Nasal/property tree, in modalità headless;
   - il **renderer** diventa un processo Rust (`wgpu` su Vulkan/Metal/DX12) che
     legge scena e aerei da `fgdata` e lo stato dal sim via shared memory o
     websocket/native protocol;
   - sviluppo incrementale, con una **spike di 4-6 settimane**: scena statica
     LOWI + G91, atmosfera/ombre/HDR, target ≥120 fps a 1440p, confronto
     screenshot con l'HDR attuale. Se la spike non raggiunge i numeri, si
     riconsidera (VSG C++ o ottimizzazione OSG).
6. Un parity completo è un prodotto **multi-anno**; la via ibrida permette di
   avere un viewer utilizzabile in mesi e di tenere FG come riferimento.

---

## 1. Come funziona oggi il rendering di FG

```
main loop (1 thread)
 ├─ fgIdleHandler()            sim, JSBSim, Nasal, property tree, menu
 ├─ FGRenderer::update()       update dello scene graph
 └─ viewer_base->frame()      OSG: event → update → cull → draw → swap
        └─ CameraGroup / Compositor HDR
             ├─ pass "geometry"   (G-Buffer, shadow cascades csm0/1/2)
             ├─ pass fullscreen   (shading, atmos, AO, bloom, SMAA, final)
             └─ ~34 <pass> in hdr.xml + include (csm, bloom, smaa, env) = 60+
```

- **OSG**: `CompositeViewer` + una finestra/contesto; `FGRenderer` imposta
  `SingleThreaded` (`flightgear/src/Viewer/renderer.cxx`); `CameraGroup` crea
  le camera dei pass; il compositore (`simgear/simgear/scene/viewer/Compositor.cxx`,
  `CompositorPass.cxx`) trasforma ogni `<pass>` in una `osg::Camera` slave.
- **Scene graph**: SimGear costruisce nodi OSG da BTG/STG/AC3D/XML; 107 effetti
  `.eff` e 147 shader HDR; gli uniform sono applicati per drawable dall'effect
  system (`EffectGeode`, `Effect`).
- **Thread osservati**: main (`fgfs`), `gl0`/`gdrv0` (glthread/driver Mesa),
  `cs0` (compute), pager, audio; 45-72 thread ma solo 3-6 attivi.
- **Dati misurati**: 6.853 drawable, 2,23 M vertici nella vista cabina;
  `cull` 7,8 ms, `draw` 10,5 ms, GPU ~10 ms; main thread 95%, `gl0` 16%,
  `gdrv0` 13%, `cs0` 8%; 47-50 fps.

### Perché `cull` e `draw` costano così tanto

| voce | causa |
|---|---|
| `cull` ~8 ms | traversal dello scene graph **per camera/pass** (geometria + 3 cascate ombre), test di bounding volume, costruzione render bin; nessun culling GPU/occlusione; 2,2 M vertici |
| `draw` ~10,5 ms | una `StateSet` per drawable: bind di VAO/program/texture, `glUniform*` per gli uniform dell'effetto, draw call singole; ~1,5 µs/drawable tipico della submission GL "immediata" |
| GPU ~10 ms | G-Buffer multi-RT, shadow atlas 8192, bloom a 7 livelli, SMAA, atmosfera, AO, 4x MSAA a 1663x1274; il pass `geometry` da solo 4-8 ms |
| serializzazione | cull+draw+swap sullo stesso thread; la sim (1,7 ms) è in coda dietro al rendering |

La GPU è al **35-45%**: il frame dura ~21 ms ma la GPU ne usa ~10. Il resto è
CPU che prepara e invia comandi. Una scena così, su una 7900 XTX, un renderer
moderno la disegna a 150-250 fps.

---

## 2. Perché OSG 3.6.5 è il limite strutturale

1. **Threading per contesto, non per lavoro.** `ViewerBase::startThreading`
   crea un `GraphicsThread` per contesto; `Renderer::draw` serializza
   cull+draw sul contesto. Con una finestra c'è un solo thread di rendering.
   I modelli `CullThreadPerCameraDrawThreadPerContext` creano thread per camera:
   la scena principale è **una** camera (le cascate ombre sono camera separate e
   *potrebbero* cullare in parallelo), ma il draw resta serializzato sul
   contesto; i 60 pass HDR sono fullscreen quad. Non testato (rischio
   instabilità), mentre `CullDrawThreadPerContext` non ha guadagnato e
   `DrawThreadPerContext` si è bloccato.
2. **OpenGL è seriale.** Non esiste (nemmeno in GL 4.6) la registrazione di
   command buffer da più thread come in Vulkan/D3D12. Mesa `glthread` sposta la
   submission su un secondo thread (`gl0`/`gdrv0`), ma il lavoro di stato,
   uniform e draw call resta sull'app thread.
3. **Nessuna feature GPU moderna**: niente bindless descriptor array, niente
   multi-draw indirect, niente mesh shader/meshlet, niente GPU-driven culling
   (compute → indirect), niente pipeline state object espliciti, niente
   persistent mapped buffer, niente barrier/timeline semaphore, niente async
   compute, niente render graph con aliasing delle risorse.
4. **Modello a oggetti/StateSet**: una draw call per drawable, stato per
   oggetto; il batching e l'instancing esistono (`TreeBin`, `SGBuildingBin`,
   `ObjectInstanceBin`) ma il contenuto FG non è autoriale per quello, e gli
   effetti applicano molti uniform per drawable.
5. **Compositor**: 60+ pass come camera separate, molte texture intermedie,
   risoluzione piena, MSAA 4x; overhead di banda e di stato. Non c'è un frame
   graph che fonda pass o riusi le risorse.
6. **Manutenzione/ecosistema**: OSG 3.6 è in manutenzione; non esiste un OSG 4
   Vulkan utilizzabile; la community è piccola rispetto a wgpu/Vulkan/VSG.
   La build usata qui è `OpenSceneGraph-3.6.5-190-g7ee1243a1` (ago 2025), GL
   core.

### Cosa si può ancora spremere da OSG (e perché non basta)

- istancing/batching spinto di edifici, alberi, oggetti (`ObjectInstanceBin`),
  merge di geometrie statiche, LOD più aggressivo, riduzione drawable;
- riduzione pass (ombre, bloom, AA), risoluzione interna, `lod-scale`;
- `CullDrawThreadPerContext` (verificato: nessun guadagno), `DrawThreadPerContext`
  (verificato: **hang**);
- oggetti/vegetazione casuale ridotti, `building-density`, `random-objects`.

È un guadagno possibile del 10-30% con molto lavoro sul contenuto, non un
salto di architettura. Non porta a un prodotto 2026.

---

## 3. Misure A/B già fatte (per non riprovare strade morte)

| configurazione | fps reali | esito |
|---|---|---|
| default (OSG, SingleThreaded, main su CPU 0) | **47,6-50,2** | migliore; CPU 0 è il CCD con 3D V-Cache |
| `thread-cpu-affinity=osg` (main libero) | 24-28 | `cull` 14-17 ms: main migra sul CCD1 e perde la V-Cache |
| `thread-cpu-affinity=none` | crash | SIGSEGV in `set_livery.nas` (Canvas 4096); non usare |
| `MT=CullDrawThreadPerContext` | ~40 | main 83% + render thread 13%, nessun guadagno |
| `MT=DrawThreadPerContext` | hang | main loop bloccato, httpd muto; non usare |

Lezione: **non è "quanti core"**, è **come è organizzato il lavoro**. Spostare
thread su un altro core può perfino peggiorare (cache/V-Cache, cross-CCD).

---

## 4. Requisiti del prodotto 2026

Dal meglio di FG, più i requisiti non funzionali:

- fedeltà di volo e sistemi: JSBSim, Nasal, property tree, aerei e strumenti;
- mondo largo, scenery WS2/WS3, streaming TerraSync, aeroporti/navdata;
- meteo, nuvole volumetriche, acqua, atmosfera fisica, ombre, HDR;
- aerei con animazioni (superfici, carrello, luci, materiali, liveries);
- UI/menubar/PUI/Canvas e multiplayer;
- **target**: ≥120 fps a 1440p su 7900 XTX (e ≥60 su iGPU/Steam Deck con
  preset), CPU frame <8 ms, GPU frame <8 ms, stutter-free, caricamento
  incrementale, hot reload di shader/materiali;
- sviluppo **AI-assisted**: codice esplicito, test, benchmark, screenshot
  diff, documentazione viva.

---

## 5. Architettura proposta: sim core FG + renderer Rust

```
┌─────────────────────────────┐        ┌──────────────────────────────┐
│  FG headless / sim core     │        │  Renderer Rust (wgpu/ash)    │
│  JSBSim, Nasal, systems,    │ state  │  window, Vulkan/Metal/DX12   │
│  property tree, weather,    │───────▶│  frame graph, job system     │
│  navdata, multiplayer       │◀───────│  GPU-driven, meshlet, PBR    │
│  (eventualmente --no-render)│ input  │  atmosfera/nuvole/acqua/HDR  │
└─────────────────────────────┘        └──────────────────────────────┘
              │                                      │
              └──────────── fgdata ──────────────────┘
                    BTG/STG/AC3D/XML/eff/texture
```

### 5.1 Perché ibrido

- Non si riscrive il simulatore (300k+ LOC, JSBSim, Nasal, sistemi, navdata).
- Il renderer può evolvere e essere misurato da solo.
- FG resta il riferimento/regressione: stessa scena, stesso aereo, screenshot
  A/B.
- Si può partire **senza toccare FG**: FG con finestra piccola + websocket
  delle proprietà; poi patch `--no-render` e shared memory.

### 5.2 Renderer (Rust)

| scelta | raccomandazione |
|---|---|
| API | **wgpu** per velocità e portabilità; **ash** (Vulkan) se servono mesh shader, descriptor indexing pieno, timeline semaphore, ray tracing |
| struttura | render graph esplicito (pass, risorse, barrier, aliasing); frame in flight 2-3; staging ring; pipeline cache su disco |
| parallelismo | job system (`rayon`/`bevy_tasks`) per update, culling frustum/occlusione, LOD, costruzione draw list; **command encoder per thread** (wgpu) e registrazione per pass |
| geometria | meshlet/cluster (tipo Nanite semplificato), GPU culling con compute → indirect draw; instancing massivo per edifici/alberi; LOD continuo per terrain |
| materiali | grafo materiali → pipeline cache; bindless/descriptor array; texture KTX2/Basis; hot reload WGSL/SPIR-V |
| mondo | coordinate double per posizione, rendering camera-relative (origin rebasing per tile/chunk); terrain clipmap/quadtree |
| illuminazione | deferred/clustered forward+, PBR, CSM, IBL, AO, bloom, TAA/FSR/DLSS (via SDK), WBOIT/OIT |
| atmosfera/acqua/nuvole | portare gli algoritmi FG (Bruneton, Gerstner/PMS, volumetric) in WGSL/SPIR-V |
| animazioni | sistema dati (track per osso/nodo) valutato dalle proprietà del sim; liveries come compositing texture |
| UI | `egui` per HUD/debug; strumenti/Canvas in una fase successiva |
| profiling | timestamp GPU per pass, HUD CPU/GPU, `tracing`/`puffin`, screenshot test |

**Nota onesta**: wgpu non espone ancora mesh shader e alcune feature Vulkan
avanzate; se la spike mostra che servono, il layer "device/backend" va tenuto
sottile per passare ad `ash`. Non è un problema di linguaggio, è di feature set.

### 5.3 Asset pipeline

| sorgente FG | conversione | formato runtime |
|---|---|---|
| BTG/STG (terreno, oggetti) | exporter C++ con SimGear (riuso loader) o parser Rust | tile terreno: height grid + material id + texture array + cluster meshlet |
| AC3D `.ac` + XML animazioni | `assimp` (legge `.ac`) o parser Rust; XML resta XML | glTF/meshopt + track animazioni + materiali |
| `.eff` + GLSL | traduzione in grafo materiali + WGSL/SPIR-V | pipeline cache |
| PNG/DDS | `ktx2`/`basis-universal` (BC7/ASTC) | texture GPU-ready |
| liveries Canvas | compositing in Rust (blend livelli) | texture array/KTX2 |

Cache su disco per tile/materiale; streaming asincrono con priorità (camera,
LOD, direzione di volo); invalidazione per hash.

### 5.4 Ponte sim ↔ renderer

| fase | meccanismo | costo/limite |
|---|---|---|
| prototipo | FG normale con finestra 64x64, `--disable-gui`, websocket proprietà (`/PropertyListener`) | latenza ~1 frame, traffico proprietà |
| produzione | patch FG `--no-render` (null viewer) + shared memory ring (stato 240 Hz + comandi) | pulito, bassa latenza, serve patch FG |
| alternativa | `native-fdm`/`native-ctrls` UDP | solo stato FDM, non animazioni/Nasal |

Per il prototipo bastano: posizione/orientamento camera e aereo, superfici,
carrello, luci, meteo, orario; le animazioni si valutano dalle proprietà.

### 5.5 UI e strumenti

- Fase 1: HUD/debug in `egui`.
- Fase 2: strumenti base (texture/animazioni) nel renderer.
- Fase 3: PUI/menubar/Canvas: o si reimplementano, o si tiene FG in una finestra
  separata per i dialoghi finché il resto non è pronto.

---

## 6. Opzioni a confronto

| opzione | tempo demo | tempo parity | rischio | payoff |
|---|---|---|---|---|
| **A. Ottimizzare OSG** (batching, LOD, pass) | giorni | settimane | basso | +10-30%, non 2026 |
| **B. VSG (Vulkan C++)** | 2-3 mesi | 9-15 mesi | medio-alto (porting effetti/compositor) | architettura moderna, resta C++ |
| **C. Rust/wgpu ibrido** (raccomandata) | **1-2 mesi** | **12-18 mesi** | alto ma incrementale | 2026, AI-friendly, sim intatto |
| **D. Rewrite totale Rust** (sim+renderer) | 6-12 mesi | anni | altissimo | controllo totale, perde JSBSim/Nasal |
| **E. Bevy come renderer** | 1 mese | 9-12 mesi | medio (engine fight) | ECS/PBR pronti, mondo largo da fare |

**Perché C e non E**: Bevy dà PBR/ECS ma il mondo double-precision, terrain
clipmap, compositor custom, formati FG e UI richiedono comunque custom; il
render graph di Bevy cambia spesso. Meglio `wgpu` + un ECS leggero (`hecs` o
`bevy_ecs` solo per la scena) e un renderer nostro.

**Perché non B**: VSG è ottimo (Vulkan, multithread command recording, usato in
osgEarth), ma resta un porting C++ massiccio e non dà i vantaggi di sicurezza/
ecosistema Rust richiesti. Se la spike Rust fallisce sui requisiti GPU, VSG è
il piano B naturale.

---

## 7. Piano a fasi (con criteri di accettazione)

### F0 — Fondamenta (1-2 settimane)
- freeze del benchmark attuale (`test/perf.sh`, PERF, screenshot LOWI/G91);
- decisione **wgpu vs ash** (spike di 2 giorni con un triangolo + timestamp GPU);
- schema dati runtime (terreno, mesh, materiali, animazioni);
- exporter BTG/STG (C++ con SimGear) e AC3D (assimp) → cartella cache;
- repo `renderer/` Rust, CI, `cargo fmt/clippy/test`, licenza GPL compatibile.

**Accettazione**: export di 1 tile LOWI + G91; viewer wgpu che mostra la mesh
statica a 1440p; screenshot.

### F1 — Spike renderer (4-6 settimane)
- terreno LOWI (1-4 tile) con texture, PBR, CSM, atmosfera, HDR, bloom, TAA;
- G91 statico con materiali/livery;
- HUD profiler CPU/GPU per pass;
- confronto screenshot con FG HDR stessa camera.

**Accettazione**: ≥120 fps a 1663x1274 (o 1440p) sulla 7900 XTX; CPU frame
<8 ms; GPU frame <8 ms; differenza visiva giudicata accettabile.

### F2 — Ponte sim (4-6 settimane)
- FG piccolo/headless + websocket o shared memory;
- camera libera, posizione/orientamento, input di volo;
- animazioni aereo (superfici, carrello, luci), livery;
- HUD strumenti base — **fatto**: etichette, nastri (`tape`/`gauge`) e scala di
  beccheggio (`ladder`) dell'HUD di FG (`$FG_ROOT/Huds/*.xml`, `/sim/hud/*`,
  `--enable-hud`), cioè velocità/quota/prua e orizzonte artificiale a schermo;
  restano `dial`/`turn-bank-indicator`/`runway` e le opzioni della ladder che
  chiedono dati che non calcoliamo ([`docs/hud.md`](hud.md)).

**Accettazione**: volo manuale con G91, animazioni corrette, latenza <2 frame.

### F3 — Mondo e meteo (8-12 settimane)
- streaming tile, LOD/meshlet, edifici/alberi instanced, occlusion culling;
- acqua (Gerstner/PMS), nuvole volumetriche, luce notturna, surface lights;
- trasparenze WBOIT/OIT, particelle/fumo.

**Accettazione**: sorvolo LOWI+Innsbruck a 120 fps, memoria stabile, streaming
senza stutter.

### F4 — Parity funzionale (8-12 settimane)
- strumenti/Canvas o UI equivalente, menubar, dialoghi;
- meteo/multiplayer/navdata; aerei multipli; hot reload materiali;
- packaging Linux (Flatpak/AppImage), preset qualità.

**Accettazione**: stesso volo in FG e nel nuovo renderer, differenze note e
documentate; 60 fps su iGPU con preset.

### F5 — Hardening
- test automatici, fuzzing dei formati, screenshot diff in CI, telemetria
  opt-in, documentazione, release.

---

## 8. Cosa riusare da FGFS (il "meglio")

- **Simulazione**: JSBSim, Nasal, sistemi, property tree, FDM, multiplayer,
  weather, navdata.
- **Dati**: scenery WS2/WS3, aeroporti, aerei `.ac`/XML, liveries, effetti,
  shader (algoritmi), texture.
- **Algoritmi**: atmosfera, acqua, nuvole, ombre, WBOIT, materiali.
- **Test/banchi**: `test/*`, logger `PERF`, screenshot A/B.
- **Lezioni**: le trappole documentate in `docs/stable-state.md` e
  `docs/CHANGES.md` (HDR, materiali, trasparenze).

## 9. Rischi e mitigazioni

| rischio | mitigazione |
|---|---|
| scope enorme (parity multi-anno) | fasi con acceptance; sim intatto; UI inizialmente delegata |
| fedeltà visiva | screenshot diff, stessi shader/algoritmi, scene di riferimento |
| formati FG | exporter riusa i loader SimGear; cache e versionamento |
| wgpu feature mancanti | layer backend sottile, piano B `ash`/VSG |
| churn ecosistema Rust | versioni pinnate, MSRV, CI, test |
| codice generato dall'AI | test, clippy, benchmark, revisione, doc; niente merge senza misura |
| licenza GPL | il progetto resta GPLv2-compatibile; asset e aerei hanno licenze proprie da verificare |
| regressioni sim | FG resta eseguibile come riferimento; bridge versionato |

## 10. Prossimi passi (senza toccare il prodotto)

**F0 fatto il 2026-11-07** (vedi `renderer/` e `docs/CHANGES.md` C46):

- rustup 1.99.1 in `~/.cargo`, workspace `renderer/` (`fg-scene`, `fg-assets`,
  `fg-render`, `fgviewer`);
- loader AC3D → scena → wgpu 30 → PNG offscreen;
- C172: 47.779 triangoli, 26 materiali, render 1280x800 in **7,0 ms**;
- G91 tail: 98.803 triangoli, 6,8 ms;
- **terreno LOWI** via `decode_binobj` → OBJ: 15.031 triangoli, 1280x800 in
  6,8 ms (pista/taxiway/apron, colori per materiale);
- **G91 su LOWI** (`renderer/test.sh`): loader dei model XML + posizionamento
  geodetico + ear clipping; 155 mesh / 2,61 M triangoli, `frame_ms≈1,2` a
  1663x1274. Le animazioni non sono ancora valutate (F2), quindi alcune parti
  restano nella posa di modello; `MODE=tail` è la variante pulita;
- `cargo fmt`/`clippy -D warnings`/`test`/`scripts/smoke.sh` verdi;
- scelta wgpu registrata in `renderer/docs/adr/0001-wgpu-vs-ash.md`;
- regole AI-assisted in `renderer/AGENTS.md`.

Prossimo (F1):

1. Parser **BTG nativo** (o exporter batch con cache) + STG/edifici/alberi;
2. Terreno LOWI + dintorni, camera libera, CSM, atmosfera, HDR, TAA.
3. G91 completo (XML/animazioni statiche) + liveries Canvas.
4. HUD profiler CPU/GPU per pass; confronto screenshot con FG HDR.
5. Solo dopo: patch FG `--no-render` e shared memory (F2).

**Catena HDR (F1, C171)**: geometria → MSAA 4x → resolve → TAA → **bloom** →
tonemap ACES → 8 bit. Il bloom (`crates/fg-render/src/bloom.rs`,
`shaders/bloom.wgsl`) è un bright-pass a soglia 1.0 seguito da una piramide a 5
livelli (box 2x2 in discesa, tent 3x3 additivo in salita) ricomposta come
`hdr + 0.35 * piramide` prima del tonemap. Serve a non dover mai disegnare i
quad finti che FG usa per le luci (`Effects/lights/procedural_light.ac` è una
lastra 2x2 m con un `.eff` additivo): quei modelli restano **saltati**, e le
spie con `<emission>2.0</emission>` (bassa pressione olio/carburante del G91)
diventano aloni invece di rettangoli bianchi. Misurato: alone +2.9% di luminanza
media attorno alle spie, **0.000%** di pixel cambiati fuori dall'area della
spia, costo dentro il rumore della misura (17.0 vs 17.2 ms a 1663x1274 con
`--frames 10`). Regressione: `scripts/bloom-check.sh`, A/B con `FG_NO_BLOOM=1`.

**F2 in corso** (ponte httpd): posizione/assetto con matrice radice per frame,
stato letto in un thread (~1,7 MB, una richiesta `/json/?d=4`, ~75-95 ms) e
**animazioni XML live per mesh** (storage buffer di matrici, `instance_index`).
Misura: finestra 100 fps, 10-11 snapshot/s, posa che cambia con i switch in FG
(C47-C53 in `docs/CHANGES.md`). **C70**: il trasporto è passato al websocket
`/PropertyTreeMirror` (5,6 MB una volta, poi ~4,5 kB/s di delta contro 17 MB/s
del polling `/json/`), con due bug di FG corretti (un `created` sempre `null` e
i listener dei padri spenti fuori da `/sim`). **C71**: livree come in FG —
`<texture-prop>` del modello e Canvas del G91 (base + sporco + simboli composti
in un PNG in cache). Restano per F2: normal map/PBR per-livrea, i `dial`/`turn-bank-indicator`/`runway`
dell'HUD (etichette, nastri e ladder ci sono, `docs/hud.md`);
la patch FG `--no-render` + shared memory viene dopo.

---

## Appendice A — Come misurare (riproducibile)

```bash
cd ~/fgfs/new
./test/perf.sh base                         # fps reali + righe PERF
FG_PERF_LOG=1 ./run_fgfs.sh ...             # PERF a mano
# dettaglio drawable/vertici (costoso: +2-3 ms):
--prop:/sim/rendering/perf-log/scene-stats=true
```

Campi utili: `phases_ms sim/wait/update/osg`, `osg_ms event/update/cull/draw/
gpu/swap`, `fps`/`frame_ms` p50/p95/p99/max, `cpu`/`threads`/`top`, riga
`PERF passes` (nomi dei pass del compositore).

## Appendice B — File chiave

| area | file |
|---|---|
| main loop / viewer | `flightgear/src/Viewer/fg_os_osgviewer.cxx`, `renderer.cxx` |
| camera/compositor | `flightgear/src/Viewer/CameraGroup.cxx`, `simgear/simgear/scene/viewer/Compositor*.cxx` |
| scena | `simgear/simgear/scene/tgdb/*`, `simgear/simgear/scene/model/*` |
| effetti/materiali | `simgear/simgear/scene/material/Effect*.cxx`, `fgdata/Effects/*.eff` |
| HDR | `fgdata/Compositor/HDR/*.xml`, `fgdata/Shaders/HDR/*` |
| misure | `flightgear/src/Viewer/fg_os_osgviewer.cxx` (FGPerfLog), `test/perf.sh` |
| decisioni/stato | `docs/CHANGES.md` (C45), `docs/stable-state.md` (§3.ter) |
