# Backlog (open, measured, waiting for a decision)

Items are kept here so they do not get lost; each one already has a measurement
or a diagnosis behind it.

## Stato a fine sessione (2026-11-20)

**Fatto e verificato** (dettagli nei commit e in `docs/nasal-rust.md`):

- struttura: `fg-sim` spezzato per meccanismo, porta `live::SimLink` (processo
  JSBSim / mirror / httpd / fake), loop di politica fuori dal viewer; ADR 0004,
  0005, 0006; `check-size`/`check-layers`/`check-all` come cancelli;
- Nasal: corpus differenziale **17/17** contro l'oracolo C, **510/511** `.nas`
  reali, locali in **slot**, namespace come **vista hash**, `bits`/`open`/`read`,
  `io.stat` col layout di FG, `setlistener(initial)` **sincrona**,
  `getChild(nome,0)`, `~=` su vettori, core di fgdata a **47 moduli / 110
  listener / 3 028 proprietà**;
- prestazioni Nasal: 2,0–4,3× → **1,5–3,1×** il C (misurate da
  `scripts/nasal-bench.sh`), con il dirupo dei 2 000 globali (13,6× → 0,8×)
  trovato da un caso sintetico.

**In sospeso, in ordine di valore** (ognuno ha la sua evidenza sotto):

| # | punto | dove |
|---|---|---|
| 1 | ~~**regola dell'include**~~ — **fatto** (2026-11-20, settima passata): `io.include` esegue il file **nello scope di chi include** (`run_chunk_in`), quindi i `var` inclusi sono membri del modulo che include; verificato da `io_include_lands_its_vars_in_the_including_namespace` e da `std.Vector`/`std.Hash` | §3.0 |
| 2 | **proprietà lato motore** che FG ha all'avvio e noi no (`controls.nas`, `hdr.nas`: «nil in numeric context») — è la lista che sblocca `view`/`dynamic_view` | §3 (nuovo) |
| 3 | **navigatore di rotte** (port di `FlightPlan` + espansione `via` airway + `/autopilot/route-manager/*`): `registerFlightPlanDelegate` è API **C++** di FG (`src/Navaids/FlightPlan.cxx`, 2 346 righe), fuori dal perimetro dell'interprete. **Rinviato** alla decisione del manutentore: si prende in mano **appena l'aereo decolla** (vedi §"Che cosa viene prima: il decollo") | §3 |
| 4 | accendere `--nasal-core` di default, **criterio**: 0 errori dei moduli e G91 a 0 callback fallite | §3 |
| 5 | **menù** (`fg-menu` + `fg-command`): con il core acceso, `/sim/menubar` materializzato da fgdata, confronto uno-a-uno col dump di FG | ADR 0005 (M3) |
| 6 | **router proprietà ↔ FDM** (ADR 0005 M4) e una sola rappresentazione per il renderer (M5) | ADR 0004/0005 |
| 7 | `parser.rs` sopra le 1 000 righe: spezzare statement/espressioni | ADR 0005 §Progress |

### Che cosa viene prima: il decollo (decisione del manutentore, 2026-11-20)

Ordine fissato, e vale per i prossimi lavori:

1. **far decollare il G91** — è l'unica cosa aperta che tocca l'obiettivo del
   progetto (il renderer *usa* l'aereo, non lo guida al posto suo): l'ultimo
   anello è quello della dodicesima passata (lo `<switch><output>` del sistema
   `G91-autopilot` che non arriva al nodo pubblicato dallo stream).
   **Criterio di accettazione**, misurato e non "sembra che vada":
   `pilot-ass-status-id` che arriva a `10.3` e poi `10.5`,
   `velocities/vcas > 30 kt` entro 20 s dalla pressione di *Take off*, e il
   gruppo freni/carrello che segue (`sw-handle-brake-release` → `1`);
2. **il navigatore di rotte in Rust** (`FlightPlan` + `via` airway +
   `/autopilot/route-manager/*` + il delegate di fgdata, letto e non riscritto):
   il livello dati su cui si innesta **c'è** (`navdata`: aeroporti, piste,
   radioassistenze, waypoint, 70 291 segmenti di airway con le quote, C170);
3. **Photoscenary** (vedi sotto), che è il pezzo "mondo".

****Mondo (scenario di FlightGear)** — fatto (C178): `fgviewer --scenery
~/.fgfs/TerraSync` legge lo scenario di FG **nativo** (STG -> `OBJECT_BASE` +
`OBJECT <ICAO>.btg`, lettore BTG in `fg-assets/src/btg.rs`, bucket/STG in
`scenery.rs`) e carica i `(2r+1)²` tile attorno all'aereo; in volo li ricarica
quando attraversa un bucket (`fgviewer/src/world.rs`). Il **fotoscenario**
satellitare di `/home/abassign/fgfs-scenery/photoscenery`
(`Orthophotos/<base>/<index>.dds`, DXT1 fino a 16384×8192) viene sovrapposto al
terreno come in FG (`OrthophotoBounds::getTexCoord`), caricato **compresso**
sulla GPU (`Bc1RgbaUnormSrgb`, una texture per bucket, cache fra i ricarichi);
i `lf_*` restano sopra. Il launcher e il viewer trovano le radici da soli
(`fg_sim::paths::scenery_roots`).

**Qualità visiva del mondo (C179)** — tre difetti misurati e corretti:
1. **viste esterne**: il far plane era `100 × distanza camera-aereo` (~2 km) e
   tagliava le montagne oltre i 2 km («dimezzate in altezza» dall'esterno,
   intere dalla cabina, che usa `far-plane-m` 120 km). Ora anche le esterne
   arrivano a 120 km (`aircraft_camera`, test in `window::tests`);
2. **dettaglio con la distanza**: le orthophoto BC1 erano caricate con un solo
   mip (16384×8192 minificata a km → rumore/verde sporco). `dds::bc1_mip_chain`
   genera la piramide BC1 nel dominio compresso (box 2×2, fermandosi a 8×4
   multiplo di 4); `texture.rs` carica tutti i livelli; il sampler anisotropo 8×
   fa il resto;
3. **aeroporto**: l'orthophoto (1 m/px) non sostituisce più `pa_*`/`pc_*`/`lf_*`
   (piste, piazzali, segnaletica, luci): restano le texture FG nitide da 20 m,
   mentre erba e terreno attorno usano la foto — e `dds::dimensions` legge solo
   l'header (leggeva 64 MB per mesh: upload scena da 6,9 s a ~2,2 s).

I colori dell'aereo sono invariati: rendering con e senza fotoscenario (e
vecchio binario contro nuovo, di giorno e con JSBSim) danno pixel identici
sull'aereo.

**Luci del G91: parametri replicati (C182)** — verificate le 54 `<light>` del
G91 (Composer, Canopy, Wing, accessori) e i 4 `<animation><type>light</type>`
legacy:

- **direzione**: le luci con `<pitch-deg>/<roll-deg>/<heading-deg>` (34) e
  `<lookat-x-m/…>` erano lette come vettore nullo; ora `lights.rs` replica
  `SGLight::configure` (`q = Rz·Rx·Ry` su `-Z`; `lookat - position`;
  `pointing_*`; `x/y/z`);
- **cono**: `<spot-cutoff>` (gradi, 20–85 nel G91) e `<spot-exponent>` (0.1–100)
  passano al renderer (prima l'esponente era forzato a ≥1 e il cutoff ignorato:
  il cono non era quello dei dati);
- **parametri**: `<dim-factor>` è un `Value` di SimGear con `<expression>`
  (`product`, `sum`, `difference`, `min/max`, `cos`, …), `scale/offset/min/max/abs`;
  il G91 usa `cos(irradiance_light_green)` nella luce luna della canopy e
  `ephemeris/moon/phase` (pubblicata in radianti come `MoonPos::getPhase`);
- **canali**: `ambient`/`diffuse`/`specular` restano separati (la
  `canopy-ambient-gray-specular` è solo speculare: prima veniva scartata perché
  `diffuse+ambient=0`); attenuazione OSG `1/(c+l·d+q·d²)` con finestra a
  `<range-m>` — i fari esterni del G91 (diffuse 30) la usano, una pura inversa
  quadratica rendeva il fascio invisibile — e la posizione/direzione delle luci
  è trasformata dalla gerarchia `<offsets>` (radice G91 z −0.45 m);
- **spazio delle luci**: le luci dell'aereo usano la sua `model` (nuovo
  `light_model` uniform), non quella del draw group: prima illuminavano solo
  l'aereo, non la pista (la group del terreno ha un'altra matrice);
- **finestra live**: il loop della finestra non chiamava mai `set_lights`: le
  luci del G91 esistevano solo nei render PNG. Ora vengono lette e applicate a
  ogni frame; pubblicate anche `/ephemeris/{sun,moon}/local` e
  `/ephemeris/moon/phase` quando non c'è FG.

Verifica: `scripts/lights-check.sh` (14 luci accese, pannello a 34), render
notturno con `external-landig-light-sx`/taxi accesi (fascio sulla pista).

**Tasti P/G e indicatore di velocità (C249)** — segnalato: *"manca il comando
pause con la P ed il comando che apre o chiude il carrello con il tasto G, poi
l'indicatore della velocità non funziona non so il motivo è uno strumento tutto
JSBSim come logica"*. Tre cose distinte:
- `fgviewer/src/key_commands.rs` (nuovo, meccanismo): `P` toggla
  `/sim/freeze/master` e `simulation/pause` (e congela l'orologio del viewer);
  `G` toggla `/controls/gear/gear-down` e invia `gear/gear-cmd-norm` +
  `/controls/gear/gear-down` al FDM, come il pulsante X52 del carrello;
  `window.rs` collega i due tasti in `window_event` e nel loop salta il
  poll/pump quando `P` ha messo in pausa; `main.rs` registra il modulo.
- **Indicatore di velocità**: il quadrante visibile è il Kollsman AVU-8-B
  nuovo (`Kollsman AVU-8-B.xml`), il cui ago legge
  `fdm/jsbsim/systems/gauges/pneumatic/AVU-8-B/CAS-to-gauge-deg`, calcolato
  dal sistema JSBSim `Systems/AVU-8-B.xml` da
  `/instrumentation/airspeed-indicator/indicated-speed-kt` e `indicated-mach`.
  Nel processo JSBSim quei nodi erano rimasti a 0 (seed) perché gli output
  degli strumenti FG (`instruments.rs`) vivevano solo nell'albero del viewer:
  ora `fgviewer/src/instrument_feed.rs` (nuovo) copia nel FDM, con
  `Command::Script`, i valori degli strumenti che il modello legge
  (`Declarations::roots`), saltando quelli che il modello stesso scrive
  (`Declarations::written`, nuovo `fg_sim::jsbsim::written_paths()`: il
  `setting-inhg` dell'altimetro del G91 viene dal suo pomello); `instruments.rs`
  pubblica anche `indicated-mach` (da `/fdm/jsbsim/velocities/mach` o
  `/velocities/mach`), `fdm_paths.rs` mette `velocities/mach` nel flusso.
- **Alias che avvelenavano i target**: `G91-R1B-common.xml` ha
  `<float n="3" alias="/position/altitude-ft"> 0 </float>`: `Tree::flatten` e
  `sync_from_tree` copiavano il testo stantio del nodo alias e, passando per
  `Tree::set` (che segue l'alias), riscrivevano `/position/altitude-ft` a 0 a
  ogni frame. Ora `flatten` e `sync_from_tree` saltano i nodi con alias.
Verificato live: G91 a terra, `AVU-8-B/CAS-to-gauge-deg` = 0.0037 (segue
`indicated-speed-kt` = 0.0039, prima era 0), `/position/altitude-ft` = 1917.8 e
non più 0; `P`/`G` compilati e testati; test workspace, clippy `-D warnings`,
`check-size`/`check-layers` puliti; release ricompilato.

**Manovrabilità del G91: il CG dell'aereo era stato alterato (C248)** — segnalato:
*"noto che la manovrabilità dell'aereo è estremamente limitata non ricordo che il
G91 nella versione di FGFS avesse tali problemi"*. Causa trovata confrontando
`G91-R1B_HD` con la copia usata da FlightGear (`G91-R1B_HD-backup`, stesso
`vfgs.log`): l'unica differenza di dinamica è il CG modificato da C99 in
`Systems/G91-mass-balance.xml` (209 → 198 in; CG totale a pieno carico 201.4 in
contro 209.2 in, cioè ~8 in = 14% MAC più statico). Con quel CG il G91 a 250 kt
si ferma a ~6-7° di alpha a pieno cabra (contro ~11° con il dato originale) e a
mezzo comando la curva non lineare del FCS dà ~1.5° di equilibratore: da qui la
sensazione di comandi quasi assenti. La modifica C99 era un workaround per il
sedere a terra all'avvio (a CG 209 l'aereo partiva ~0.2 m troppo in alto,
rimbalzava sul carrello anteriore e si appoggiava sullo skid di coda, 15.6°).
Ripristinato il file dell'aereo dal backup (CG 209, nessuna modifica al modello);
la partenza a terra ora è gestita nel FDM: `fg-sim/src/jsbsim/process.rs`
avvia JSBSim con `--suspend`, dopo `RunIC()` legge `inertia/cg-z-in` e
`gear/unit[i]/z-position` (geometria reale del carrello, già posizionata dal
sistema dell'aereo), mette il CG all'altezza della ruota più bassa meno 0.05 ft
via `position/h-agl-ft` e toglie il pause. Il CG e i dati dell'aereo non si
toccano. Verificato: G91 LOWI 08 parte e si assesta in ~1.5 s a 2.90° con tutti
e tre i carrelli a terra (`WOW` 1, skid di coda 0, AGL 4.76 ft); `--fdm-seconds`
funziona; test `fg-sim`/`fgviewer`, clippy `-D warnings`, `check-size`/
`check-layers` puliti; release ricompilato. Nota: il file
`G91-R1B_HD/Systems/G91-mass-balance.xml` è stato riportato al contenuto
originale (era l'unico file di dinâmica modificato da C99; le altre modifiche
guardate da `/sim/rendering/fgfs-neo` restano).

**Il terreno del FDM segue la pista disegnata (C247)** — segnalato: *"durante il
decollo l'aereo non segue l'effettivo andamento della pista ed affonda dentro di
essa se questa sale"*. Causa: in JSBSim standalone il ground callback di default
è una sfera con **una sola** `mTerrainElevation` costante
(`FGGroundCallback.cpp`), mentre FlightGear aggiorna il suolo sotto l'aereo dalla
ground cache dello scenario a ogni movimento (`FGInterface::_update_ground_elev_at_pos`,
`flight.cxx`). Su una pista in pendenza l'aereo restava alla quota della soglia
e affondava nella superficie disegnata che sale. `FGPropagate::bind` espone
quella quota come proprietà scrivibile `position/terrain-elevation-asl-ft`
(piedi ASL, `FGPropagate.cpp`). Nuovo `fg-sim/src/jsbsim/compat/ground.rs`
(JS-11: nome proprietà, conversione metri→piedi, dead band 0.05 ft, test
`terrain_elevation_is_sent_in_feet_when_it_moves`), riesportato da `jsbsim`;
nuovo `fgviewer/src/ground_follow.rs` (campiona `Ground::geod_height` sotto
l'aereo vivo e invia la proprietà solo quando si muove e solo se c'è il canale
comandi — un mirror FlightGear ha già la sua ground cache);
`fgviewer/src/window.rs` **3220 → 3229** (campo `ground_follow` + chiamata in
`poll_fg`, baseline alzata), `main.rs` invariato; `docs/compat-ledger.md` JS-11.
Verificato live sul G91 a LOWI 26 (575.66 m = 1888.6 ft): spostando l'aereo al
centro pista (580.02 m = 1902.7 ft) parte la nuova quota, JSBSim riporta
`position/terrain-elevation-asl-ft = 1902.7` e `position/h-sl-ft = 1907.5`
(CG 1.46 m sopra il nuovo suolo), senza affondare. Limite dichiarato: la
*normale* del suolo resta radiale (callback JSBSim), quindi segue la quota ma
non l'assetto della pendenza (LOWI ≈ 0.3%).

**Vista UFO non sovrascrive più le viste dell'aereo (C246)** — con la spunta
*vista UFO* attiva (`--ufo` + `--aircraft`, la memoria del launcher la teneva
accesa) il renderer sostituiva `/sim/view[n]` con le due viste integrate
dell'UFO: la vista 0 diventava l'UFO, CTRL-V tornava all'UFO e la tab View
(che legge l'XML dell'aereo) sembrava scollegata. Ora in modalità combinata le
viste restano quelle dell'aereo (0 = pilota, CTRL-V compreso) e i due punti di
vista dell'UFO sono accodati come 900 (dall'UFO) e 901 (orbita esterna), anche
nella lista della tab View quando la spunta è attiva (`GET /api/views?ufo=1`).
`views reload` li riaggiunge. Verificato: c172p `--ufo --view 0` → `vista 0
«»`, 7 viste (0,100..103,900,901); `--view 900` → «UFO · UFO»; G91 idem (20
viste). 

**Viste modificabili dalla tab View (C245)** — le celle FOV, offset x/y/z,
pitch e heading della tabella View sono ora campi numerici: ogni modifica è
salvata per aereo in `view-profiles.json` (`edits`, percorso proprietà →
valore), mostrata subito in `GET /api/views` (applicata al tree prima del parse)
e passata al render successivo come `--prop` (`views::merged_overrides`). Sul
viewer in esecuzione `POST /api/views` manda `set <path> <value>` e il nuovo
comando di controllo `views reload` (`view_camera::api_command`), che rilegge
`/sim/view[n]` e riapplica la vista attiva («vista N ricaricata: fov=…»);
«Ripristina viste» azzera gli edit e rimanda i valori XML. Funziona anche per la
vista pilota senza nome (`/sim/view` di c172p, non `/sim/view[0]`). Verificato:
c172p vista 0 FOV 73.6→60 e x −0.21→0.42, reload live ok, reset torna ai valori
del file.

**Zoom cancellato dal fov della vista (C204)** — `CTRL+rotellina` aggiornava
`view_zoom` e `aircraft_camera` costruiva il fov `base / zoom`, ma subito dopo
`window.rs` riapplicava `/sim/current-view/field-of-view` (il fov base della
vista) quando differiva da `camera.fov_deg`: ogni zoom veniva annullato nello
stesso frame. Ora il fov da applicare è `fov / view_zoom` (clamp 3..120°), così
zoom rotellina e tastiera funzionano davvero in tutte le viste.

**Tab View: anteprima live e zoom CTRL+rotellina (C203)** — la tab View
mostra una colonna **Mostra** (`Vedi` / `● in uso`): il clic invia
`POST /api/views {"aircraft":…,"show":N}` → comando socket `view N` al viewer,
che applica subito la vista anche se non è tra quelle abilitate per `V`
(`view_camera::api_command`), così si decide guardando il render; `GET
/api/views` riporta `current` (`/sim/current-view/view-number`) e la riga
attiva è evidenziata. Lo zoom con la rotellina è ora **solo CTRL+rotellina**
(vista: `view_zoom`, orbita: `view.zoom`); la rotellina semplice agisce solo
sul controllo sotto il cursore in modalità puntatore (nessun tasto/trascinamento
attivo) e non fa più zoom, eliminando la confusione con manopole/pulsanti.
Verificato live: show 7 → `current=7`, log «vista 7 Tail Camera View
(anteprima dalla tab View)», show 0 ripristina la cabina.

**Tab View, V/CTRL-V e rotellina nelle viste (C202)** — nuova tab **View**
(tra Meteo e Control): elenca le viste dell'XML dell'aereo (`GET /api/views`,
ora con `enabled`) con checkbox per scegliere quali `V` deve scorrere; la
selezione è salvata per aereo in `~/.config/fgfs-renderer/view-profiles.json`
(`fg-launcher/src/views.rs`) e inviata al viewer live con
`POST /api/views` → `views enabled 0,1,…`; all'avvio `/api/run` passa
`--views-enabled <csv>`. `V`/`Shift+V` scorrono solo le viste abilitate
(`view_camera::next_enabled`), `CTRL+V` torna alla vista iniziale/pilota
(`reset_view`, anche col codice di controllo `0x16`); `Esc` resta reset.
Rotellina nella vista: agisce sulla manopola/pulsante sotto il cursore solo in
modalità puntatore (nessun tasto/trascinamento attivo), altrimenti fa zoom
della vista (`view_zoom`); non tocca i controlli mentre si trascina/orbita.
Verificato: `/api/views` 18 viste G91 con `enabled`, POST salva/ applica live
(`viste abilitate: [...]`), `--views-enabled 0,7,100` nel comando di avvio,
test `next_enabled_skips_disabled_and_wraps_both_ways`.

**Aghi di velocità e altimetro fermi (C201)** — gli XML dei gauge del G91
scrivono i percorsi senza slash iniziale
(`<property>instrumentation/altimeter/indicated-altitude-ft</property>`,
`instrumentation/airspeed-indicator/indicated-speed-kt`); `parse_motion` non
applicava `normalize_path` (a differenza di condizioni, scale e tex), quindi
`Tree::get_number("instrumentation/…")` tornava 0 e gli aghi restavano fermi
mentre gli altri indicatori con path assoluto funzionavano. Ora `parse_motion`
normalizza il path (`/instrumentation/...`); il test
`crates/fg-assets/tests/anim_motion.rs` verifica che 0→1000 ft ruoti l'ago.
Vale per rotate/translate/spin di tutti gli aerei con path relativi.

**Freni carrelli: verifica e freno di stazionamento (C200)** — verifica live:
i freni ruota funzionano (virtual `brakes=1` → `/controls/gear/brake-left/right=1`
e `fcs/{left,right}-brake-cmd-norm=1`; `0` → 0). Il velivolo restava però
sempre frenato perché il G91, all'avvio a terra, imposta
`/controls/gear/brake-parking=1` (`set-gear-down-script` in
`G91-R1B-common.xml`) e il sistema `G91-brakes` somma
`sw-handle-brake-extension` alle intensità dei freni; il controllo virtuale
"Freni" scriveva solo brake-left/right e non cancellava il freno di
stazionamento (FG `controls.applyBrakes` lo fa quando
`/sim/controls/brake-cancels-parking-brake` è true, default in `defaults.xml`).
Correzioni:
- `apply_writes` del viewer: freni ruota > 0.5 → aggiunge
  `/controls/gear/brake-parking=0` (come FG, rispetta il flag);
- nuovo controllo virtuale e azione calibratore `parking-brake` (0/1) e
  checkbox **Freno di stazionamento** nella tab Control.
Verifica live: iniziale `brake-parking=1`, `sw-handle-brake-extension≈0.996`;
`brakes=1` → parking 0, brake-left/right 1, FCS 1; `brakes=0` → brake-left/right
0, FCS 0 e handle extension scesa a ~0.09 dopo 2 s (aereo non più frenato).

**Pulsanti bistabili/multistato nel calibratore (C199)** — ogni pulsante del
calibratore ora ha:
- due checkbox: **Bistabile** (toggle 0/1) e **Multistato 0..5** (ciclo 0→…→5→0),
  più il modo momentaneo predefinito premuto-rilasciato;
- selettore **Stato iniziale** 0..5 (default 0);
- pulsante **Test stato (N)**: un clic avanza di uno stato, doppio clic rapido
  riporta allo stato iniziale.
Anche il pulsante fisico, in modalità latched, avanza lo stato a ogni pressione
e due pressioni entro 400 ms tornano allo stato iniziale; le scritture per
`prop:/controls/...` usano il valore 0..5, per brakes/gear usano stato>0 come
on/off. Stato runtime in `Physical.button_state` (non persistito), calibrazione
(mode, initial_state) in `control-profiles.json` (serde default compatibili con
i file esistenti). Comandi `cal button <n> mode|initial|action|step|reset`.
Verificato: X52 button33 multistato init 2 → step 3 → step 4 → reset 2; test
unitario `latched_button_modes_and_double_press_reset`.

**Control: niente wipe durante il riavvio del renderer (C198)** — su `live:false`
la tab non svuota più device virtuale, elenco e calibratore: conserva l'ultimo
snapshot (`ctlLastData` aggiornato solo con `live:true`) e mostra
"renderer non in esecuzione — ultimo stato mostrato"; al ritorno del viewer il
SSE ripristina i dati. Evita che il calibratore sembri sparito quando si
riavvia l'applicazione/F5.

**Trim nei controlli (C197)** — aggiunti `ControlAxis::{ElevatorTrim, AileronTrim, RudderTrim}`
(`/controls/flight/elevator-trim|aileron-trim|rudder-trim`, corsa -1..1):
compaiono nel dispositivo virtuale, nel catalogo azioni del calibratore e nelle
regole `jsbsim/glue.rs` verso JSBSim (`fcs/pitch-trim-cmd-norm`,
`fcs/roll-trim-cmd-norm`, `fcs/yaw-trim-cmd-norm` con segno yaw negato come FG
`SetYawTrimCmd(-rudder_trim)`). La UI ricostruisce gli slider virtuali se cambia
l'elenco degli assi. Verificato live: elevator-trim 0.3 → pitch-trim 0.3,
aileron-trim -0.2 → roll-trim -0.2, rudder-trim 0.25 → yaw-trim -0.25.

**Evidenziazione righe del calibratore per pulsanti e assi (C196)** — nel
calibratore la riga di un pulsante si evidenzia (sfondo arancione + barra
laterale, 2 s) quando il pulsante cambia stato; la riga di un asse si evidenzia
per 2 s quando il valore analogico cambia di almeno il **10% della corsa
completa** (`CTL_AXIS_FLASH_STEP = 0.2` su -1..1), così le vibrazioni/rumore
sotto soglia non accendono nulla. Il flash resta anche se c'è il focus in un
campo del calibratore (prima si saltava l'aggiornamento durante il rebuild) e
viene rinfrescato a ogni nuovo movimento. Verificato con DOM headless: asse
+0.25 → riga `Asse 0` con classe `.flash`, pulsante 5 → riga `Pulsante 5`
`.flash` e cella `premuto`.

**Selezione del calibratore dopo un riavvio (C195)** — se il primo frame SSE
dopo il riavvio del viewer non contiene ancora il joystick (o contiene solo
tastiera/mouse), l'auto-selezione del calibratore cadeva su un dispositivo
builtin e non passava più allo X52 quando compariva: il calibratore sembrava
sparito (riga senza funzioni). Ora l'auto-selezione non è "utente" finché non si
clicca **Calibra** e preferisce sempre il joystick quando compare; una
selezione esplicita resta invece rispettata. Verificato con DOM headless:
frame senza joystick → tastiera, frame successivo con X52 → calibratore X52.

**Feedback pulsanti nella tab Control (C194)** — lo stato dei pulsanti fisici è
mostrato come chip `B0…Bn` nella card del dispositivo (verde = premuto) e la
riga del calibratore si illumina; al cambio di stato (premuto o rilasciato) il
chip/la riga e la card cambiano background per 2 s (`ctlButtonPrev` /
`ctlButtonFlash`, classi `.flash`/`.btn-flash`), così il movimento è visibile
anche se non si guarda il valore numerico. Anche i pulsanti virtuali (carrello,
freni) evidenziano l'etichetta per 2 s. Il tracking è lato browser sul flusso
SSE; nessun traffico extra. Verificato con DOM headless: transizione 0→1→0
mantiene `.flash` per 2 s.

**Interattività Control: SSE push e connessioni persistenti (C193)** — la tab
Control non fa più polling HTTP ogni secondo né ricostruisce il DOM:
- `GET /api/events` (SSE, `fg-launcher/src/events.rs`) tiene una connessione
  TCP **persistente** verso il socket 8095 del viewer e spinge il report
  dispositivi a ~16–20 Hz (`data: {...}\n\n`, `retry: 500`), con
  `{"live":false}` ogni 300 ms se il viewer è spento; EventSource riconnette da
  solo;
- launcher `control.rs`: connessione persistente anche per i comandi
  (`viewer_control`), una latenza misurata di ~17 ms per `POST /api/control`
  contro un nuovo TCP per comando; slider virtuali in throttling continuo
  (33 Hz) invece del debounce che inviava solo al rilascio;
- UI: aggiornamento in-place di dispositivi, valori live, stato cattura e
  celle del calibratore (build solo al cambio di dispositivo/funzioni/azioni),
  niente `innerHTML` completo a ogni frame; i campi in modifica non vengono
  sovrascritti;
- viewer: rimosso il rescan `/proc`/`/dev` da ogni `devices` (hotplug resta nel
  poll ogni 2 s), così il report a 20 Hz non tocca il filesystem.
Payload ~7 KB/frame; `POST /api/control` 17 ms; `check-all` ok.

**Calibratore dispositivi e associazioni tasti (C192)** — nella tab Control
ogni dispositivo rilevato si seleziona con **Calibra** e apre sotto il
calibratore (`#ctl-calibrator`):
- tabella delle funzioni rilevate (assi e pulsanti del dispositivo, es. X52:
  11 assi, 34 pulsanti);
- per ogni asse: valore live, azione scelta dal catalogo FGControls
  (`aileron`, `elevator`, `rudder`, `throttle`, `flaps`, `speedbrake`,
  `brake-left`, `brake-right`), curva `min`/`center`/`max` (range meccanico
  osservato), `deadzone`, `exponent` (expo), `invert`; output bipolare ±1 o
  unipolare 0..1 (`(n+1)/2`, throttle come FG `(1-x)/2`);
- per ogni pulsante: azione `gear-down`, `gear-up`, `brakes`, oppure una
  proprietà `/controls/**` già presente nell'albero (rilevata dal viewer,
  19 nel G91), come `prop:/controls/...` (premuto=1, rilasciato=0);
- cattura min/max live (`calibrate start` / `apply` / `stop`) per costruire il
  range meccanico;
- profili persistiti in `~/.config/fgfs-renderer/control-profiles.json`
  (`fg-sim/src/control/calibration.rs`, serde), caricati all'avvio del viewer;
  comandi socket `cal axis <n> <campo> <valore>`, `cal button <n> <azione>`,
  `calibrate start|apply|stop`; launcher `POST /api/control {"line": ...}`.
Verificato live su X52: lettura calibrazione (deadzone modificata e ripristinata,
file scritto), associazione pulsante, catalogo azioni e 19 proprietà
`/controls/**` esposte.

**Tab Control: dispositivi FGFS in Rust (C191)** — nuova tab **Control** prima
di Debug. Core in `fg-sim/src/control/`:
- `ControlAxis` con gli assi/percorsi FG (`/controls/flight/{aileron,elevator,rudder,flaps,speedbrake}`,
  `/controls/engines/engine/throttle`, `/controls/gear/brake-{left,right}`,
  stessi nomi/segni di `jsbsim/glue.rs`) e `ControlManager` (scritture clampate);
- porta `InputSource` + `Transport` (`local`, `window`, `http`, `udp`, `tcp`):
  il joystick Linux `/dev/input/js*` ha un adapter con thread e parser 8 byte
  `js_event` (mappatura FG a 4 assi: aileron, elevator invertito, throttle,
  rudder; pulsante 0 = freni); tastiera/mouse sono rilevati da
  `/proc/bus/input/devices` come dispositivi della finestra viewer; i futuri
  endpoint UDP/TCP saranno solo nuovi adapter della stessa porta;
- dispositivo virtuale (tab Control): 8 slider + carrello/freni, via
  `POST /api/control` → socket viewer `control`; `GET /api/devices` →
  `devices`; `apply_writes` scrive l'albero e inoltra all'FDM sia il path
  `/controls/**` sia il target FCS (`fcs/*-cmd-norm`, segno rudder come FG).
  Verificato live: aileron 0.35 → `fcs/aileron-cmd-norm=0.35`, rudder 0.25 →
  `fcs/rudder-cmd-norm=-0.25`, throttle 0.4, freni sinistro/destro 1.
  Overview dispositivo in `/api/devices` (virtuale + tastiera/mouse rilevati).
  Hotplug: rescan ogni 2 s e a ogni `devices` (un joystick collegato a viewer
  acceso compare senza riavvio); profili FG letti da
  `$FG_ROOT/Input/Joysticks/**/*.xml` per nome dispositivo
  (`control/profile.rs`): assi `property-scale` (factor/power, es. X52:
  aileron/elevator −1/rudder asse 5) e `controls.throttleAxis()` mappato
  `(1−x)/2` come FG; pulsanti `applyBrakes` e `gearUp/gearDown`. Verificato
  con Saitek X52: `attivo (profilo FG Saitek/X52.xml)`, `js0` letto.
  Non ancora attivi: lettura evdev e listener UDP/TCP (predisposti dalla porta).

**Alpha delle texture nei materiali trasparenti (C190)** — i due dischi del
mirino SFOM 83-A (`Large_disk.001` → `SFOM_83A_Division_140.png`,
`Disk_mobile.001` → `SFOM_83A_Graduate_Disk.png`) hanno numeri/graduazioni nel
canale alpha della texture; lo shader li disegnava con l'alpha del materiale
(1.0) ignorando `texel.a`, quindi l'emissione verde riempiva tutto il quad
(sfondo e numeri) come un disco pieno. Ora, come FG `model_transparent.frag`,
per i mesh `Blend::Alpha` l'alpha finale è `texel.a * material_alpha`
(`ObjectData.p1.w` segnala il caso; pipeline opache invariate). Restano il
floor UV a 0 con UV spento e la scala 1/3 dei dischi SFOM. Verifica: render a
UV attivo, prima disco verde pieno, ora solo le graduazioni verdi sul fondo
trasparente.

**Riemissione verde con UV spento (C189)** — i due regolatori mobili del
collimatore SFOM 83-A (`Large_disk.001`, `Disk_mobile.001`) hanno
`<emission>` (0.045, 0.20, 0.041) moltiplicata per
`sim/G91/re_emit/gauge_phosphorescent_light`; il floor 0.1 dello script
(`re_emit_green_red_gauges.nas`, e in `green_gauge_lights.nas`) li teneva
verdi anche con `light-uv-instrument = 0`. Con `/sim/rendering/fgfs-neo` il
floor non si applica (clamp 0..1): UV spento → `gauge_phosphorescent_light =
0` (emissione 0), UV acceso → comportamento originale; FG normale conserva il
floor. Inoltre i due dischi SFOM avevano comunque una riemissione verde
eccessiva con UV acceso (verificato a `gauge_phosphorescent_light≈0.53`,
emissione 0.20·0.53): nuova proprietà `sim/G91/sfom/phosphorescent-scale`
(default 1.0, **1/3** con fgfs-neo) e fattore dedicato
`re_emit/sfom_disk_phosphorescent` per `Large_disk.001`/`Disk_mobile.001`.
Verifica live: `light-uv-instrument=0`,
`re_emit/sfom_disk_phosphorescent=0`; con UV attivo il fattore scende da
~0.53 a ~0.176. Inoltre il launcher non promuove più
tutte le proprietà dell'albero a override dopo `menu/invoke` e
`dialog/invoke` (lo faceva, e un override stantio su `glass/opacity-scale=1`
riportava il tettuccio opaco); override puliti, vetro di nuovo a 1/3.

**Vetri del G91: opacità 1/3 con fgfs-neo (C188)** — nuova proprietà G91
`sim/G91/glass/opacity-scale` (default 1.0 in `G91_Params.xml`); `Nasal/init.nas`
la porta a `1/3` quando `/sim/rendering/fgfs-neo` è presente (FG normale resta
1.0). I 42 blocchi `<transparency>` statici dei vetri (37 file: tutti i vetri
degli strumenti/indicatori, tettuccio `F_glass_*_tettuccio`, vetro frontale
`F_canopy_ant_blind` / `F_canopY_ant.001`, collimatore, manometri) moltiplicano
l'alpha per quella proprietà; lenti/specchi dinamici (lamp-glass, luci di
posizione/anticollision, beacon) restano invariati. Modifica confinata al G91,
stesso metodo di C184/C187. Verifica live: `glass/opacity-scale = 0.3333`,
nessun errore Nasal nuovo. Nota renderer: `static_alpha` ora restituisce l'alpha
base anche con `<factor-prop>` (prima lo saltava): è ciò che mantiene
`Blend::Alpha` sui vetri quando un `<effect>` successivo (es. riflesso) aveva
impostato Opaque — senza, il tettuccio risultava nuovamente opaco.

**Emissive strumenti/pannelli del G91 inibite con fgfs-neo (C187)** — con
`/sim/rendering/fgfs-neo` le vecchie emissive corrette dall'ambiente restano
spente per la parte rossa/pannelli (`re_emit_green_red_gauges.nas`:
`red_emer_instrument` e `light_red_console` forzati a 0, quindi
`gauge_red_light=0`, `light_red_console=0`, `light/lg_base=0`), per i bottoni
(`button_lights.nas`: `gauge_button_lights/light_emission=0`); **resta invece
attivo il verde/UV fosforescente degli strumenti** (`gauge_phosphorescent_light*`,
`gauge_red_type_*_phosphorescent_light` con i termini UV), perché è quello che
regola la visualizzazione degli strumenti sotto luce UV (correzione richiesta
dal maintainer), e `green_gauge_lights.nas` è tornato invariato. FG normale
(flag assente) resta invariato. Modifica confinata al G91, come C184.
Verifica live: `re_emit/gauge_phosphorescent_light=0.1`,
`gauge_phosphorescent_light_type_b=0.3`, `gauge_red_light=0`,
`light_red_console=0`, `gauge_button_lights/light_emission=0`.

**Luci alari, manopole e intensità 0.35 (C186)** — tre correzioni:
- i `<light>` dei rig `Effects/lights/*.xml` (nav alari, coda, carrelli,
  beacon) ora ricevono la trasformazione del loro `<model><offsets>`:
  prima restavano all'origine della fusoliera, quindi i coni rosso/verde
  partivano dal centro e attraversavano la fusoliera invece che dai winglet
  verso l'esterno (posizioni ora x 1.78, y ∓4.3, z −0.37 m);
- rotellina del mouse sopra una manopola: il viewer chiede **prima** al
  controllo sotto il cursore (pulsanti 3/4, uno scatto) e ricade sullo zoom
  solo se nessuno lo accetta; non serve più CTRL/tasto destro. Il
  trascinamento senza `<drag-direction>` usa l'asse dominante, così anche un
  movimento verticale gira la manopola del pannello laterale;
- valore standard del guadagno luci portato da 0.5 a **0.35**.

**Luci: guadagno e fascio di atterraggio (C185)** — due correzioni:
- `/rendering/scene/*` era calcolato dal `sun_dir` segnaposto di `View::camera`
  (e prima in coordinate ECEF invece che locali): di notte `ambient` restava a
  valori diurni (rosso ~0.56), la formula `pl_emission` del G91 si bloccava a
  0.01 e i gate `landing/taxiing-light/intensity_effect > 0.01` non si
  aprivano mai: **nessun faro esterno veniva caricato**. Ora si usa il sole
  locale di `/ephemeris/sun/local/*`; di notte `ambient` ~0.005,
  `intensity_effect` ~0.96, fari presenti (verificato con render notturno:
  fascio sulla pista).
- intensità delle `<light>`: nuovo parametro
  `/sim/rendering/aircraft-light-gain` (valore standard **0.35**, i dati del
  G91 sono troppo luminosi in HDR), regolabile dal vivo dalla tab Debug (campo
  "Intensità luci" + Applica; `FG_LIGHT_GAIN` resta l'override da environment).
  `lights-check` ok (13 luci, pannello 28.3).

**Identità del motore `fgfs-neo` e luci ambient-gray del G91 (C184)** — il
viewer pubblica prima degli script Nasal `/sim/rendering/fgfs-neo = 1` e
`/sim/rendering/engine = "fgfs-neo"`. Il G91 (`G91-R1B_HD/Nasal/Lights/ambient_light.nas`)
controlla quel flag e, solo quando è presente, azzera i tre dimmer
(`canopy-ambient-light-dimmer`, `wing-ambient-light-dimmer`,
`canopy-ambient-gray-specular-dimmer`): le cinque luci `*ambient-gray*`
(cabina, luna e tre esterne), nate come correzione per il modello non-HDR,
si spengono. FG normale non ha il flag: comportamento invariato. Richiesta
esplicita del maintainer, modifica confinata al G91. Verifica: Debug tab
mostra 10 luci attive (restano le rosse di cabina), `lights-check` ok (13
luci, pannello 33.0).

**Tab Debug: elenco delle luci attive (C183)** — il viewer espone sul canale di
controllo il comando `lights` (JSON con `count`, `declared`, `gain` e, per ogni
luce attiva, nome, tipo, intensità raw/effettiva, espressione e driver del
`<dim-factor>` con valore corrente, canali, attenuazione, cono e posizione);
il launcher lo inoltra su `GET /api/lights` e la nuova tab **Debug** lo mostra
aggiornandosi ogni 1,5 s. Senza viewer risponde `live:false` (nessuna lista
stantia). L'elenco coincide con quello passato al renderer nel frame.

**Cielo: alba, tramonto e luna (C181)** — `ephemeris.rs` aggiunge la luna
(elements + perturbazioni, ~0.3°, fase 0..1 e illuminazione) e corregge il segno
della componente nord (il sole di mezzogiorno appariva a nord invece che a sud).
`shaders/sky.wgsl`: gradiente più netto verso lo zenit, bagliore caldo
concentrato attorno all'azimut del sole fra -10° e +17° di elevazione, disco
solare arrossato vicino all'orizzonte e attenuato dalla foschia (visibilità da
`sky.w`), luna con fase sagomata (crescita/calo), alone, arrossamento e
attenuazione per foschia; `shaders/scene.wgsl` aggiunge la luce lunare fredda di
notte (scalata da `1 - sun`, il giorno resta identico). La posizione della luna
dall'albero (`/ephemeris/moon/local/*` di FG o calcolata da `/sim/time/gmt` e
lat/lon) aggiorna cielo e luce a ogni frame.

**Meteo e foschia (C180)** — la foschia non è più fissa a `1/12000`: segue la
visibilità di FG come `SGUpdateVisitor.hxx` (`densità = -ln(0.01) / V`;
default 55 km ≈ il vecchio aspetto). Il renderer la legge dalle proprietà FG
(`/environment/visibility-m`, `/environment/metar/min-visibility-m`,
`/environment/config/boundary/entry[0]/visibility-m`, oppure
`/environment/metar/data` via `fg-sim/src/weather.rs`) e la aggiorna ogni frame
in finestra; il controllo live (`set` sul socket 8095) ora accetta valori con
spazi, così un METAR intero arriva al viewer. Il launcher ha la tab **Meteo** e
ogni modifica (`POST /api/memory`) viene spinta **subito** al renderer in
esecuzione (`WeatherMemory::push_live`), non solo al prossimo avvio. Anche
l'orario della *Scena* (`/sim/time/gmt`) viaggia live: il launcher lo invia al
socket di controllo, il viewer riconosce il valore esterno, rifà base del
proprio orologio (`clock::base_from_tree`/`publish`) e ricalcola il sole a ogni
frame (`sun::light_from_tree`), quindi cielo, ombre e orologi seguono subito
(prima `--prop /sim/time/gmt` veniva passato solo con l'HUD acceso). modo `default` / `locale`
(visibilità, temperatura, rugiada → proprietà FG) / `metar` (ICAO → scarica da
`tgftp.nws.noaa.gov`, la stessa fonte di FG; 9999/CAVOK/P6SM = ≥10 km trattati
come sereno perché con la nebbia esponenziale a strato singolo 10 km
annebbierebbe la valle; i valori esatti sotto 9999 sono letterali). Il METAR si
scarica anche da solo all'avvio se manca o cambia l'aeroporto. Restano: gli oggetti STG
(edifici/alberi/strade/oggetti aeroporto), il caricamento asincrono (il
ri-centraggio sincrono misurato: ~68 ms di parse+merge in release, più upload
e indice del terreno; le texture in cache non si rileggono), gruppi GPU per
tile, i mip delle texture compresse. Dettagli in `README.md`.

Photoscenary** (repo del manutentore, `github.com/abassign/Photoscenary`, da
convertire in Rust e integrare come modulo) fa più di una interfaccia mappe:
produce il **fotoscenario del terreno**, cioè la qualità di visione del suolo
comparabile a X-Plane. Oggi il programma **non riporta ancora il mondo** (le
montagne, il terreno): quindi non è il momento di integrarlo — prima il decollo,
poi le rotte, poi il terreno.

Conseguenza architetturale da tenere presente *adesso*, mentre si fanno i punti
1-2: il contratto fra noi e Photoscenary va pensato come **dati** (rotte `XML
<flightplan>` di FG, tile/terreno per la scena), non come una UI condivisa —
Photoscenary parla di mappe, noi di scena, e il bus resta l'albero delle
proprietà (ADR 0005).

### Cache: cosa azzerare, e quando

Sei cache nascondono sei classi di regressione. `./scripts/reset-cache.sh`
(elenca cosa c'è; `--all` **sposta** in `/tmp/fg-cache-<data>`, non cancella):

| cache | dimensione tipica | va azzerata quando |
|---|---|---|
| `~/.cache/fg-renderer/jsbsim/` (`*.seed`, `*-classes.json`, `*-unrunnable.txt`) | 92 MB | cambi il livello delle proprietà, la lista `<output>` o i seed. **`*-unrunnable.txt` per primo**: un verdetto negativo in cache nasconde un modello che ora partirebbe |
| `assets/cache/livery/` | 33 MB | tocchi la regia Nasal di livrea/Canvas o i materiali |
| `assets/cache/thumbs/` | 3,7 MB | cambi il browser dei pezzi |
| `~/.fgfs/aircraft-data/*.xml` | 24 KB | provi `--nasal-core`: `fgdata/Nasal/aircraft.nas` **scrive** qui ogni 60 s. Per un test: `FG_HOME=/tmp/fg-home` (nuovo, ora rispettato da `load_core`) |
| `/tmp/fgviewer-test-lowi.obj` | 1,7 MB | cambi il decoder o il tile (test.sh lo rigenera da solo) |
| `scripts/size-baseline.txt` · `scripts/scene-baseline.txt` | — | **non sono cache di dati**: sono ratchet. Si abbassano quando si spezza un file; si alzano di un importo esatto e registrato in ADR |

Regola d'oro per un A/B: **tutte** le cache nello stesso stato
(`./scripts/reset-cache.sh --all`), altrimenti si confrontano due
configurazioni, non due versioni.

## 1. Where JSBSim takes the 1.456 m gear height from (C99)

Measured: the G91 rests with `h-agl = 4.7788 ft` (1.456 m) and that value does
**not** move when the bogey `<z>` is changed (`0`, `-43.1/-44.7`, `-100 in` all
give 4.7788 ft). The visual gear puts the tyres 1.095 m (mains) and 1.135 m
(nose) below the CG.

Workaround in place: the live path aligns the model to the FDM contact (tyres at
0.00 m from `alt - agl`, `contact_offset` ≈ -0.06 m).
The CG edit (209 → 198 in in `Systems/G91-mass-balance.xml`) was a workaround
here but changed the flight model; it was reverted in C248 and the ground start
now parks the CG on the lowest wheel from JSBSim's gear properties.

To do: find where the contact height comes from in `FGLGear`/`FGInitialCondition`
(`Ts2b * (vXYZn - vXYZcg)`, `GetContactPoint`) so the data can describe it and
the workaround can go away.

## 2. Cockpit interaction (C101, C102)

See `docs/interaction.md`. Done: container-XML animation inheritance (136 picks
on the G91), per-file mesh ranges (`sw_south` is five different switches),
picking (unprojected ray, AABB + triangles, nearest hit), FG's selection rule
(first pick on the node path that accepts the button, `<visible>` and
`<condition>` respected), execution (bindings + Nasal runtime), the window's
left click and the FDM command channel.

Done in C103: `<mod-up>`/`<release>`, `<hovered>` with `x`/`y`, `<repeatable>` and
`<interval-sec>`, `<cursor>`, knobs/sliders (click on release, drag with
`drag-scale-px`, dead zone, shift list, wheel), and the FlightGear write path
(`POST /run.cgi`), measured against a live FG (battery switch 0 -> 1, JSBSim
`-pos` follows).

Open:

1. **FG parity check**: a click in FG and the same pixel here should set the same
   property (the node-path depth ordering is approximated by load order);
2. `dialog-show`/`reset` outcomes of a click (a menu binding can ask for a
   dialog; today it is logged);
3. the remaining UI of a cockpit: tooltips (`update-hover`) and the
   `<vncaction>` elements (rare, not implemented).

## 3. Lighting and material leftovers

- `<dim-factor>` of a light whose property is missing evaluates to **1.0**
  (`fg-assets/src/lights.rs`); FG has those properties and the UV/cabin lights are
  off on the ground. Proposed default: 0 (same rule as C76's emission).
- Cockpit ambient: now material ambient (occlusion) + a constant/hemisphere
  term (C206), still not FG's envmap/GTAO ambient (F3).
- The red plastic sub-panel right of the instrument panel renders violet
  (flat 135,69,140). It is a `<material>` question, to be measured mesh by mesh
  with `--probe-objects`.

## 4. Part browser

`--only`/`--only-object` work for a known suspect; with ~2,750 meshes a browser
is needed (JSON index + local page + thumbnails). See `docs/debug-parts.md`.

## 3. Nasal: what the G91 still needs (measured 2026-11-20)

Four script errors remain on load (`Nasal: 22 script eseguiti, 4 errori`):

| where | message | cause |
|---|---|---|
| `tacan_nav_arn_21.nas:12,25` | `getValue` on `nil` | `props.globals.getNode(path, 0)` returns `nil` for a missing node |
| `string.nas:498` (fgdata) | `getBoolValue` on `nil` | the `initial` call of `setlistener` passes `nil` |
| `phi.nas:573` | nil in numeric context | the PHI properties the FDM has not published (see §4) |
| `LEMIR14.nas:223`, `load_modules.nas:142`, `SFOM_83A_01.nas:37`, `tyresmoke.nas:3` | `undefined symbol: DelayTime` / `modules`, `No such member: dump`, `tyresmoke_system` not a hash | fgdata/aircraft helpers the host does not provide yet |

**Fatto 2026-11-20** — le due divergenze non erano quelle che credevamo:

- `getNode("missing", 0)` **non** è un handle nullo: `nasal-props.cxx:37` fa
  `if (!ghost) return naNil();`. La teoria dell'handle era sbagliata, e
  implementarla faceva girare all'infinito il ciclo `while` di `set_livery.nas`
  (che termina su `!= nil`). Il test `a_missing_node_is_nil_not_a_handle` la
  fissa; la regola è in `docs/property-tree.md` §2.b;
- il vero guasto era l'**ordine**: gli script giravano su 954 proprietà, prima
  che l'FDM dichiarasse le sue 1 855. `fg_init.cxx` dice
  "Initialize the Nasal interpreter. Do this last"; ora anche noi. Insieme al
  `setlistener` pubblico (che non creava il nodo per la chiamata `initial`, a
  differenza del gemello `_setlistener`), le callback fallite sono passate da
  **8 a 1**.

### 2026-11-20 (seconda parte): il core Nasal di fgdata

`--nasal-core` (fgdata `props/globals/std/io/debug/modules/geo/view/…`) è
implementato meglio e **misurabile**: 57 listener (vs 32), 2 954 proprietà (vs
2 779), `values`/`stat`/`aircraft` risolti. Le cinque regole di bootstrap
scoperte e applicate sono in `docs/nasal-rust.md` §2.d. Restano, in ordine:

0. **`io.include`: chi possiede i `var` del file incluso** — **risolto per metà,
   con la risposta empirica.** A/B fatto due volte
   (`FG_NASAL_INCLUDE_NS=caller|module`, oggi rimosso): `module` 47 moduli/7
   errori, `caller` 46/8. La diagnostica nuova («No such member: X (hash with N
   members: …)») ha dato la causa esatta: in modalità `caller` la parola
   `string` dentro `io.include` è un hash con **2 membri `parents,new`** — il
   `string` *parziale* che `fgdata/Nasal/std/string.nas:109` definisce
   (`var string = {parents: [String]}`). Cioè: eseguire l'incluso nel namespace
   del chiamante fa atterrare anche un **`string` che ombreggia il modulo C**, e
   `io.include` (`io.nas:69`, `string.normpath`) usa il modulo C. Il default
   resta `module`; la strada per `std.Hash` è quindi far vedere a `io.include`
   il modulo `string` del C esplicitamente (o far sì che `std/string.nas`
   definisca il suo `string` altrove), non cambiare il namespace dell'include;
1. **`caller()` deve dare il namespace del chiamante** — è il vero ostacolo:
   in FG un frame *è* un hash (`lib.c`, `f_caller` → `frame->locals`) e
   `io.nas:78` fa `contains(caller()[0], module)` per non ricaricare un modulo.
   Serve un ADR: frame come vista hash (modello FG, sblocca anche `closure`,
   `debug.local`, `bind`) oppure hash di copia in sola lettura;
2. **`foreach enumeration of non-vector`** in `modules.nas:346` e **`No such
   member: list`** in `view.nas:593`: cascate dello stesso punto (namespace del
   chiamante) più `values()`/`sort` su un `me.data` che non è un vettore;
3. **`non-scalar in string context`**, **`nil used in numeric context`** e
   **`bad argument to props function (_getValue)`** nelle callback
   (`<set-script>` del G91): ora la catena `called from:` dice dove, e vanno
   distinte in "script difettoso" e "valore mancante" con l'oracolo.

Fatti nella seconda passata (2026-11-20): namespace condiviso di `globals`,
riuso dell'hash dei moduli C (`math.round`), `call(f, vettore, me, ns)` come
`lib.c`, `stat`/`readln` globali, via lo stub `aircraft`, `setlistener` su nodo,
`Node._g`, `/sim/fg-root`/`/sim/fg-home`, attribuzione del file negli errori
dentro una funzione, e la rimozione della doppia lista dei nomi builtin.

Quando quei tre sono chiusi, `--nasal-core` diventa il default (criterio: 0
errori del core, G91 a 0 callback fallite) e i menù possono leggere
`/sim/menubar` materializzato da fgdata invece che dal nostro `menu.rs`.

Restano i **4 errori di caricamento**, che sono veri buchi nelle librerie Nasal
di FG, non nell'albero:

**Blocker found while implementing them**: as soon as those callbacks succeed,
the run hangs inside `set_livery.nas:783` → `getActiveData()` → `createCanvas()`
(traced with a per-callback trace: 24 callbacks fired, the last one starts
`set_livery.nas:783`, nothing after). With the current behaviour the same
listener raises earlier and the run finishes, which is why the gap never showed.
So: fix the two, then find what the livery chain waits for — most likely the
canvas emulation answering a property the script polls, or a `while` on a value
the host never sets.

Until then the G91 keeps its animation tree with 4 script errors, and the
stand-alone FDM cannot start from its scripts (§4).

**Confirmed again 2026-11-20**: the verdict is cached per model path
(`~/.cache/fg-renderer/jsbsim/<aircraft>-<fdm_port>-<hash>-unrunnable.txt`, dated
11:00), so `--jsbsim` refuses the G91 without even launching JSBSim. The headless
gate `--fdm-seconds` now runs the **real** link and loop (the same code path as
the window, `fgviewer/src/probe.rs`), so as soon as this section is fixed that
command is the check to run.

## 4. Stand-alone FDM and the cockpit: the switches need JSBSim

The cockpit is not a local state machine: a `<pick>` writes a **command**
(`…/sw-pneu-elect-set`) and JSBSim's systems compute both the effect and the
**position** the knob is drawn at (`…/sw-pneu-elect-position`). Verified today
through the viewer's control socket (`--api-port`):

```
get  fdm/jsbsim/systems/gauges/pneumatic/AAU-37A/sw-pneu-elect-set   -> 0
run  property-toggle property=<the same path>                        -> ok
get  …/sw-pneu-elect-set                                             -> 1
get  …/sw-pneu-elect-position                                        -> (nothing: no FDM)
```

So the click path is fine and the tree does change; what is missing is the
physics. Without it a switch writes a property nobody reads, and the knob of the
animation keeps its position — a cockpit that looks broken. `interact::Runner`
now says that once per session instead of staying silent.

### 2026-11-20: the blocker was ours, and the FDM now runs

Measured by splitting JSBSim's three error families over every cached log
(`~/.cache/fg-renderer/jsbsim/*/jsbsim.log`), then checking each name against the
aircraft's own XML:

| family | count | meaning |
|---|---|---|
| `No node found for …` | 77 | the property is resolved **and does not exist** |
| `The property … does not exist` | 2 | `FGPropertyValue::GetValue()` (`/instrumentation/tacan/in-range`, `/sim/G91/accessories/standIlluminators/intensity`) |
| `No property by the name … has been defined` | 75 | **our `<output>` list** asked for it |

Of the 77, **58 appear nowhere** in `G91-R1B-JSBSim.xml` or its `Systems/*.xml`:
they are nodes the aircraft's *scripts* create (`props.globals.initNode` in
`Nasal/load_modules.nas`, the PHI/autopilot/gauges namespaces) — paths we had
collected from the animations and from `nasal_fdm_reads` and then asked JSBSim to
stream. JSBSim validates `<output>` **while loading the model**, before any
`--property` seed exists, so one such name aborted the whole FDM; the seed loop
then chased a property the model never wanted. Eight more
(`propulsion/engine[1..4]/n1|n2`) are our `engine_count` over-request: the G91 has
one turbine and four **JATO rockets**, which have no spool.

First fix, 2026-11-20: `fg_sim::jsbsim::keep_declared` filtered the list against
`declared_properties` before it became an `<output>` (the G91 then started on the
first try: `517 properties asked; 382 are declared; 362 props on 5513`).

### 2026-11-20 (later): that filter was too wide, and it stopped the engine start

`keep_declared` answers "does the **model XML** declare it?", which is not "does
JSBSim have it". JSBSim also **computes** properties the aircraft never declares,
and the G91's start machine reads them:

```
engine_starter.nas:700  Runtime error: nil used in numeric context   (the timer callback)
   reads fdm/jsbsim/propulsion/engine[0]/n1|n2, missing from the tree
```

Measured with a throwaway JSBSim run (same model, ports shifted, the candidates
injected into one `<output>`): `propulsion/engine[0]/n1|n2`, `gear/wow`,
`position/h-sl-ft`, `inertia/weight-lbs`, `fcs/pitch-deg` **are** FDM properties
and are **not** declared; `propulsion/engine[1..4]/n1` (the JATO rockets) do not
exist. The same run showed the other half of the story: an `<output>` name JSBSim
cannot resolve is **not** fatal — it prints `No property by the name … has been
defined. This property will not be logged` and drops the column (`FGNetFDM`/`FGPropertyValue` reads are the fatal
ones), and `fg_sim::jsbsim::stream::align_labels` (JS-04) already realigns what
arrives by label.

Fix (C158): the only paths kept out of the `<output>` list are the nodes the
aircraft's **scripts create themselves** (`props.globals.initNode("fdm/jsbsim/…")`,
184 of them on the G91) plus `/gui/…`. Everything else is asked of the FDM and
JSBSim drops what it does not have; the seed loop ignores the names we asked to
stream (`without_our_outputs`), so it stops learning its own requests.

```
FDM: 516 properties asked (57 of them created by the scripts)
FDM: 1 CSV stream(s), fastest 256 Hz: 432 props on 5513
```

Two fragments of Nasal concatenation (`"systems/gauges/PHI/convergency/route-" ~ i`,
`"…/radio/com1/chann/data["`) had to be rejected by the scanner: JSBSim parses an
`<output>` name with its own node-path reader and **throws** on an unterminated
index — `FATAL ERROR: JSBSim terminated with an unknown exception` at load, which
is how this was found.

Result, measured on the G91 at LOWI (2026-11-20), the aircraft's own start
procedure driven from its dialog (`Dialogs/G91-Engine.xml` → *Engine auto start*,
`/api/dialog/invoke` on the live viewer):

| t | `autostart-message` | n1 | n2 | thrust |
|---|---|---|---|---|
| 0 s | `#2 -> set electric primary panel` | 0 | 0 | 0 |
| 30 s | `#9 -> push ignition` | 6.1 | — | — |
| 55 s | `#11 -> stop fuel booster` | 40 | 45 | 178 lb |

The engine *runs*: the phases walk from 0 to 12 with the timer (0.1 s) the
aircraft arms from its own `setlistener`. It stopped there because phase 12 waits
for the inverters (`inv-primary/V`, `inv-secondary/V` > 100), which is how the
next two bugs came out.

### 2026-11-20 (third pass): the commands on a published node were dropped

Phase 12 closes two switches (`bus[2]/primary-inverter/sw`,
`bus[1]/secondary-inverter/sw`) with `setprop("/fdm/jsbsim/…")`. Those paths
**are declared by the model**, so the FDM streams them as telemetry — and the
Nasal→FDM bridge skipped exactly the paths the FDM publishes ("it would be a
rimbalzo"). The write went nowhere, the stream immediately put back `0`, and the
inverter voltage could not move.

Fix (C159): the bridge asks which paths the aircraft's scripts **write**
(`fdm_paths::nasal_fdm_written`, 272 on the G91) and lets those through even when
they are published (`forwarded_writes`); the rimbalzo rule stays for everything
else.

With that, the switch reached JSBSim — and the voltage *still* stayed 0, because
of a second, worse bug: `nasal_fdm_reads` scanned the bare `fdm/jsbsim/` literal,
so it collected reads **and** commands, and then truncated the list at **256**.
The tail was cut, and `systems/electric/inv-primary/V` was in the tail: the value
the procedure was waiting for was never streamed. Now the scan takes
`getprop("fdm/jsbsim/…")` and `getNode("fdm/jsbsim/…")` only (512 each), and the
commands are a separate list — 429 properties measured, against 362 before.

The stale rate-class cache hid it for one run (`covers()` compares the *whole*
list, so a changed list re-learns; the old cache had exactly the same length).

Result (same procedure, same place, 2026-11-20):

```
 35s  #11 -> set left starter panel          n1 40
 40s  #12 -> set electric - secondary        invP 76.5  ->  invS 28.2
 45s  #13 -> set electric - secondary        invP 111.8 ->  invS 107.9
 50s  #135 -> Close the canopy
 60s  #15 -> waiting for canopy closed
 65s  #100 -> terminate the start procedure
```

End state, read from the live tree: `autostart-activate = 0`,
`autostart-activate-stop = 1`, `autostart-status-is-ok = 1` (the aircraft's own
check: n1/n2 ≥ 0.38), canopy `position = 0` (closed), engine at n1 40 / n2 45 and
178 lb of thrust. **The engine start now runs end to end.**

### 2026-11-20 (fourth pass): a `setprop` is one event, and the camera port is gone

Two leftovers, both in the Nasal engine rather than in the aircraft.

**1. `/engines/engine[i]/*` was never written.** FG's glue copies the engine state
onto that group after every step (`FGJSBsim::Run()`) — the aircraft reads it
*there*. Our mirror only wrote the FDM's own `/engines/…` node (the workaround
for absolute paths inside a model, JS-05) and never the tree, so the group stayed
empty and the ORPHEUS spool-up table and the engine gauges read `nil`. Now one
value does both (`jsbsim::mirror::engine_mirror_value`, one scaling for both
sides): `/engines/engine[0]/n1 = 40`, `n2 = 45`, `thrust_lb = 177.712`,
`fuel-flow_pph = 607.5` (0.1688 pps × 3600), same numbers as
`/fdm/jsbsim/propulsion/engine[0]/…`.

**2. A write made by a timer never woke a listener** (C160). That is why the G91's
own camera automation (`Nasal/AB-camera/ab-camera.nas`) stood still: the
engine-start timer writes `…/to/set-position`, the script has a `setlistener` on
it, and the notification was thrown away. The cause was the command bookkeeping:
`take_written`/`discard_pending_changes` drained the tree's change queue to build
the list of commands for the FDM, and the change — which is also the listener's
event — was gone before `tick` could queue it. In FG a `setprop` is **one** event:
the value is a command *and* the listeners fire.

Fix: `FgNasalHost::notify` keeps the changes that were already recorded as
commands and hands them to the next `tick`. Test:
`a_write_from_a_timer_wakes_the_listener`.

With that, `fgviewer/src/ab_camera.rs` — a Rust port of that script, ~470 lines
plus its own state machine — was **deleted**: it was a per-aircraft shortcut that
*also* starved the script (it consumed `to/set-position` first, so the Nasal
listener never saw a request and every `cameraPlay` tick failed on
`start_wait_time`). The aircraft's own script now drives the camera, exactly as
in FG:

| t | `to/status` | `field-of-view` | `autostart-message` |
|---|---|---|---|
| 0 s | 3 | 24.26 | `#7 -> set throttle` |
| 20 s | 3 | 38.3 | `#10 -> set electric` |
| 45 s | 3 | 56.5 | `#13 -> Close the canopy` |
| 55 s | 3 | 93.0 | `#15 -> waiting for canopy closed` |
| 60 s | 0 | 93.0 | `#100 -> terminate the start procedure` |

The renderer only reads `/sim/current-view/{field-of-view,heading-offset-deg,
pitch-offset-deg,x,y,z-offset-m}`, which is FG's own view contract
(`fg_assets::views::view_adjust`).

### 2026-11-20 (fifth pass): the four `nil` callbacks, one by one (C161)

With the engine starting, the log still had four warnings, all the same shape:
`Runtime error: nil used in numeric context` in an aircraft callback. None of
them was one bug — each was a place where FG hands the script a value we did not.

| script | what it read | why it was `nil` |
|---|---|---|
| `Nasal/Ambient/ambient_data.nas` | `orientation/heading-deg`, `…/pitch-deg` | FG publishes its own state group (`/orientation/*`, `/position/*`, `/velocities/*`) after every step; a stand-alone JSBSim only sends the state packet, so the group existed for the **FG transport only** (`NetFdm::props`) |
| `Nasal/Gauges/accelerometer.nas` | `…/accelerometer/max` | `initNode` did not set a value on a node that **existed without one**; FG's `props.nas` does (`if(prop.getType() != "NONE") …`) |
| `Models/…/PHI/phi.nas` | `systems/autopilot/gui/phi-heading-button-on-off` | the model **declares** it, but `/gui/` declarations were skipped (C152's rule) so it did not exist before the *initial* listeners |
| `Models/…/StandIlluminator.nas` | `geo.elevation()` → `geodinfo()` | `geodinfo` is an FG **global** (`NasalPositioned.cxx`); we did not register it |

Fixes:

1. `SimState::fg_props` (fg-sim): the state, with FG's names, published by the
   loop on every state packet — the FG half of `FGJSBsim::Run()`. `SCRIPT_ROOTS`
   now carries `/orientation`, `/position`, `/velocities`, `/accelerations`.
2. `FgNasalHost`'s `Node.initNode` follows `props.nas`: a typeless existing node
   takes the value, `force` clears first, the default is 0.
3. `declarations::fg_state` seeds the same group **before** the aircraft's scripts
   (the order of `fg_init.cxx`, the same reason as C157). `accelerometer.nas` does
   `setprop(max, getprop("accelerations/pilot-gdamped"))` on its first listener
   run: with `nil` that is `clearValue()` — the node was *erased* right after
   `initNode` had created it.
4. `declared_properties` no longer skips `…/gui/…`: every declaration is numeric
   (`declared_property` returns `f64`), a script's **string** state is never
   declared, so C152's coercion cannot happen — and the model's own flags are
   read at load. The stream filter dropped its `/gui/` blanket rule for the same
   reason (the script's copy still wins in the overlay).
5. `geodinfo` is a registered global; with no terrain query behind the Nasal host
   it answers **nil**, which is FG's own answer before the tile is loaded
   (`get_elevation_m` false). Open: a terrain **port** to answer for real — the
   only caller we ship (`StandIlluminator.addAIObject`) takes its nil branch and
   therefore creates no AI object, which we do not render anyway.

Measured after the five fixes (same run, G91 at LOWI): the engine start completes
(`#100 -> terminate the start procedure`), `/engines/engine[0]/n1 = 40`,
`thrust_lb = 177.712`, `/orientation/heading-deg = 79.999`,
`sim/G91/gauge/accelerometer/max = 1`; the log has **one** warning left,
`StandIlluminator.nas:395: non-scalar in string context (nil)`, from the
`me.pathId ~ "…"` of an illuminator object whose `init` never ran — next item.

### 2026-11-20 (sixth pass): the cockpit's `<condition>`s compared wrong (C165)

Symptom: after the other fixes, whole instrument groups of the central console
were **not loaded** — the J8 among them, and its neighbours. The gates are in the
aircraft's data, one per group:

```xml
<condition><equals>
  <property>sim/G91/liveries/active/advanced_gauges</property>
  <value>0</value>
</equals></condition>
```

`advanced_gauges` is an **int** (the model declares it `type="int"`, and since
C163 a write keeps the node's type), `<value>0</value>` parses as a **float**, and
our `eval` compared the two typed values with Rust's `PartialEq`:
`Int(0) != Float(0.0)`. Both variants of every group were therefore false and the
parts were never loaded — "the instruments are missing", not "hidden".

Fix: `anim::compare` follows SimGear's `doComparison` (`condition.cxx:302`) — the
**property's type** decides and the `<value>` is converted to it (bool → bool,
int → int, float → float, string → string; a missing property is false). Test:
`a_condition_compares_like_simgear_not_like_rust_equality`, on the cockpit's own
XML fragment.

Measured: with the livery back at the aircraft's default (`id = 1`, "PAN R1",
`advanced_gauges = 0`) the J8 and the plain instrument groups load; with
`id = 5` ("Silver R1B", `advanced_gauges = 1`) the advanced ones do. The livery
choice lives in the launcher's property cache: `POST /api/prop/clear` **only with
a `path`** — `{"all": true}` wipes the operator's overrides too (it did).

### What the pilot assistant needs, in order (C164, measured)

The G91's pilot assistant is loaded **on demand** by the aircraft's own module
loader, so the chain has four doors before it can fly anything:

```
menu → sim/G91/menu/command → menu.nas → gui.Dialog.new(G91-Pilot-Assistant.xml)
  → "Set active/idle" (nasal binding: `eval` on the control socket)
    → sim/G91/nasal/modules/set-active-autopilot = 1
      → load_modules.nas (1 s timer) → modules.Module.load()
        → io.load_nasal   (done 2026-11-20: seventh pass below)
          → pilot_assistant.nas (take-off needs on-ground > 0, landing needs navdata)
```

`docs/nasal-api.md` holds the inventory: what FG's Nasal API offers (C++ bindings
+ the fgdata library), what we implement, what is vendored, and what is missing
with the cost of each gap. The rule from here on: the list comes from FG's own
sources, and it is implemented as a **batch with a test each** — not one binding
per log line.

No learning-loop round was needed (the 312 defaults were enough). What remains
for the G91 to *fly* is not data but a bridge: the scripts write their commands
into `/fdm/jsbsim/**` **in our tree**, and the child process has its own — today
only cockpit clicks cross (`Command::Set`). See §5.

Two ways forward, and they are exclusive until §3 is done:

1. **FlightGear's own JSBSim** (`--fg` with FG running): the aircraft behaves
   exactly as in FG, because *that* is FG. Start it from the launcher; the
   renderer reads the state through the property mirror and `POST /run.cgi`.
   Two things the launcher has to get right, both fixed: the aircraft's own
   `Aircraft/<folder>/…` paths are resolved by FG against **fgdata**, so an
   aircraft kept outside it is linked in as `$FG_ROOT/Aircraft/<folder>` — the
   folder name its data uses (`G91-R1B_HD`, even when the folder on disk is
   `G91-R1B_HD-backup`); and `--aircraft-dir` cannot replace that link, because
   with it FG loads the set file and then resolves `Aircraft/…` into a folder
   that does not exist (`Cannot open file Aircraft/G91-R1B_HD/Nasal/fgcamera/…`,
   FG exits ~3 s later).
2. **Finish §3** (the remaining Nasal gaps — nav database, `geodinfo` — and the
   livery/canvas hang): the aircraft's scripts then *run*, and the FDM already
   runs — what is left is §5. The module loader itself is done (seventh pass
   below): the pilot assistant is compiled in and engages.

### 2026-11-20 (seventh pass): the pilot assistant loads, and the three doors behind `io.load_nasal` (C164)

Symptom, as reported: the G91's Pilot Assistant menu opens, the button
"Set active/idle" is pressed, and nothing happens — the status text next to it
stays **"not operative"** forever, so the autostart behind it never runs.

"not operative" is **not** a disabled button: it is the text
`load_modules.nas` puts in `fdm/jsbsim/systems/autopilot/gui/engage-pilot-assistant-msg`
(`props.globals.initNode(…, "not operative", "STRING")`) and nothing ever
overwrites it, because `pilot_assistant.nas` — the file that does, once its timer
runs — is never compiled in. The chain needed four doors and had three:

```
button → set-active-autopilot = 1 → load_modules.nas (1 s timer)
       → modules.Module.load() → io.load_nasal   (missing: C164)
```

`io.load_nasal` is now implemented, and behind it three more things were
missing — found by driving the chain in a test, one measurement each:

| gap | how it shows | fix |
|---|---|---|
| `io.load_nasal` | `modules.Module.load()` called `nil` | `nasal_io.rs`, executed by the interpreter (`host_bridge.rs`): the return value is FG's `!size(err)`, so it can only be decided *after* running the file |
| `io.is_directory("/…/Nasal/autopilot")` = 0 | `Module.setFilePath` kept the default path (`$FG_ROOT/Nasal/modules/`) and the file was never found | `resolve` accepted only **files**: it now accepts any existing path (FG's `resolvepath`) |
| `/sim/aircraft-dir` = `nil` | `load_modules.nas` died on `nil ~ "/Nasal/autopilot"` ("non-scalar in string context") **before** `io.load_nasal` | `NasalRuntime::with_set_file` publishes it (FG sets it before Nasal); the launcher's dialog runtime had it nowhere |
| `undefined symbol: std` | `pilot_assistant.nas` line 81: `std.Vector.new([])` | `std.nas` + `Nasal/std/{hash,string,Vector}.nas` vendored (`assets/nasal/`), and `io.include` now runs **in the including scope** — otherwise the included `var`s went nowhere and `std.Vector` did not exist |

Measured on the real aircraft (`NasalRuntime` + the G91's own scripts, no FG):

```
startup: 23 script, 3 errori (tyresmoke/props.dump, DelayTime, aircraft: unrelated)
click "Set active/idle" → pump(0.1 × 40):
  pilot_assistant.nas load module
  load_modules.nas load module [pilot_assistant.nas]
  pilot_assistan.nas pilot_assistant_engage: is operative
  sim/G91/nasal/modules/active-autopilot      = 1
  …/engage-pilot-assistant-trigger            = 0  (consumed)
  …/engage-pilot-assistant                    = 1
  globals.pilot_assistant                     = hash
```

The message stays `not operative` **only in that bare runtime**: its last
statement adds `heading-control + altitude-active + speed-control`, and those
three nodes are declared by the aircraft's `Systems/G91-autopilot.xml` — they
exist in the FDM tree, which the windowed run mirrors into the script tree. A
runtime without the FDM mirror hits `nil used in numeric context` there (the
same class as C161), not a missing binding.

What is still open is not data a script needs from us:

- the landing half of the assistant needs `airportinfo`/`findAirportsWithinRange`
  and a real `geodinfo` (`docs/nasal-api.md`), its own ADR-sized port;
- the take-off half needs the FDM to be running, i.e. `--jsbsim` (§5) — the
  sequence itself is the pilot's job in FG too;
- with `--nasal-core`, `std` is now real too, and `view.nas` gets further than
  before: on a 2 MiB test-thread stack it overflows (4 MiB is enough), which is
  the pre-existing "engine-side properties" item below (`/sim/view/*`,
  `controls.nas`, `hdr.nas`), not the module loader.

### 2026-11-20 (eighth pass): the take-off starts the engine, and the two things that kept it inactive (C167)

Symptom, after the module loader worked: the assistant engages ("is partialy
active"), the **Take off** button does nothing — the status text stays
`Take off inactive`. Driven on the live viewer (windowed, JSBSim, control socket
`--api-port`):

```
eval <the "Set active/idle" script>        → msg = "is partialy active"
run property-assign …/take-off-activate=1  → take-off-status = "Take off inactive"
                                             pilot-ass-status-id = -1
```

Two unrelated causes, each measured by its log line:

**1. `/sim/speed-up` was missing** (C167). `pilot_assistant.nas:746` does
`speed_up = getprop("/sim/speed-up")`, and line 2714 is
`delta_time = (timeStep / timeStepDivisor) * speed_up`. FG publishes it at
startup (`src/Main/options.cxx`: `fgSetDouble("/sim/speed-up", 1.0)`); we did
not. So the assistant's timer worked exactly **once** — that one tick is what
set "is partialy active" — and on the next tick it raised `nil used in numeric
context` *before* `pilot_assistantTimer.restart(...)`. A `singleShot` timer that
is not re-armed in its callback is **dead**: the whole control loop stopped,
which is why nothing after "Set active" had any effect. Fix:
`NasalRuntime::with_set_file` publishes `/sim/speed-up = 1.0`, next to
`/sim/aircraft-dir` and `/sim/aircraft` (FG's environment, set before Nasal).
Test: `with_set_file_publishes_the_aircraft_dir_before_the_scripts`.

**2. the aircraft's camera script was still skipped** (C167).
`assets/overlay/skip-scripts.txt` skipped `G91-R1B_HD|Nasal/AB-camera/ab-camera.nas`
because `fgviewer/src/ab_camera.rs` replaced it — but that port was **deleted**
in the fourth pass (it starved the script), and the rule stayed behind. With the
script off, `sim/current-view/ab-camera/to/status` does not exist, and the engine
starter's fast procedure is a camera handshake:

```nasal
if (cameraStatus == 0 and phaseIsActive == 0) { …set-position…; phaseIsActive = 1; }
```

`nil == 0` is false, so the procedure stood at `#1 -> start fast procedure`
forever and the engine never spooled. Fix: the rule is gone (the file now says so
and why). Test: `the_aircraft_camera_script_is_loaded_not_skipped`.

Measured after both, same live setup, ~8 s per row:

| t | take-off-status | pilot-ass-status-id | autostart-message | N1 / N2 |
|---|---|---|---|---|
| 8 s | Search airport | 10 | `#2 -> set throttle – Ignition push starter` | ~0 |
| 16 s | Search airport | 10 | `#4 -> setup operative electric system and lights` | 5.2 / 13.9 |
| 24 s | Search airport | 10 | `#0 -> procedure terminate` | 13.6 / 32.0 |
| 40 s | Search airport | 10 | `#0 -> procedure terminate` | **40 / 45** |

So the **autostart runs and the engines are running**; `ab-camera` moves the view
to FG's contract (`field-of-view 93`, `to/status 3 → 0`) and the sequence ends
normally.

**Still open — and it is not a bug in the loader:** the procedure stays at
`pilot_ass_status_id = 10` ("Search airport"), because phase 10.0 selects the
runway from the nav database:

```nasal
var apt_id = getprop("sim/airport/closest-airport-id");
if (airplane != nil and apt_id != nil) {
    var airport = airportinfo(apt_id);      // ← missing binding
    apt_coord.set_latlon(airport.lat, airport.lon);
    …
}
```

`airportinfo`/`findAirportsWithinRange`/`navdb.*` are the documented navdata gap
(`docs/nasal-api.md`), and `/sim/airport/closest-airport-id` is FG's environment
(`positioninit.cxx` + `Environment/environment_mgr.cxx`: the nearest airport).
Without them the assistant can start the engine but cannot taxi, line up or
rotate: the take-off half needs the navdata port (its own ADR — apt.dat parser +
`FGAirport`-shaped adapter, not a script rewrite). The landing half needs the same
port plus a real `geodinfo`.

### 2026-11-20 (ninth pass): *Avvia* said "needs build" for ever (C168)

After the fix above, restarting the launcher and pressing *Avvia* produced a
build and nothing else, ten times in a row:

```
POST /api/run → {"needs_build":true,"ok":false,
                 "source":"sorgenti più recenti del binario: …/nasal_modules_tests.rs"}
$ cargo build --release → Finished in 0.07s   (niente da rilinkare)
```

The staleness check counted **every** `.rs` under the crates, including a
**test-only** module (`nasal_modules_tests.rs`, new in the eighth pass). `cargo
build` had nothing to relink, so the `fgviewer` binary kept its old mtime, stayed
older than a file it does not contain, and every *Avvia* answered `needs_build`
again. Two things were wrong, and both are fixed in
`fg-launcher::stale_source`:

- test-only files are ignored (`*_tests.rs`, `tests/`/`benches/`/`examples/`) —
  they are other cargo targets, not input of the binary;
- the data **embedded** with `include_str!` is counted (`assets/nasal`,
  `assets/overlay`, `.nas`/`.txt`): editing a vendored library or a skip rule
  changes the binary exactly like a `.rs` does — and that gap was there before
  (the eighth pass's `skip-scripts.txt` fix would not have triggered a rebuild).

Test: `a_test_file_does_not_make_the_renderer_stale` (own temp folder: the
existing staleness test uses `fg-launcher-stale-{pid}`, and two tests of one
process share the pid). Recorded as A12 in ADR 0004.

### 2026-11-20 (tenth pass): the assistant's loop is alive; three API gaps were killing *other* timers (C169)

Question from the maintainer, after the autostart worked: *"it starts the engine
and then nothing happens — is there still a Nasal problem?"* Measured on the live
viewer (`--jsbsim`, `RUST_LOG=fg_assets=debug`, control socket), the assistant
after the Take off press:

```
take-off-status = "Search airport"   pilot-ass-status-id = 10 → stays
N1/N2 = 40/45 (engine running)       ab-camera to/status = 3 → 0
```

So the loop is alive and correct: `pilot_ass_status_id` is written every tick, no
callback fails from `pilot_assistant.nas`. It is **parked at its first navigation
step** — phase 10.0 selects the runway from the nav database:

```nasal
var apt_id = getprop("sim/airport/closest-airport-id");   // nil: FG publishes it
if (airplane != nil and apt_id != nil) { airportinfo(apt_id) … }
```

`sim/airport` does not exist in the tree at all, and `airportinfo` is an
**undefined symbol** (FG's `NasalPositioned.cxx`). That is the nav-data port, not
a Nasal bug.

While checking, three real API gaps turned up, each killing a different aircraft
mechanism every second (startup callback errors went **5 → 2**, and both
survivors are navdata-class):

| gap | symptom | fix |
|---|---|---|
| `geodtocart` / `carttogeod` (there was `geodinfo` only) | `pilot_impact_control.nas` → `geo.nas:105` (`Coord._cupdate`) → `undefined symbol: geodtocart`, every tick | new mechanism file `fg-assets/src/nasal_positioned.rs`: SimGear's WGS84 ↔ ECEF, degrees/metres, with a round-trip test on LOWI |
| `props.Node.removeAllChildren` | `radio_ptr175.nas`: "funzione Nasal non legata" (`_removeAllChildren` existed, the camelCase member did not) | the arm, as `f_removeAllChildren` (`nasal-props.cxx`) |
| `props.Node.addChild` ignored `min_index`/`append` | `radio_ptr175.nas` builds a 22-row list with `list.addChild("data")` and then indexes `list[1]` → **one** node, "vector index 1 out of bounds" | the arm now uses the same `_addChild` helper as fgdata's `props.nas` (next free index, `append`) |

Tests: `wgs84_cart_and_geod_round_trip`, `geo_coord_to_cart_is_geodtocart`,
`remove_all_children_keeps_the_node_and_drops_the_children`,
`add_child_appends_an_index_instead_of_reusing_the_name`.

The two remaining startup warnings are both navdata: `pilot_radio_assistant.nas`
(`/instrumentation/nav/radials/selected-deg` and the station data FG computes) and
`StandIlluminator.nas` (terrain, `geodinfo` = nil).

**Next, and it is one thing:** the nav-data port (`apt.dat` → `airportinfo`,
`findAirportsWithinRange`, `/sim/airport/closest-airport-id`). It unblocks the
take-off *and* the landing, and it is an ADR-sized port (apt.dat parser +
FG-shaped adapter + the gzip it comes in), as `docs/nasal-api.md` already says.

### 2026-11-20 (eleventh pass): the navigation database, and the take-off leaves "Search airport" (C169, ADR 0007)

Asked by the maintainer: navdata "immediately", in Rust, loaded and refreshed in
the background, with the last-load date in the property tree.

`crates/fg-assets/src/navdata.rs` is that port (ADR 0007): it reads **FG's own**
`$FG_ROOT/Airports/apt.dat.gz` (row codes 1/16/17/10/100/101, with FG's rules:
position = mean of the runway ends, airports without runways dropped, first
definition of an identifier wins), keeps the units the Nasal ghosts expose
(elevation and runway length/width in metres), and loads it on a **background
thread** — a frame never waits. It re-reads when the file changes and at the
latest after a week. The host publishes what it knows, writing only on change:

```
/sim/airport/closest-airport-id             FG's property the aircraft reads
/sim/navdata/last-load-date 2026-11-21      ours (declared in the module header)
/sim/navdata/last-load-unix / airports / runways / source / loading / error
/sim/navdata/closest-airport-distance-nm
```

Measured on the real database (26 MB gzip → 27 563 airports, 127 825 runways):

```
navdata: 27563 aeroporti, 127825 piste da …/Airports/apt.dat.gz (451 ms)
/sim/airport/closest-airport-id=LOWI
```

And the G91's take-off, same live setup as the passes above:

| t | take-off-status | status-id | N1/N2 |
|---|---|---|---|
| 10 s | `Swich on [LOWI\|08] Motor and electric starting (10.10)` | 10.1 | 0 / 0 |
| 30 s | idem | 10.1 | 22 / — |
| 40 s | `Swich on [LOWI\|08] Motor acc. N2:  45 (10.20)` | 10.2 | **40 / 45** |

Two things were fixed to get there, both **Nasal-semantics** bugs the port
exposed:

- `airports["LOWI"].runways["26"]` was `nil`: `Key::from_value` turned the
  *string* `"26"` into the number 26, but hashes built by the host use string
  keys, so `keys()` gave back what could not be looked up. A numeric-looking key
  is now **canonical on both sides** (`Key::canonical`, applied in
  `Hash::{get,set,remove}`): `"26"` is the number 26, `"08"` stays the *name*
  `08` (a runway with a leading zero). This also keeps `h[1] == h["1"]`.
- `apt.dat` is not UTF-8 (names come in whatever encoding was submitted): read
  as bytes and decoded lossily, like FG reads bytes.

**Still open, and it is not navdata**: phase 10.2 waits for `engine[0]/n2 > 85`
and `cockpit-jet-temperature-display-C > 680`, i.e. the throttle the G91's own
JSBSim systems derive from `speed-throttle-imposed` (we set 0.97; measured
`fcs/throttle-cmd-norm = 0`, EGT 655 °C, N2 45). That is the `--jsbsim` bridge
again (§5), not a binding: the scripts and the database are doing their job.

### 2026-11-20 (twelfth pass): FG's controls→FCS glue, and two bugs the measurement found (C169)

Point A of the list: the take-off stops at phase 10.2 because the throttle never
opens. Measured in the live viewer, `speed-throttle-imposed = 0.97` (the script)
and `fcs/throttle-cmd-norm = 0` (the engine), N2 = 45 for ever.

**Why**: in FlightGear the aircraft's JSBSim model and the application share
**one** property tree (`JSBSim.cxx`: `FGPropertyManager(globals->get_props())`),
so `Systems/G91-autopilot.xml` writes `/controls/engines/engine/throttle` — the
node `FGControls` keeps tied — and FG's `copyFromControls` hands it to the FCS
(`FCS->SetThrottleCmd(i, controls->get_throttle(i))`). Our FDM is a child
process: those nodes do not exist, the write has nowhere to go, and nobody
copies anything into the FCS.

**Done** (new mechanism `fg-sim/src/jsbsim/glue.rs`, JS-09 in the ledger,
ADR 0004 A15):

- FG's table, same names and signs (`RULES`; the rudder is negated like FG does),
  plus `glue::sources()`;
- the sources travel in the CSV stream (`fgviewer/src/fdm_paths.rs`);
- `Glue::apply` sends a `Set` only when the value changes (measured: one command
  per change, not one per frame);
- the nodes are **declared first** in the copied model
  (`<system file="renderer-glue"/>`, `root.rs`), so they exist before the
  aircraft's systems load — like `FGControls` in FG. Without it JSBSim logs
  `No node found for controls/engines/engine/throttle` and drops the column.

**Two bugs found on the way, both real, both fixed**:

1. **a cache that hides a missing stream** (C169): the rate split was cached with
   `requested` = 484 and levels that summed to **459** — 25 paths were asked for
   and streamed **never**, `covers()` compared only the request list, so the
   cache was accepted for ever. `classes_with` now gives every requested path a
   level (unknown → the fastest) and `covers()` checks the levels too.
   Test: `a_requested_path_without_samples_still_gets_a_level`.
2. **`--property` is not a seed**: FG's JSBSim wrapper applies `--property=` only
   to names containing `simulation` (`JSBSim.cpp`), so the 500 "defaults" the
   viewer passes are inert. Recorded on `Config::seed`; nodes the model needs are
   declared instead.

**Still open (the last link of A)**: with the nodes declared, the autopilot's own
unnamed switch
(`<switch><output>/controls/engines/engine/throttle</output>`, G91-autopilot.xml
2464-2470) still does not land in the node the stream publishes: measured
`speed-pid-output-throttle-lag = 0.958` (the value the switch must write) and
`controls/engines/engine/throttle = 0` (the node we stream), while a `set` on
that node does appear in the stream (so the stream's node is writable and unique
for both spellings, `engine` and `engine[0]`). JSBSim's load log prints
`OUTPUT: throttle` + `OUTPUT: fcs` for that switch, i.e. the explicit output plus
the implicit one every unnamed component gets. Next step: check whether the CSV
`<LABELS>` line carries that column at all (`align_labels` falls back to position
when a label is unknown, JS-04) — that decides between "wrong node" and "wrong
column".

Points B (navaids/fixes/airways + nav radio) and C (the `nasal_host.rs` split)
are **not started**.

### 2026-11-20 (thirteenth pass): the nav database holds navaids, fixes and airways; S3 takes `math` out (C170)

Point B of the list, in the shape the route work will need.

**Data**: `navdata_navaids.rs` reads the three files FG loads next to `apt.dat`,
with its row codes and units — `Navaids/nav.dat` (VOR/NDB/ILS/LOC/GS/markers/
DME, **both** the 810 and the 1100 layouts, ADF frequencies ×100 like FG),
`Navaids/fix.dat` (`lat lon ident`), `Navaids/awy.dat` (one edge per line:
`from lat lon to lat lon type base-fl top-fl name`). The `apt.dat` parser moved to
`navdata_apt.rs` so the store stays a readable size.

Measured on the install (`fgdata` of 2024, loaded **in background**):

```
navdata: 27563 aeroporti / 127825 piste, 26771 radioassistenze,
         119720 waypoint, 70291 segmenti di airway (562 ms)
/sim/navdata/navaids=26771  /sim/navdata/fixes=119720  /sim/navdata/airways=70291
```

**API** (for the aircraft's Nasal now, for the route module next): `NavData`
gives `navaid`, `navaids_named`, `navaids_within`, `nearest_navaid`,
`fixes_named`, `fixes_within`, `airway(name)` and `airways_through(ident)` —
the graph a flight plan walks — plus `airports`/`nearest`/`within_range` from
before. Nasal gets FG's own names: `navinfo([id | type | lat, lon])` (a
**vector**, like FG), `findNavaidsWithinRange([lat, lon,] nm [, type])`,
`findNavaidsByID(id [, type])`, `findFixesByID(id)`.

Verified live against the real data: `navinfo("KTI")` → 1 station, `type=ndb`,
`freq=41300` kHz (the file says 413: ADF ×100); `findFixesByID("KTI")` → 0 (there
is no KTI *fix* there, only the NDB — the fixture in the tests is not the world);
`findNavaidsWithinRange(20, "vor")` → 0 (the nearest VOR, EUR, is 29 nm away);
`navinfo("ndb")` → 20 (the list is capped).

**Point C, first step**: the `math` module (`mathlib.c`) moved to
`nasal_math.rs` — `nasal_host.rs` **2 860 → 2 766**, baseline lowered by the same
amount (the ratchet only shrinks) — with its own test
(`the_math_module_follows_the_c_library`: degrees, `round = floor(x+0.5)`, bare
`abs`/`ln` as globals, missing argument = 0). The FG-API tests (WGS84, the
`props.Node` members, `math`) moved to `nasal_api_tests.rs` when
`nasal_host_tests.rs` crossed 700 lines.

**Still open** (the S3 queue, in the ADR's order): **events** (`setlistener`,
`settimer`, `maketimer`, `Timer.*` + the notify queue, ~330 lines), **props/
Node** (~450), **canvas** (~160), dialogs and misc. And the last link of A
(the aircraft's `<switch><output>` not reaching the streamed node).

### 2026-11-20 (fourteenth pass): **the G91 takes off** — and the reason it did not was a path spelling (C169)

Closing the last link of A. The symptom was a value present on both sides and
never joined: `speed-pid-output-throttle-lag = 0.87` (computed by the aircraft's
own system) and `controls/engines/engine/throttle = 0` (the node we published),
while a `set` on that node did reach the stream.

The measurement that broke it open was a **probe system** (30 lines) in the
copied model with two identical `<switch>` blocks, one writing `probe/value` and
one writing `/probe/value`, both listed in a CSV output:

```
Time, /fdm/jsbsim/controls/probe/a, /controls/probe/a, /fdm/jsbsim/probe/b
0,    0,                            0.6,               0.7
```

**JSBSim's property manager has a root prefix**: a *relative* name resolves under
`/fdm/jsbsim/`, a name with a **leading `/`** under the real root. In FlightGear
the real root **is** FG's tree, and that is exactly how an aircraft's `<system>`
reaches FG's own nodes: `Systems/G91-autopilot.xml` writes
`/controls/engines/engine/throttle` — `FGControls`' node — and FG's
`copyFromControls` hands it to the FCS. We had been asking the FDM for the
*relative* spelling, which is a different node (`/fdm/jsbsim/controls/…`) that
nothing writes.

**Fix** (`fg-sim/src/jsbsim/glue.rs`, `docs/adr/0004` A17): the glue's sources
keep the leading slash — the spelling the aircraft writes — the stream publishes
them **as they are** (`native_path` already kept a leading `/`, so they land in
our tree as FG's own `/controls/…`, `/engines/…`), and `Glue::apply` copies them
into the FCS inputs. The declaration system (`renderer-glue.xml`, JS-09) declares
the same spelling, so the nodes exist before JSBSim resolves its outputs.

Measured, live (`--jsbsim`, windowed, `--reclassify`, the launcher's preset):

| t | take-off-status | status | throttle node | fcs cmd | N2 | vc |
|---|---|---|---|---|---|---|
| 10 s | Swich on [LOWI\|08] Motor and electric starting | 10.1 | — | 0 | 0 % | — |
| 40 s | Swich on [LOWI\|08] Motor acc. N2: 48 | 10.2 | — | 0 | 48 % | — |
| 50 s | Swich on [LOWI\|08] Motor acc. N2: 93 | 10.2 | — | 0 | **93 %** | — |
| 60 s | Leave airport [LOWI\|08] Motor acc. N2: 94 (10.30) | **10.3** | — | 0 | 100 % | **161 kt** |
| 80 s | Leave airport (10.30) | 10.3 | — | 0 | 94 % | **217 kt** |
| 100 s | — | 10.3 | — | — | — | 227 kt, lat 47.2606 → 47.2655 |
| 120 s | Take off inactive (**procedure completed**) | -1 | — | — | — | **AGL 192 m** |
| 145 s | — | -1 | — | — | — | **AGL 466 m** |
| 170 s | — | -1 | — | — | — | **AGL **761 m** |

The acceptance criterion written in "Che cosa viene prima" (`vcas > 30 kt` within
20 s of *Take off*, `10.3` and `10.5`) is met with a wide margin: the aircraft
rolls, rotates and climbs. The diagnostic test that measures the chain
(`fg-sim/tests/g91_throttle_glue.rs`, `#[ignore]`d: it starts a real JSBSim) now
reports

```
/controls/engines/engine/throttle = 0.8714   (the aircraft's switch writes it)
/fdm/jsbsim/fcs/throttle-cmd-norm = 0.8713   (our glue copies it)
```

**Two things the measurement corrected** in earlier notes:

1. `--property=` **is** effective in this FG build: upstream's first loop applies
   it only to names containing `simulation`, but `new/flightgear` carries a
   local patch (`JSBSim.cpp:442-457`, "2026-11 (new/renderer): create the node if
   it does not exist yet") that applies all of them. The seed list the viewer
   passes is real work, not documentation.
2. A thin seed makes JSBSim **throw** while setting its outputs up
   (`FGPropertyValue::GetValue() The property … does not exist` → reported as
   "unknown exception"), because FGNetFDM's output block reads ~100 properties.

Still open, and it is the next item in the decided order: the **route navigator**
(`FlightPlan` + `via` + `/autopilot/route-manager/*`), then Photoscenary.

### 2026-11-21 (fifteenth pass): the route navigator — the horizontal route and the vertical profile (R1+R3, A18)

The item the maintainer put second in the decided order, started where it can be
verified: the **data and the geometry**, not the UI.

**Two crates, because the route is not an asset.** `fg-navdata` (new, deps: none)
now holds the navigation database that was inside `fg-assets`
(`lib.rs` 637, `apt.rs` 154, `navaids.rs` 254, `airways.rs` 257,
`positioned.rs` 211); `fg-assets` keeps working through
`pub use fg_navdata as navdata`, and `scripts/check-layers.sh` has the new row.
Two things were added to it because a route needs them:

- **`airways.rs`**: `AirwayChain`, the linearisation of `awy.dat`'s edges into
  ordered chains with FG's `0` discontinuity marker, ported from
  `NavDataCache::airwayWaypts` line for line (nodes are identified by identifier
  **and** position, like a `PositionedID`), with `via(from, to)` following
  `Airway::via`/`canVia` — forward or reversed, refusing to cross a
  discontinuity, `from == to` giving that one point;
- **`positioned.rs`**: `FGPositioned::findClosestWithIdent` — airports, NDB, VOR
  and fixes (and *not* ILS/LOC/GS/DME/markers, as in FG), nearest to the
  vicinity, plus `AIRPORT/RUNWAY`;
- `awy.dat`'s name field is `A1-B2` for two airways: every part is indexed now
  (`index_airways`), and `AirwaySegment` keeps the `level` (1 low, 2 high) that
  decides which network a `via` belongs to.

**`fg-route`** (deps: `fg-navdata`, `fg-props`; no wgpu, no scene) is the port
itself, one file per mechanism, each with its contract header:

| file | FG source | what |
|---|---|---|
| `leg.rs` (240) | `FlightPlan::Leg` | a waypoint + its own altitude/speed restriction + cached course/distance |
| `plan.rs` (493) | `FlightPlan.cxx` | legs, insert/delete/clear, sequencing, `rebuildLegData`, vicinity, total distance |
| `plan_header.rs` (349) | same | identity, ICAO header, cruise, departure/destination/runway/SID/STAR/approach **names**, alternate |
| `plan_icao.rs` (113) | `parseICAORouteString` | `DCT`, `AIRWAY EXIT` (expanded), lat/lon tokens, `SID`/`STAR` reported |
| `path.rs` (240) | `routePath.cxx` | leg course/distance, distance between indices, `computeVNAVAltitudeFt` |
| `performance.rs` (442) | `AircraftPerformance.cxx` | the aircraft's brackets, climb/descent distance & time, CAS→Mach→GS, standard atmosphere, turn radius |
| `parse.rs` (325) | `route.cxx` | `KTI`, `LOWI/08`, `KTI/045/12`, `VIA-UL1/DELTA`, `11.33,47.25`, `@FL150`; `via` expansion |
| `waypoint.rs` (369) | `waypoint.cxx` | the element kinds, FG's `WPT_*` bits, restriction storage with its unit |
| `xml.rs` (627) | `saveToProperties`/`loadVersion2XMLRoute` | `<flightplan>` v2, FG's field names, both file layouts |
| `manager.rs` (469) | `Autopilot/route_mgr.cxx` | the `/autopilot/route-manager/*` mirror, the `@CLEAR`/`@INSERT` language, the per-frame guidance (`wp[0]`, `wp[1]`, `wp-last`, `ete`) |
| `restrictions.rs` (159) | `route.cxx` | `RouteRestriction`/`RouteUnits` conversions |
| `names.rs` (50) | — | the property/XML names, with the FG file they come from (ADR 0004 §6) |
| `compat/vnav_recursion.rs` (39) | — | RT-01: FG's VNAV recursion cannot leave the last bracket, so a long leg hangs it; we clamp at the profile's ceiling |

**Measured, not asserted.** `cargo test -p fg-route`: 17 tests — the legs of
`DCT ABESO DCT BAVIS UL1 DELTA` come out `ABESO, BAVIS, CEDAR, DELTA` (the `via`
expanded, no duplicate of the point it starts from), leg 0 has distance 0 and
course 0, the XML round trip preserves ident, flags, `airway` and the *unit* of
an altitude restriction (`FL150` stays a flight level), `@INSERT1:` inserts at
index 1 and `@DELETE2` removes the third entry, the mirror writes FG's
`-9999.9` sentinel, and the guidance publishes `wp[0]`/`wp[1]`/`wp-last` with an
`ete` that follows the ground speed. `performance.rs` pins FG's default tables
(A/B/C/D-E) value for value and the ISA conversions (Mach 1 = 661 kt at sea
level, 576 kt at FL350).

**R2, closed in the same session (`turn.rs` 325 + `turn_waypoint.rs` 547).** The
turn geometry is now FG's: `WayptData`'s three passes (`initPass0`, `initPass1`,
`computeLegCourse` → `computeTurn`), the fly-by half-angle split, the fly-over
compensation turn when the next course is constrained, the sharp-turn fallback
above `maxFlyByTurnAngle`, the runway cases (course from the runway heading, the
*past* leg measured from `FGRunway::end()`, always fly-over), the radius from the
profile at altitude 0 (FG's `FIXME`), and `computeDistanceForIndex` with the arcs
inside the leg. `pointAlongRoute` now follows the arcs
(`positionForDistanceFrom` + `pointAlongExitPath`/`EntryPath`). Measured: a
straight-ish 14° turn lands within 0.1 nm of the chord (FG's number, arcs and cut
corner nearly cancelling), while a 90° turn is **shorter** than the chord and
shorter still for a faster aircraft — the test pins that (`a_leg_measures_its_turn_arcs_like_flightgear`,
`a_fly_by_turn_is_flown_before_the_waypoint`). FG gives the *first* waypoint the
course of the leg after it, so leg 0 has distance 0 and a real course: also
pinned. `fg-route` is now 19 tests.

**LNAV, first half (same day, `gps.rs` 246 + `window.rs` +15).** The built-in GPS
in **LEG mode** is now there: leg course published as FG does
(`getLegMagCourse`), the active waypoint's position/distance/bearing,
`to-flag`/`from-flag` from `LegCtl`'s **overflight cone** (0.02 nm / 1.0 nm / 90°,
FG's own defaults), and **sequencing** (`doSequence`: next leg; at the end
`FlightPlan::finish` and out of LEG). The viewer enters LEG when the route
becomes active and publishes the whole subtree every frame. Measured live:
`mode=leg`, `desired-course-deg=81.02` for LOWI/08, `wp[1]/id=08`,
`distance-nm=2898.9` from the parked position, `to-flag=1`. Same session, the **cross-track half**: `course-deviation-deg`,
`course-error-nm` (perpendicular offset), `cdi-deflection` (`getCDIDeflection`,
linear mode, `cdi-max-deflection-nm` 3.0 → navradio -10…+10), `bearing-mag-deg`
and `wp/leg-*`, with FG's exact node names (`GPS::bind`) — and a wrong spelling
fixed on the way (`true-bearing-deg` → FG's `bearing-true-deg`). Still missing for
a full LNAV: the **fly-by** turn guidance (turn center/radius, entry/exit
guidance of `LegCtl`) and OBS/Direct-To.

**R4 (procedures), deferred with a reason.** `Airports/*/Procedures/*.xml` does
not exist in the fgdata installed here (2024: only `apt.dat.gz`), so a port of
`procedure.cxx` (473 lines: SID stored **reversed**, runway transitions,
`commonRoute`, `routeFromVectors`) could only be verified against a fixture, and
the delegate half (`registerFlightPlanDelegate` + the `flightplan` ghost for
`Nasal/route_manager.nas`) would still be missing. Before starting it: decide
whether to update fgdata (procedures are data we must *read*, not invent), and
note that the geometry they need — `hdgToAlt`, fly-by/fly-over, VNAV — is now in
place.

**What is deliberately not in this pass**, and is the next work:

1. ~~dynamic legs~~ — **`hdgToAlt` placed** in the same session: `computeDynamicPosition`
   runs in the geometry pass right after the leg course (FG's order), takes the
   VNAV altitude of the leg before it, the distance from
   `AircraftPerformance::distanceNmBetween` and the magnetic heading (no WMM yet:
   heading = true course), and puts the point there. The VNAV walk moved into
   `turn::vnav_altitude_ft` so the geometry pass and `RoutePath` share one
   implementation. Measured: runway 11 of LOWW (600 ft) → *fly heading 090 until
   12 000 ft* lands 53.9 nm east, which is the profile's own
   `distance_nm_between(600, 12000)`. `radialIntercept`/`dmeIntercept`/`vectors`
   stay declared as unsupported;
2. **the fgdata delegate** (R4): `registerFlightPlanDelegate`,
   `createWPFrom`, and the SID/STAR/approach leg building of
   `Nasal/route_manager.nas` — the plan already carries the names, and the
   delegate is what turns them into legs (never Rust code per aircraft);
3. ~~the wiring (R5)~~ — **done in the same session**: `fgviewer --flight-plan`
   (FG's own option) and `--activate-route`, the nav database shared with the
   Nasal host and awaited with `Store::wait_ready`, `App::pump_route` in the
   window (the `input` node acted on when it changes, the mirror written only
   when the plan changes, guidance and target altitude every frame), and
   `Guidance::from_tree` for the ground speed (FG's, then JSBSim's, then the
   north/east components, then CAS). Measured on the real 2024 fgdata, headless:
   `LOWI/08 → KTI@15000 → SBG → LOWW/11`, 4 legs, **252.4 nm**, and the legs
   appear in `--save-props` under `/autopilot/route-manager/route/wp[n]` with
   `altitude-ft`, flight level, `leg-distance-nm` and `distance-along-route-nm`.
   **Plus the launcher panel (A20)**: a *Rotta* card (textarea in FG's own token
   language, Aggiungi / Attiva / Avanti / Pulisci, table of the legs polled every
   2 s), `GET /api/route` (live plan or `{live:false}`) and `POST /api/route`.
   The tokens go to the viewer as one hex batch (`route <hex>`), expanded token by
   token in the frame loop: a property keeps only its last value, so a line
   protocol cannot carry "one change per waypoint". Measured live: windowed viewer
   on `--api-port 8095`, batch `LOWI/08 KTI@FL150 SBG LOWW/11` → `num=4`,
   `wp[1] altitude-ft=15000`, `@ACTIVATE` → `current-wp=0`, `wp[0]/dist` from the
   parked position; the launcher's `/api/route` returns the same legs, `POST
   {"action":"clear"}` empties it, `POST {"route": …}` rebuilds it.

## 5. Script writes must reach the FDM (`--jsbsim` mode)

Measured 2026-11-20: the G91's start-up sequence is *its own Nasal* writing
`/fdm/jsbsim/propulsion/engine[0]/set-running`, the switch nodes and the
pilot-assistant values. The bridge that forwards them already existed in
`fgviewer/src/window.rs`; what was missing was an FDM that started at all (§4).

**Done 2026-11-20** — the bridge is now a first-class command of the port:

- `fg_sim::live::Command::Script(Vec<(String, f64)>)`: one batch per frame, so a
  start-up sequence is one log line in the app and none in the link (before, each
  value was a `Set` and printed `FDM set … (cockpit click)`);
- the app drops strings and the values the FDM itself publishes (`scene.fdm_outputs`),
  so nothing is echoed back;
- the link forwards them without click bookkeeping (no sample-and-hold, no
  optimistic value: the FDM publishes the outcome).

Verified in a windowed run (the only mode where the scripts run):

```
FDM: 4 CSV stream(s), fastest 256 Hz: 2 props on 5513, 16 on 5517, 236 on 5518, 108 on 5522
Nasal → FDM: 3 comandi (systems/autopilot/gui/phi-heading…)
```

`grep -c 'cockpit click'` = 0, `grep -ci 'unknown property'` = 0: the paths are
real model properties and the log is clean. The rate split cached by the previous
run is in use (4 streams, from the 362 measured properties).

**Still open** — the *sequence* itself. Flipping the switches is the pilot's job
in FG too, so a headless gate needs the sequence driven: either a scripted
`--pick-at` loop on the battery/generator/starter, or the launcher's panel
(`--api-port` + `POST /api/exec`). Acceptance, once driven:

```
--jsbsim --window (or the launcher) -> battery, generator, starter, throttle
vcas > 30 kt within 20 s, and each switch's `…-position` follows the click
```

Note that `--fdm-seconds` cannot be that gate: the probe runs the physics only,
no Nasal, so on the G91 it will always read `vcas = 0`.

### 2026-11-21 (sixteenth pass): the HUD — speed and altitude on screen (A22)

Reported by the maintainer during a take-off: *"I don't see the speed
information, and maybe not the altitude either"*. Three measurements, in this
order, turned the report into work.

**1. The cockpit's instruments: one works, one cannot.** The panel loads and
renders; `Kollsman AVU-8-B` is placed unconditionally in the aircraft's
`Cockpit.xml` and its needle (`arrow center A`) **does** rotate — A/B with
`/fdm/jsbsim/systems/gauges/pneumatic/AVU-8-B/CAS-to-gauge-deg` at 0 and 200
gives two different matrices — and that value is computed by the aircraft's own
`Systems/AVU-8-B.xml` from `/instrumentation/airspeed-indicator/indicated-speed-kt`,
which `instruments.rs` publishes from `/velocities/vc-kts` and which is one of the
model's `referenced_paths`, so it travels to the FDM. The **altimeter** is dead
data: `Models/Parts/Cockpit/Gauges/Altimeter/Altimeter.xml` rotates `needle100`,
`needle1000`, `needle10000`, and `altimeter.ac` contains no such object (its
meshes are `hand01a/hand02a/hand03a`, used only by `material`/`noshadow`).
Measured: `--dump-anim needle` prints no mesh, and
`/instrumentation/altimeter/indicated-altitude-ft` from 1918 to 12000 ft changes
**0 pixels**. The old `Kollsman_ME4` — the one that read `indicated-speed-kt` and
`pressure-alt-ft` directly — is **commented out** in `Cockpit.xml` ("Old
anemometer version"). The model is not ours to edit, and FG would show the same
needle frozen.

**2. There was nothing else to read.** No 2D overlay existed: in the external or
chase camera (the launcher's default) a pilot has no numbers at all, and FG's own
answer to that is the **HUD** — `$FG_ROOT/Huds/*.xml`, `/sim/hud/path`,
`/sim/hud/visibility[n]`, `--enable-hud` (`src/Main/options.cxx`).

**3. So the HUD is now a mechanism, not a per-aircraft shortcut.** The data half
(`fgviewer/src/hud.rs` 629 + `hud/cond.rs` 152) reads FG's files: `<import>` with
offsets (up to 8 levels), `<label>` with `<format>`/`<input><property>`/`<factor>`
and `<condition>` (SimGear's subset: `property`, `equals`, `greater-than[-equals]`,
`less-than`, `and`, `or`, `not`; a missing property is false), and prints FG's
`sprintf` subset. The drawing half (`fg-render/src/hud.rs` 470 + `hud/font.rs` +
`shaders/hud.wgsl`) is a separate pass over the tone-mapped frame in FG's 640x480
plane (centre origin, `y` up), scaled by `min(w/640, h/480)` and centred, with a
generated 8x10 ASCII bitmap font because the project takes no font dependency.
Not implemented, counted and logged at load: `tape`, `gauge`, `dial`, `ladder`,
`enable3d`, `blinking`, `box`, `pointer-*`, `input/damp`. Reference:
`docs/hud.md`.

Measured (G91 at LOWI, `--view 0`, 1663x1274, headless):
`--enable-hud --prop /sim/hud/path=Huds/developer.xml` → 46 labels, **369 glyph
quads**, **0.6 ms** for the pass, and the PNG shows `Airspeed 112 Kts`,
`Altitude 3300 ft`, `Elevation 0 ft`, `Heading 80.0 Deg`. The HUD is outside the
scene budget: the offscreen bench draws it once, on the saved frame, and logs it
on its own line. The launcher has the switch and the file list (`/api/state`
returns `hud_files` from `$FG_ROOT/Huds/*.xml`), remembered in the memory file.

Consequence for the take-off: the numbers are there in **every** camera, and the
pilot no longer depends on an altimeter that the aircraft's own data leaves
frozen.

**Second slice, same pass: the moving scales.** `<tape>` and `<gauge>` are FG's
"instrument scale" (`Docs/README.hud` §2.2.2/§2.2.4) — the box whose numbers
scroll past a fixed pointer — so they are one mechanism (`fgviewer/src/hud/scale.rs`,
418 lines) with the input channel beside them (`hud/input.rs`: `factor`, `offset`,
`min`, `max` and **`damp`**, FG's `EWMA_lowpass` with `coeff = 1 - 1/10^damp`,
stepped once per frame; the average starts at zero, as FG's `HudInputChannel`
does, so a damped tape ramps up). `fgviewer/src/hud.rs` became the loader + the
item list + the per-item filter memory (629 → 491), and `Huds/developer.xml`'s
labels moved to `hud/label.rs`, `sprintf` to `hud/format.rs`.

Measured with FG's own files on the G91 at LOWI (`--view 0`, 1663x1274):

| `Huds/…` | items | quads | what you see |
|---|---|---|---|
| `developer.xml` | 57 | 486 | `Airspeed 112 Kts`, `Altitude 3300 ft`, `Heading 80.0 Deg` |
| `f16.xml` | 9 + 2 tapes | 31 | KIAS tape `14`/`15` around the pointer, altitude tape |
| `default.xml` | 40 | 176 | KIAS `120…160` with the pointer on 140, VS `-100…100`, AMSL `3200…3400` on 3300 |

Two things the data itself does not settle, written in `docs/hud.md` instead of
guessed: the `tick-*`/`cap-*` flags (read as "this edge of the box") and
`<major-divisions>` (read as a value step: right for every `<tape>`, which leaves
`Huds/Sets/controls.xml`'s `<gauge>` items with a pointer and no ticks). Both need
FG's `src/HUD/xmlhud.cxx`, which is **not** in the FlightGear tree this project
reads from — only `README.hud` describes the format. Next, if the maintainer wants
it: the pitch ladder (`<ladder>`, the only item of `default.xml` still missing
next to `turn-bank-indicator` and `runway`).

**Third slice, same pass: the pitch ladder.** `<ladder>` (`fgviewer/src/hud/ladder.rs`,
299 lines) is now drawn: rungs every `<divisions>` degrees at
`<compression-factor>` px per degree, `(pitch - angle) * compression` from the
centre of its box, rotated by `+roll` (in a right bank the horizon's right end
rises), split by `<screen-hole>` with the angle at the inner ends,
`<display-span>` bounding the rungs, and the aircraft's own references
(`enable-fuselage-ref-line`, `enable-target-spot` as a 7 px box,
`enable-zenith`/`enable-nadir`). The primitive it needed is
`fg_render::hud::Hud::line` (a rotated quad: `Quad` gained `corners`, 575 → 612
lines), which the scales will use too.

Measured on the G91 at LOWI (`default.xml`, 1663x1274, `pitch=8`, `roll=20`):
41 items, **190 quads**, and the image shows the 0° and +10° rungs tilted by the
bank angle with `10` at their inner ends — with `compression 11` and a 180 px box
only ±8° fit, which is the aircraft's own data.

Still not drawn, and counted in the log: `<dial>`, `<turn-bank-indicator>`,
`<runway>`, `<aiming-reticle>` and the ladder's `enable-*` options that need data
this port does not compute (`velocity-vector`, `drift-marker`, `alpha-bracket`,
`energy-marker`, `climb-dive-marker`, `glide-slope-marker`, `energy-worm`,
`waypoint-marker`, `hat`). `<type>climb-dive</type>` is drawn as a pitch ladder
and says so in the file's contract: FG's flight-path ladder needs the alpha
channel, which none of the HUD files here enables.

### 2026-11-21 (seventeenth pass): the panel "mixing" while taxiing is the TAA history (C97, second class)

Reported by the maintainer: *"the engraved panels, 1-2 tenths of a millimetre
under the panel, blend into the background — it is obvious while taxiing"*.

**1. The geometry, measured instead of assumed.** `cockpit.ac` has no textures
for this: the engraving is real geometry, in objects paired by name. Distance of
each `… text (Meshed)` surface from the plane of its base panel: `black 1`
**0.583 mm**, `black 2` 0.546, `red` 0.551, `lateral_left/right` 2.550 — so the
critical separation is ~0.55 mm, not 0.2 mm.

**2. The depth class is ruled out by measurement.** `./scripts/precision-check.sh`
on the current build: **5 pixels (0.001%)**; `--no-shadows` is pixel-identical on
that view. At taxiing distances the `f32` step is 0.031 mm at 500 m and 0.122 mm
at 1 km, i.e. 18x and 4.5x below the separation.

**3. So it had to be the other class: the temporal accumulation.** `taa.wgsl`
samples the history at the same UV (no reprojection), and variance clipping
cannot see the problem — the 3x3 window of the current frame already contains
both layers, so the stale history passes the clamp and is averaged in. A still
render can never show it, which is why the previous diagnosis stopped here.

**4. Measured, then fixed, on a new bench.** `fgviewer --move-per-frame dx,dy,dz`
advances the camera between accumulated frames and ends exactly on the requested
pose, so a `--frames 1` shot and a moving one differ only by the history. G91
cockpit at LOWI, 1200x800, 13 frames, 0.02 m/frame (= 1.2 m/s at 60 fps), pixels
>20 levels away from the sharp shot: **4.159% → 0.754% → 0.000%**. The drop to
zero took a second measurement: with the history dropped the sub-pixel jitter has
nothing to average it, so every frame is offset by a random ±0.5 px and the
engraving *shimmers* — measured as two runs ending on the same pose in 13 and in
14 frames, **1.456% of the pixels apart**. Gating the jitter with the history
took that to **0.000%**: in motion the render is now pixel-identical to a sharp
shot. The gate is `TAA_MOTION_GATE_PX` (1 px of displacement of the geometry 1 m
ahead, measured from the previous un-jittered `view_proj`). Regression:
`./scripts/taa-motion-check.sh` (both numbers). Details:
`docs/world-precision.md` §9, ADR 0004 A23.

**Open, both measured and neither a today-problem:**

- **Moving geometry with a still camera** (needles, rotors, spinning drums) still
  goes through an unreprojected history; the gate only looks at the camera.
- **Proper reprojection** (depth + previous `view_proj` → history UV) would keep
  the AA while moving. Not done: the gate already removes the visible defect.
- **The live shift is frozen at the first pose** (`window.rs`,
  `scene.shift.get_or_insert_with`): the table above says the *depth* class comes
  back on its own beyond ~1 km of taxiing. Recentre the shift when the pose
  drifts past a threshold (512 m leaves 18x of margin); the camera,
  `view.center`, `aircraft_model` and the draw groups are already recomputed
  from `shift` every frame, so the change is local.

### 2026-11-22 (eighteenth pass): the white slabs are emissive lamps, and the glow is ours (C171)

Reported as *"a solid grey panel that invades the cabin from inside, it forms
with the engine running and vibrates"*.

**1. What it is.** The G91's oil/fuel low-pressure lamps
(`Models/Parts/Cockpit/Switchs_Lights/lg_low_oil_pressure.xml` and
`lg_low_fuel_pressure.xml`, both included from
`Frontal_pannel_switchs_lights.xml`) are solid geometry with
`<emission><red>2.0</red>...<factor-prop>fdm/jsbsim/systems/engine/oil-low-pressure-lg`
— **twice white**, driven by exactly the properties that are set with the engine
running. Measured A/B on the cockpit view (1200x800): with the two properties at
1, 190 pixels become hard flat white/red; at the camera zoom of the report the
same two lamps cover ~2% of the frame. That is the "solid panel".

**2. Why it is flat.** In FG the halo comes from an `<effect>`
(`Effects/procedural-light`) applied to `procedural_light.ac`, which is a **2 m x
2 m quad**; the effect is additive, without depth write, with a radial falloff.
OSG has no HDR stage that could bleed an emissive value into its neighbourhood,
so the quad *is* the glow. Copying it would import the workaround, and the quad
is (correctly) skipped by the loader's `Effects/` filter.

**3. So the missing piece was ours, not FG's.** `crates/fg-render/src/bloom.rs`
(new) + `shaders/bloom.wgsl` (new): a bright pass at threshold 1.0, a 5-level
pyramid (2x2 box down, additive 3x3 tent up), and `hdr + 0.35 * pyramid` before
the tone mapper, which now reads `Bloom::composite()`. Nothing per-aircraft, and
the *lights themselves* keep coming from the model data
(`fg-assets/src/lights.rs`, our light list).

Measured (`scripts/bloom-check.sh`, A/B with `FG_NO_BLOOM=1`): halo around the
lamps **+2.91%** mean luminance (threshold 2%), **0.000%** of the pixels outside
the lamp area changed by more than 20 levels (threshold 0.05%), and the pass
costs nothing measurable (17.0 ms with, 17.2 ms without, 1663x1274, `--frames 10`).
The whole scene is untouched: only the emissive bleeds.

**Open, and both are F3 work, not bugs:**

- The glow is a *look*, not a physical model: no exposure adaptation yet
  (`tonemap.wgsl` uses a constant), so a night scene will want a threshold tied
  to the adapted luminance.
- Lights are still 8 per frame (`MAX_LIGHTS`); clustered forward+ is what the
  plan asks for (`docs/renderer-2026.md` §5.2) and will land with F3.

### 2026-11-22 (nineteenth pass): the "grey plane" is the cockpit tub, and two fidelity bugs on its path

Reported: *"the white comes on as soon as the 28 V bus warning goes out, so it
must be some illuminator"*. Correct: it is the **tub** (`Models/Parts/Canopy/
bath.xml`, the "vasca": `Plane.004`, `Plane.014`, `Plane.020`, `PANEL`,
`Screew`, …; `Plane.004` alone covers **33.5%** of the cockpit view,
1.24x1.18x0.63 m). Its `<diffuse>` is `0.61 0.65 0.67` with
`<factor-prop>/fdm/jsbsim/systems/lightning/ambient-light-inernal-canopy`, and
that is a JSBSim `<summer>` (`Systems/G91-lightning.xml`) that comes alive with
the bus — hence "it grows when the engine starts".

Measured A/B on the cockpit view (900x600, property 0 vs 1):
**12.4% of the frame differs**, mean luminance 57.0 → 71.1, and the tub goes from
black to a flat bright grey. Images:
`assets/debug/parts/tub-ambient-canopy-0-vs-1.png`.
`FG_DUMP_VISIBLE=1` names it without any data-file guessing.

**The two defects are ours, not the aircraft's:**

1. **`<material>` multiplies instead of replacing.** `fg-assets/src/live.rs`
   (`mesh.material.diffuse[k] *= pose.diffuse[k]`, same for ambient/specular):
   in FG the animation *sets* the effect parameter (`material/diffuse` of
   `model-default.eff`); the AC3D value is replaced, not scaled by it. Every
   animated material in every aircraft is therefore rendered as a product of two
   values — darker or brighter than FG depending on the pair.
2. **The cockpit interior is never shadowed.** Inside view: `--no-shadows` is
   **pixel-identical** (0 px); from outside the same scene with the same hull
   changes 0.51%, so the shadow pass works — but nothing inside the cabin is
   occluded, so the tub takes **direct sun** and reads as a lit slab instead of
   an interior lit only by its modelled light.
3. Adjacent, same family: `re_emit/gauge_red_light = 1` repaints **549 surfaces**
   red over the whole cockpit (`assets/debug/parts/console-red-light-0-vs-1.png`).
   In FG that property drives a *light*, not the paint of every mesh it names.

Order proposed (each with an A/B against `assets/reference/`): (1) the material
replace semantics, (2) interior shadows (the aircraft is opaque to itself in our
shadow pass?), (3) the emission scope of the console lights.

### 2026-11-22 (twentieth pass): the vibration that grows with the distance from take-off

Reported: *"during the flight there are absurd vibrations that grow the further
it gets from take-off, as if the calculations kept take-off as the reference"*.
They did. The live floating origin was **frozen at the first pose**
(`scene.shift.get_or_insert_with`), so after 10 km the aircraft's own coordinates
were quantised by the `f32` step there, 0.98 mm — larger than the 0.55 mm that
separates the panel layers, and the model was re-rounded every frame.

First attempt used a 512 m threshold, and the maintainer immediately spotted the
remaining defect: *"it seems to recalculate every 1.5-2 s"* — which is precisely
512 m at ~250 m/s, i.e. a visible jump in flight (invisible at taxi speed, which
is why the threshold looked reasonable). The shift now **follows the pose on
every rendered frame** (`crates/fgviewer/src/origin.rs`, `follow()`), so the
largest drawn coordinate is the model's own few metres (`f32` step of microns,
580x under the panel layers) and nothing ever jumps. Everything derived from
`shift` — `aircraft_model`, `view.center`, the draw groups, the ground probe — is
already rebuilt per frame, so the change is local. Details:
`docs/world-precision.md` §9.5.

Still open from the same report: the "grey plane" of the cockpit tub
(nineteenth pass) and the fact that the *interior* is not shadowed at all.

### 2026-11-22 (twenty-first pass): the glow bypass follows the *effect*, not the directory

Asked directly: *"are you sure you bypassed it for all the lights?"* — No. The
loader skipped models whose **path** contains an `Effects/` component
(`live.rs`, "effetto"), which covers every `.../Effects/lights/*.xml` rig. But the
same fake-glow quad also sits *next to its gauge*:

- `Cockpit/Gauges/PHI/procedural_light.ac` (3 instances: yellow, blue)
- `Canopy/Gauges/SFOM_83A/procedural_light_gun_cross.xml` (not loaded in this model)
- `Parts/Accessories/StandIlluminatorALS.xml` (not loaded in this model)

A path test cannot see those, so they were drawn as **solid geometry** — a 2 m
plate with the AC3D material (measured: `procedural_light.ac` is exactly
2x2 m, `trans 0.1`). Fix: `EffectInfo` gains `light`, decided by the *effect
name* (`procedural-light*`/`procedural_light*`, the family that inherits
`Effects/procedural-light.eff`), and those meshes are dropped with a per-file
count (`1 volumi di luce non disegnati: …/PHI/procedural_light.ac`). Measured on
the G91: 3 quads gone; everything else in the aircraft that carries a light
effect already lived under an `Effects/` directory.

**Confirmed by the maintainer**: after this change the white panel is gone from
the cockpit in flight — it was the glow quads drawn as solid plates, gated by the
panel-light properties, i.e. exactly "it appears when the 28 V bus comes alive".

Cost: `follow()` (the per-frame floating origin) measured at **61 ns per call**
(0.0004% of a 16.6 ms frame), asserted in a unit test that fails above 5 µs, so
the 60 Hz obligation cannot regress silently. Nothing else became per-frame work:
`aircraft_model`, `view.center`, the draw groups and the ground probe were
already rebuilt every frame.

### 2026-11-22 (twenty-second pass): night without FlightGear, and where the camera went

**1. `/sim/time/gmt` now moves the sun.** The light came only from
`/ephemeris/sun/local/*`, which **FlightGear** writes: running alone, the viewer
had a fixed daytime sun and there was no way to see the night effects (the lamps,
the bloom of C171, the nav lights). `fgviewer/src/ephemeris.rs` (new) turns FG's
own `/sim/time/gmt` into the same `[north, east, up]` unit vector (low-precision
NOAA solar position, five tests), and both light call sites fall back on it when
the property is absent — a live FG session still wins.

```bash
./target/release/fgviewer … --prop /sim/time/gmt=2026-11-22T22:00:00
```

(also settable from the launcher's *Property* tab). The sky and the lighting had
to follow: `sky_colors` gained a night palette and a `sun` factor in `zenith.w`
(a slot the uniform already had), and `shaders/scene.wgsl` scales the ambient and
the direct term with it. By day the image is unchanged (the factor is 1);
measured on the G91 cockpit at LOWI: 12:00 UTC mean luminance **77.3** and sky
**130.2**, at 19:00 and 22:00 mean **14.4** and sky **21.0** — the panel is lit by
its own emission only.

**2. "The camera cannot orbit any more".** Nothing was removed: the launcher opens
the aircraft's own **view 0**, and in FG view 0 of the G91 is the *pilot's seat*
— an internal view, where the mouse orbits nothing by design (it is `look-yaw`/
`look-pitch`, and external orbit is not a thing from inside a cockpit). `V`
(CTRL-V in FG) cycles `/sim/current-view/view-number` through the aircraft's
views; on an external view the mouse then orbits and `CTRL+SHIFT+arrows` pan.
The log says which view is active: `vista 0 «» (richiesta dall'aereo): internal=true`.

### 2026-11-23 (twenty-third pass): the night did not reach the window

The launcher's *Ora del volo* was already travelling to the renderer
(`--prop /sim/time/gmt=…`) and the offscreen bench showed night correctly
(mean luminance 77.3 → 14.4, sky 130 → 21), but the **window** stayed at noon.
Two reasons, both in the live path:

1. the light was computed from the **FDM snapshot** (`snapshot.props`), which
   carries what JSBSim publishes, not `/sim/time/gmt` — that property lives in
   the viewer's own tree. It is now computed from `Scene::props`, after the
   snapshot is overlaid onto it;
2. the frame updated `camera.light_dir` but **not `camera.sun_dir`**, and the sky
   pass derives both its gradient and the `zenith.w` sun factor from `sun_dir`:
   so even with the right sun direction the sky and the ambient kept the value
   the window opened with.

With both fixed, the night is the same in the window and offscreen. The ambient
brightness is now a function of the sun elevation
(`shaders/scene.wgsl`: `ambient = mix(0.05, 0.25, sun)` from `zenith.w`, and the
direct term multiplied by `sun`); a physical ambient (hemisphere/IBL from the
sky) is F3 work, not a bug.

### 2026-11-23 (twenty-fourth pass): the clock and the date in the tree

Asked: the time must be *in* the property tree (both by writing it and from the
launcher), the settings must live in **Scena** and not in "Camera e output", the
aircraft's clock must show it, the ephemeris needs a **date**, and the launcher
needs a season selector and a *tempo attuale* button.

**1. One authority: `crates/fgviewer/src/clock.rs`** (new). Unix↔civil conversion
(Hinnant, exact for the Gregorian calendar), ISO-8601 in the form FG writes,
the zone from the longitude rounded to the hour (LOWI 11.33 → UTC+1), and
`publish()` writing, once per second and at start-up:

- `/sim/time/gmt` — **aeronautical time**, always UTC, the prime meridian;
- `/sim/time/utc/{year,month,day,hour,minute,second}` — the **date**, which is
  what the ephemeris needs to place the sun;
- `/sim/time/local/{hour,minute,second}` + `/sim/time/local-string` — the time of
  the place, and `/sim/time/zone-offset-sec`.

`clock_base` is `/sim/time/gmt` when the caller set it (the launcher's *Ora del
volo*), the system clock otherwise; `window.rs` advances it with the session and
publishes once per second.

**2. The aircraft's clock shows the time of day.** `instruments.rs` derived
`/instrumentation/clock/indicated-{hour,minute,sec}` from the *session's elapsed
seconds*; it is now fed `clock::local_seconds_of_day`, so the G91's Waltham A-13A
(`Systems/G91-gauges.xml`, which ticks its hands on every change of
`indicated-sec`) reads the local time. One owner per subtree (ADR 0005):
`clock.rs` writes `/sim/time/*`, `instruments.rs` writes `/instrumentation/*`.

**3. Launcher.** The time block moved from *Camera e output* to **Scena**: date
field, local hour and minute, `Stagione` (inverno 21 dic / primavera 21 mar /
estate 21 giu / autunno 21 set, with the current year), a *tempo attuale* button,
and a read-only line showing the **UTC that will be sent**. The page converts
local→UTC with the place's longitude (`round(lon/15)`), so `/sim/time/gmt` is
always UTC — the time of the place stays a display concern.

Measured: `/sim/time/gmt = 2026-11-22T21:00:00` at LOWI → `sole: elevazione
-51.2° (fattore 0.00)`; the UTC round-trip for 22:00 local CET is
`2026-11-22T21:00:00`, and the clock's `indicated-sec` is seconds since local
midnight.

Not supported, declared: the tz database (a zone border or a DST switch will be
one hour off — the longitude is a good approximation and LOWI is exact), leap
seconds, and the moon. JSBSim does not need the wall clock: its clock channel
counts `indicated-sec` changes, and that property is ours to publish.

### 2026-11-23 (twenty-fifth pass): the cockpit was not emissive — we read its colours wrong

Reported at night: *"the cockpit is emissive (violet), a strong emission over the
ambient; I would remove the parameter from the model"*.

**The model is right, and the Nasal is right.** `Cockpit.xml` writes, for the
panels:

```xml
<emission>
  <red-prop>sim/G91/re_emit/gauge_red_light</red-prop>
  <green>0.0</green>
  <blue-prop>sim/G91/re_emit/gauge_UV_light_on_red_light</blue-prop>
  <factor>0.07</factor>
</emission>
```

and `Nasal/Lights/re_emit_green_red_gauges.nas` creates **every** `re_emit/*`
driver at 0 and computes it from the ambient lux — so with the panel rheostat off
the panels emit nothing at all. The bug was ours: `parse_color` read only
`<red>/<green>/<blue>`, so the two **property channels** fell back to their
default 1.0 and the panels emitted a constant magenta `(1,0,1) * 0.07` — a
self-lit violet cockpit whose brightness is independent of the sim.

Fix (`fg-assets/src/anim.rs`, `Color::channel_props`): a channel with
`<x-prop>` takes the property's value, the others keep the constant; the drivers
are declared in `property_paths` so they are published like any other animation
input. Regression test on the G91's exact block.

Measured at night (`/sim/time/gmt=2026-11-22T21:00:00`, cockpit, 900x600):

| `re_emit/*` | luminanza media | pixel magenta |
|---|---|---|
| 0 (rheostat off, the sim's own state) | **6.7** | **0.00%** |
| 1 (rheostat full) | 13.8 | 2.14% |

So the aircraft keeps its backlighting; it simply is not always on. No model edit
(rule: the aircraft is data), and the next thing that will make the night read
well is the illuminator lights themselves — the 8-light budget (`MAX_LIGHTS`) is
what limits how many of the aircraft's `<light>`s can be lit at once (F3,
clustered forward+).

### 2026-11-23 (twenty-sixth pass): a light with no dimmer was at full intensity

Reported with a screenshot: *"a similar problem on the throttle block"* — at night
the block is a flat bright slab while everything around it is black.

Measured first: with the same camera at `2026-11-22T21:00:00` my render has the
block **dark** (frame max luminance 49/255), and `FG_NO_LIGHTS=1` changes nothing,
so the glow needs the state the report had (bus powered, cabin light on). What I
found on that path is `compat-ledger.md` **LGT-01**: `Light::intensity` multiplied
the `<dim-factor>`/`<intensity>` properties with a **default of 1.0**, so a light
whose driver the sim has not created yet — a cabin illuminator with the bus off,
a landing light with the switch up — was rendered at **full intensity**. Ivory
parts next to it (the throttle block uses `G91-Ivory01.png` and `<ambient>`
0.8-1.0) then read as self-lit.

The default is now **0** (the removal condition the ledger asked for) and the test
asserts it. This closes LGT-01. What remains on this path is the light *budget*:
8 lights per frame (`MAX_LIGHTS`) with OSG attenuation, chosen by intensity at the
eye — F3's clustered forward+ replaces it, and only then can all of the G91's
illuminators light the cabin at once.

### 2026-11-23 (twenty-seventh pass): the nav lights were never loaded

Asked: *"did you list the spotlights I described in the G91?"* — Partly, and the
missing part was a real gap. The loader skips a model whose **path** is under an
`Effects/` directory, because its geometry is FG's fake glow. But those files also
**declare the lights**:

| file | light |
|---|---|
| `Wing/Effects/lights/procedural_light_nav_left.xml` | `position-lights-sx-01` |
| `Wing/Effects/lights/procedural_light_nav_right.xml` | `position-lights-dx-01` |
| `Tail/Effects/lights/procedural_light_nav_tail_yellow.xml` | `position-lights-tail-yellow-01` |
| `Wing/Components/Beacon/Effects/lights/beacon-01.xml` | `baecon-red-light-01` |
| `Wing/Effects/lights/under-anticollision-00.xml` | `under-anticollision-00` |

Skipping the file meant skipping the light: the G91 declared **31** lights here and
**37** now. The ones the report named were already there — `external-wheels-light-dx`/`-sx`
(gear, driver `main-gear-light/intensity-norm`) and `anticollision-under-spot`
(white lower light, driver `ambient-light-anticollision-intensity`) — but the nav
and beacon lights, and their glow, were absent.

The landing/taxi lights (`external-landig-light-*`, `external-taxing-light-*`) do
exist in `Parts/Composer/`, but they are **gated** by their model's `<condition>`
and driven by `/fdm/jsbsim/systems/lightning/landing-light/intensity-norm`, so they
appear only in a live run with the switch on — which is why they are not in the
list of a headless render.

### 2026-11-23 (twenty-eighth pass): what a "light beam" is made of here

Asked: *"did you recognise the illuminators' beams, and do you know how they
work?"* — Semi. The **emitters** are read (37 `<light>` for the G91, each with
position, direction, spot/point, attenuation and drivers, `FG_LOG_LIGHTS=1`). The
**visible beam** is a different thing, and it is geometry plus an effect:

| object | file | effect in the model |
|---|---|---|
| `A00_wing_light.cone_dx`, `.cone_sx` | `Wing.xml` | `…/Models/Effects/Reflection/…` (`Effects/reflect…`) |
| `lamp cone internal`, `lamp cone external (Meshed)` | `Accessories/StandIlluminator.ac` | `Effects/model-transparent` |
| `lamp (Meshed)` + `LEMIR14ALS` | `Accessories/LEMIR-Cone.ac`, `LEMIR14.xml` | `LEMIR14ALS.eff` |
| `procedural_light` (a **2 m x 2 m** quad) | `…/Effects/lights/*.xml`, and next to the gauges | `procedural-light-*` |
| `red/green/white/blue-light-plate`, `light-volume` | `Models/Lights/*-rembrandt.xml` | `Effects/model-transparent` + `<light type=…>` |

How FG makes them shine: the `<light>` does the **illumination**; the mesh is a
**fake volume** drawn additively without depth write, faded by the effect's
parameters (`<pointing_*>`, `<inner_angle>`, `<outer_angle>`, `<outer_gain>`,
`<intensity_scale>`), scaled by `<dist-scale>` so it does not become an eyesore
far away, and switched by `<type>blend</type>` from a property. Worth knowing:
in the installed fgdata (2024) `Effects/procedural-light.eff` is an **empty stub**
— that idiom is legacy, and modern FG gets the halo from HDR/bloom, which is the
direction we took (C171).

What we do today:

- emitters: **yes** (and the budget is 8 per frame, F3);
- glow quads: **skipped**, the halo comes from `bloom.rs`;
- cones/plates: drawn as *plain geometry*, with the blend class guessed from the
  effect name (`glass`/`transparent`/`canopy` → Alpha, `flame`/`procedural-light`
  → Additive, everything else → the AC3D material). `reflect` is not in that
  table, so a reflective part keeps its own material; and `<type>blend</type>`
  (three in this aircraft: `LandingGearFrontal`, `StandIlluminator`) is declared
  **unsupported**, so a cone does not fade with its switch.

The mechanism to implement for beams (F3) is therefore: a *light-volume* material
class — additive, no depth write, angular + distance falloff, `intensity_scale`
from the light it belongs to, `dist-scale` with its `<interpolation>` table — and
`<type>blend</type>` for the opacity animation. Until then a beam is either absent
or flat, never volumetric.

### 2026-11-23 (twenty-ninth pass): the light budget and the falloff (steps 1+2)

Two changes, both needed before the illuminators can be judged on screen.

**1. The budget was the problem, not the lights.** `MAX_LIGHTS` was 8 against the
G91's 37 declarations: the frame kept eight and dropped the rest, so "the cabin is
dark" and "that light was not selected" looked identical. Now **32** (a 2 KB
uniform per draw group). Measured with the three cabin drivers on: *13 luci
accese, 13 entrate nel frame* (before: 8 at most).

**2. The falloff was OSG's, and it paints instead of lighting.** `1/(c + l·d +
q·d²)` never reaches zero and is nearly flat close to the source: a part 10 cm
from a spot got ~0.95 of the intensity, which is why a panel read as a slab. The
shader now uses a windowed inverse square, `(1 - (d/r)⁴)² / (d² + 1)`, with `r`
from the model's `<range-m>` (which our loader used to throw away — it now keeps
it; 0 means "derive from the coefficients"). At 0.5 / 1 / 2 m the old curve gave
0.95 / 0.76 / 0.63, the new one 0.80 / 0.50 / 0.20 — and it is zero past the
declared range.

The light *selection* uses the same curve, so the eight-plus slots go to the
lights that actually reach the subject rather than the brightest in absolute.

Frame: 5.4 ms at 1663x1274 in the cockpit view (10 frames). Regression:
`scripts/lights-check.sh` — fails if the budget drops a light, or if the panel
stays dark with the illuminators on.

Next on this path: the beams (a *light volume* material class) and the adaptive
exposure; then clustered forward+ when scenery lights join the aircraft's.

### 2026-11-23 (thirtieth pass): the external view did not orbit, and the wheel

Reported before anything else on the lighting: *"fix the viewpoint and the mouse
wheel as zoom"*.

**The drag did nothing in an external view.** The handler wrote `look_yaw`/
`look_pitch`, and `aircraft_camera` applied them to `forward`; but an external
view is built with `look_at(eye, target)`, which ignores `forward` entirely. So
the G91's chase views could not be rotated at all — the orbit camera (no view
active) could, which is why it "used to work". The drag now **orbits the eye
around the aircraft** in external views: same arm, same target.

**The wheel** is the field of view (`fov / zoom`) in every view, and only a
control that actually binds wheel steps (FG's buttons 3/4) takes it away —
`interact::press` returns `Pressed::None` for a pick that does not, and then the
zoom happens.

Measured on the CLI: `--view 2 --look-yaw 60` moves the eye from
`(11.5, -23.8, 0.5)` to `(20.1, -8.7, -10.0)` at the same 20.8 m from the
aircraft; a unit test pins that, and another pins `zoom 2 → fov 55° → 27.5°`.

Reminder of the controls, all of them: **drag** orbits (external) or looks
(internal), **wheel** zooms, **V**/*Shift+V* cycle the aircraft's 18 views,
**CTRL+SHIFT+arrows** move the viewpoint (`/sim/current-view/*-offset-m`),
**Esc** returns to the main view, **Q** quits.

### 2026-11-23 (thirty-first pass): the wheel in the cockpit, and the rheostats

**1. The wheel now zooms everywhere.** In the cockpit the cursor sits on gauges
and knobs almost always, and those took the wheel (FG sends wheel turns to the
control as buttons 3/4), so the zoom "did not work" exactly where it was needed.
Plain wheel = zoom; **CTRL+wheel** = step the control under the cursor.

**2. The internal-light rheostats did nothing, and the reason was ours.** The
knobs exist and are wired:

| knob | object | property |
|---|---|---|
| #44 | `instrument lights A/B` | `…/lightning/light-uv-instrument-bright` |
| #45 | `console panel lights A/B` | `…/lightning/light-red-emer-instrument-bright` |
| #46 | `console lights A/B` | `…/lightning/light-red-console-bright` |

The light they drive is `…/lightning/light-red-console` (JSBSim: `-bright` →
`-bright-pos` → the ambient-light summer), **but the lights' drivers were never
requested from the FDM**: `live_paths` collects conditions and animations, and a
`<light>` is neither. So the value stayed 0 however far you turned the knob. Now
`LiveModel::light_paths()` feeds the watch list, and the log says exactly what
was asked:

```
FDM: 22 proprietà di illuminazione richieste: systems/lightning/ambient-light … 
light-red-console light-red-console-bright-pos light-red-emer-instrument … 
light-uv-instrument main-gear-light landing-light taxiing-light
```

(Also accepted: `<dim-factor>/fdm/jsbsim/…</dim-factor>` written as plain text,
which FG does not do but other aircraft might.)

With the FDM running the chain is therefore: knob → `…-bright` → JSBSim →
`light-red-console` → the light list → the shader. It cannot be verified in this
sandbox (JSBSim does not start here); the log lines above are the check that the
plumbing exists.

### 2026-11-23 (thirty-second pass): CTRL+wheel on a knob did nothing

The event was delivered and the knob was found: `interact::press` returned
`Pressed::Drag`. But a knob step in this port happens on **mouse motion**
(`drag_moved`) or on the hold repeat (`tick`) — a wheel turn has neither, so the
drag was created and immediately discarded with the wheel, and the control never
moved. `interact::wheel_step()` now applies exactly one step, and the wheel path
in `press_at` calls it instead of stashing a `Drag` it will never feed.

Also added: **keyboard zoom** (`+` / `=` in, `-` out) working on the same
`view_zoom` the wheel drives. Reason: the wheel can legitimately be taken by the
window manager or by the control under the cursor, and the zoom must be reachable
in any case — that is the difference between an option and a trap.

### 2026-11-23 (thirty-third pass): the modifier, and how a light reaches a surface

**1. Right button + wheel.** The habit is "hold the right button and scroll", not
CTRL, so the right button is now a modifier too: with it held the wheel steps the
control under the cursor, otherwise it zooms. (CTRL still works.)

**2. How a light reaches a surface in this renderer** — asked directly, so it is
written down here: the aircraft's `<light>` elements are read into a light list,
the list travels to the shader as a uniform array of 32 (position, colour +
intensity, direction + spot flag, attenuation + range), and the fragment shader
adds, per pixel, `albedo * colour * intensity * N·L * spot * falloff`, with a
windowed inverse-square falloff that reaches zero at the declared range. Nothing
of the aircraft's own shading is involved: the *emitters* are the `<light>`s, and
the materials are lit by them. What is **not** a light: the `<emission>` channels
of the `<material>` animations (they are the surface's own glow, driven by the
`re_emit/*` values the Nasal computes from ambient lux) and the fake glow quads
(skipped, our bloom does the halo).

So a cabin rheostat has two possible effects, and both need the FDM:
the `…/lightning/light-*-bright` value drives JSBSim's lighting system, which
publishes `…/lightning/light-*-instrument|console`; that is the light's
`<dim-factor>`, i.e. its intensity. Without the FDM the value stays 0 and the knob
looks dead. `luci: N attive, intensità totale X` in the log now changes when a
light does, which is the way to tell "the knob did nothing" from "the light is on
but the surface is not lit".

### 2026-11-23 (thirty-fourth pass): the cursor was in another coordinate space

The real reason nothing on the panel could be operated — no knob drag, no wheel
step, no click — and it had nothing to do with the wheel or the knobs:

- the surface is in **physical** pixels: the log said `finestra: 1829x1401
  format=… (1663x1274)` for a 1663x1274 request, i.e. scale 1.1;
- winit reports the cursor in **logical** pixels (1663x1274);
- `target_at` built the pick ray with `state.config.width/height` (1829x1401).

A 10% error on a knob that is 3% of the screen is a complete miss: the ray hit
the panel behind, or nothing, and every "the wheel does not rotate the objects"
report followed from that. `WindowState::pointer_size()` divides by the window's
scale factor and the four picking call sites use it (click, wheel, hover, the
`--click-at` bench).

Lesson recorded: when "input does nothing" but the same action works offscreen
(`--click-at`, `--pick-at`), suspect the coordinate space before the feature.

### 2026-11-23 (thirty-fifth pass): my mistake, reverted, and a bench that lies

**What I got wrong.** I claimed the pick ray was built with the *physical* surface
size while winit reports the cursor in logical pixels, and divided by the scale
factor. winit's `CursorMoved` is in **physical** pixels: the change broke hover
and every pick on a scaled desktop at once. Reverted — the four sites use
`state.config.width/height` again.

**What I found while checking, and it is real:** the offscreen bench disagrees with
the renderer. `--probe-objects --probe-find I_Knob` finds the knob at (378,294),
while `--pick-at 378,294` on the same frame answers *"no clickable object under
that pixel"* with 327 targets in the picker. So the pick path and the drawn image
disagree somewhere in the bench, and that has to be understood before touching the
window path again: the bench is the instrument I am supposed to trust.

**Added so the next round is not guesswork** (both at info level):

- `hover: «object» cursor …`, only when the target under the cursor changes — a
  knob that never appears here is a knob the mouse cannot see;
- `pick: pixel (x, y) → origine … direzione … (N target nel picker, camera eye …)`
  for `--pick-at`, so the ray can be compared with what was drawn.

Nothing else in the input path changed in this pass: no coordinate maths, no
hit-test maths, only logging.

### 2026-11-23 (thirty-sixth pass): the picker could not see the control under the cursor

Root cause of "the knob does not rotate", "the cursor does not change" and "the
wheel does nothing on a control" — one bug:

`anim_visible` is only correct **after** `evaluate_with(eye)`: a piece's
`<condition>` and `<select>` decide whether it exists at all. `hover_at` used the
array as it was, so the control under the cursor did not exist for the picker:
`target_at` returned `None`, no cursor was set, and a click or a wheel turn had
nothing to hit. `press_at` did call `ensure_poses` first, so the two paths
disagreed — which is why the reports looked contradictory.

The bench had the same defect: `--pick-at 374,297` answered *"no clickable object
under that pixel"* for a pixel where `--probe-objects` showed `I_Knob.001`. With
the evaluation moved before the ray, the same command now prints

```
knob: «I_Knob.001» (knob #0) increase
knob: released (clicked), 2 bindings fired
```

i.e. pixel → ray → handle → binding works, offline and verifiable.
`hover_at` now refreshes the poses like `press_at` did, and three unit tests pin
`ray_hits_aabb`/`ray_mesh` on flat plates (a cockpit plate has zero thickness in
one axis, and the slab test has to survive a division by zero).

Register also the wrong turn of the previous pass: I "fixed" the coordinate space
by dividing by the window scale factor; winit's cursor is in physical pixels, so
that broke hover everywhere and was reverted in the same session.

### 2026-11-23 (closing note): the wheel, final state

Found by the maintainer in use: **CTRL + wheel rotates the objects**; the
confusion came from the leftover of the zoom command (the wheel had been moved to
zoom-only and the control step hidden behind a modifier while the pick itself was
broken). Final behaviour, now written in the code where it happens:

| gesture | effect |
|---|---|
| wheel | zoom (field of view) |
| **CTRL + wheel** or **right button + wheel** | the control under the cursor (a knob steps) — falls back to zoom when there is no control |
| `+` / `-` | zoom, always available |
| drag over a knob | knob drag |
| left drag | orbit (external view) / look (internal view) |
| `V` / `Shift+V` | next/previous of the aircraft's views |
| `CTRL+SHIFT+arrows` | move the viewpoint (`/sim/current-view/*-offset-m`) |

The window title shows what the mouse sees (`hover «object»`, `press … -> Knob`,
`wheel … -> N scatto`), so a control that cannot be operated says so before
anything else is suspected.

### 2026-12-29 (thirty-seventh pass): the PHI characters were black by day (C205)

Reported: *"the PHI of the G91R1B shows the characters black by day, but they
are correctly lit by the UV"*. Verified on the isolated instrument
(`./part.sh PHI/PHI-Indicator`): `frontal_plate_A` and `back_plate_A` render
black; their geometry is the SVG-imported dial face and ticks.

**Cause — the material replace bug of the nineteenth pass, on the lowest
layer.** The AC3D materials `SVGMat.001/003` are `rgb 0 0 0` (SVG strokes are
black in Blender); the model XML sets the real colours with
`<animation><type>material</type>` (`frontal_plate_A`: diffuse 0.5, ambient
0.80 0.73 0.53, emission from `sim/G91/re_emit/*`). Our evaluator applied
`<diffuse>` as a **multiplier** on the AC3D colour, so `0 * 0.5 = 0`: black in
daylight. At night the emission is additive and unaffected, hence "correctly
lit by the UV". The same pair (black SVG material + XML `<diffuse>`) is present
in the other SVG-imported gauges, so the fix is global, not per instrument.

Fix: the `MeshPose` carries `diffuse_replace`; the shader uses the animation
colour instead of the AC3D vertex colour when set; the static `apply` and
`bake` paths assign instead of multiplying. Contract test
`crates/fg-assets/tests/material_replace.rs` pins the pattern (AC3D `rgb 0 0 0`
+ `diffuse 0.5`). Measured on the isolated PHI face (1200x800): character
pixels mean RGB **(1, 2, 4) → (177, 177, 177)**; the whole instrument now shows
the dial markings in daylight. No model file was touched.

Still open from the nineteenth pass: interior shadows (the cockpit tub takes
direct sun) and the emission scope of the console lights.

### 2026-12-29 (thirty-eighth pass): the cockpit was flat — no near shadows, no material channels (C206)

Reported: *"the interior is very flat, a clear sign HDR rendering is not in use; it
seemed to work before with shadows"*. The HDR chain was active (Rgba16Float,
ACES, TAA, bloom), so the flatness had two concrete causes:

1. **The near shadow cascade did not exist.** `cascade_splits` used a practical
   log/uniform mix (lambda 0.7) over the camera's 120 km far plane: cascade 0
   ended at **12 km**, its texel was 12 m and the depth bias ~70 m. In the
   cockpit `--no-shadows` was **pixel-identical (0 px)**. Since the nineteenth
   pass this was known as "the interior is never shadowed"; the cause is the
   split, not the shadow pass. FG's own `Compositor/HDR/hdr.xml` stops at 500 m
   with four cascades (0.1–2 / 2–40 / 40–150 / 150–500 m). Pure logarithmic
   splits over `near .. min(far, 500)` give 0.1 → **1.7 / 29 / 500 m** with our
   three layers: the cockpit hull now shadows the panel and the exterior shadow
   works too.
2. **`<ambient>` and `<specular>` never reached the shader.** The G91 sets them
   in 1491 and 728 of its 1533 material blocks; the evaluator stored them in
   `MeshPose` (and multiplied them in `bake`), but `ObjectData` only carried
   diffuse/emission. Ambient was a flat constant 0.25 grey for every surface;
   specular was a fixed white `0.15·pow(·,32)`. Now the GPU object carries the
   effective ambient/specular/shininess, ambient acts as an occlusion factor
   (FG's HDR `ambient_factor` → gbuffer occlusion) with a sky hemisphere term,
   and specular uses the material color/shininess for the sun and the aircraft
   lights. Material replacements (C205) now apply to ambient and specular too.

Measured on the G91 cockpit (`--view 0 --look-pitch=-35`, noon 2026-06-21):

| A/B | pixels changed >2 | mean luminance |
|---|---|---|
| shadows on / `--no-shadows` | **35.0%** (was 0.000%) | 65.2 / 83.6 |
| exterior test.sh shadows on / off | 1.16% | 102.0 / 102.5 |

`lights-check` ok (13 lights, panel median **30.3**), `bloom-check` ok after
raising the threshold to 1.4 (`halo +2.21%`, `outside 0.000%`; sunlit white
panels now reach ~1.3 HDR and bloomed at 1.0), `precision-check` 0.002%,
`taa-motion-check` 0%. Still missing for true HDR parity (F3): GTAO, environment
ambient map and auto-exposure — the ambient is still a constant + hemisphere
approximation, not FG's envmap + GTAO.

### 2026-12-29 (thirty-ninth pass): F3 screenshot, remembered folder (C207)

Requested: F3 takes a screenshot of the window; the first time it asks where to
save it, afterwards it does not ask again; Shift+F3 changes the folder and the
location is stored in the parameters file.

- `crates/fgviewer/src/screenshot.rs` (new): folder dialog through `zenity`,
  `kdialog` or `yad`; `screenshot_dir` merged atomically into
  `~/.config/fgfs-renderer/launcher-memory.json`; unique
  `fgviewer-YYYYMMDD-HHMMSS.png` names; `capture()` re-renders the current frame
  (scene + HUD) offscreen with the same camera/groups and saves the PNG.
- `window.rs`: F3 saves, Shift+F3 re-asks, the saved path is logged and shown in
  the title; `fg-launcher` gains `Memory.screenshot_dir` and merges the file on
  write so a folder chosen by a running viewer is not overwritten.
- Tests: `screenshot::tests::{the_directory_round_trips_in_the_memory_file,
  screenshot_names_do_not_collide}` and
  `a_launcher_write_keeps_the_viewer_screenshot_folder`.

### 2026-12-29 (fortieth pass): deep night was grey; logarithmic visual sensitivity (C208)

Reported: *"even in the dead of night there is a lot of residual light, strange
even if the Moon were there ... introduce a visual sensitivity parameter, which
is logarithmic ... also strong ambient brightness by day"*.

The night radiance floor was far too high and independent of the sun:
`shaders/scene.wgsl` used `ambient = mix(0.08, 0.34, sun)` plus a moon ambient
up to ~0.08; the night sky palette was `0.012..0.045`; the tone mapper used a
constant exposure. Fixed:

- `fg-render/src/sky.rs`: night horizon/zenith **0.0006..0.0022 / 0.0002..0.0012**.
- `shaders/scene.wgsl`: ambient from the sky palette (day 0.34 → **0.22**),
  moon light ×0.03 ambient / ×0.06 direct (was ×0.22 / ×0.18).
- **Visual sensitivity (EV stops, log₂)**: `/sim/rendering/exposure-ev` in the
  tone mapper (`exp2(ev)`, default 0, clamp ±8), live-set each frame; persisted as
  `options.exposure_ev` in `launcher-memory.json`, passed by the launcher as
  `--prop`, adjustable from the Debug tab (`Sensibilità visiva (EV, log₂)`).

Measured: deep-night cockpit/exterior mean **19.4/20.3 → 0.9/1.0** (p50 1, max
20/15); full moon (2026-11-24T00:00) 3.6 exterior / 2.3 cockpit; +2 EV night
16.2, −1 EV day cockpit 55.1 → 33.7; day ambient cockpit 65.2 → 55.1, exterior
102.0 → 97.1. `lights-check` 6.3 (min 4), `bloom-check` +2.97% / 0.000%,
`precision-check` 0.002%.

Still F3: automatic eye adaptation from measured luminance (histogram) and
environment ambient map; today the EV parameter is the user's adaptation.

### 2026-12-29 (forty-first pass): the gauge backgrounds glowed in complete darkness (C209)

Reported: *"in the G91 the gauge background is still fairly high even when off,
in complete darkness ... something at the bias level needs correcting"*.

Three additive biases kept unlit surfaces faintly lit at night:

1. **Night ambient floor.** `shaders/scene.wgsl` derived the ambient from the sky
   palette (`0.22 * sky_level`) plus a moon ambient term (`×0.03`); the night
   sky is small but not zero, so every unlit surface kept a constant grey base.
   Now `ambient = 0.22 * smoothstep(-0.25, 0.05, sun_el)` — **exactly 0** below
   astronomical twilight. The moon is a directional light only
   (`0.06 * illumination * elevation`, cool tint, shadowed by the hull).
2. **Missing colour channels were 1.0.** `parse_color` in
   `crates/fg-assets/src/anim.rs` defaulted an absent `<red>/<green>/<blue>` to
   1.0; FG's `MaterialChannel` reads it as -1 and clips to **0**. Any material
   block naming only some channels therefore emitted a constant colour with
   every driver at 0. Now missing channels default to 0.
3. **Moon light sampled the sun shadow map.** `cascade_matrices`
   (`crates/fg-render/src/lib.rs`) always fitted the cascades with the sun
   direction; at night the moon's direct light was occluded in the wrong space
   and leaked into the cockpit. The caster direction is now the moon when the
   sun is below the horizon and the moon is up.

Also fixed the moon tint being multiplied by the moon amount twice
(`shaders/scene.wgsl`), which had squared the direct term.

Files: `shaders/scene.wgsl` (313), `crates/fg-render/src/lib.rs` 2719 → 2750
(moon shadow caster + test; baseline raised), `crates/fg-assets/src/anim.rs`
2501 → 2519 (missing channel default + test; baseline raised),
`scripts/size-baseline.txt`.

Tests: `fg-assets/src/anim.rs::tests::a_missing_colour_channel_is_zero`,
`fg-render/src/lib.rs::tests::the_shadow_caster_follows_the_moon_at_night`.

Measured on the G91 cockpit (1200x800, camera `--view 0 --look-pitch=-35`):
new moon (2026-12-09T01:00) mean **0.00**, panel mean **0.00**, max 13 (only
emissive parts); gibbous moon (2026-12-21T01:00) mean **0.90 → 0.44**, max
20 → 22, panel mean 0.98 → 2.36 (now pure moonlight: `--no-shadows` 5.47, so
the hull still cuts 59%); full moon (2026-11-24T00:00) mean **2.28 → 1.67**;
daylight pixel-identical (diff 0.0, mean 55.13, max 241). `lights-check` 13/13
lights, panel median 4.3 (min 4.0); `cargo test --workspace` and `clippy -D
warnings` clean.

Still F3: material channels are not clipped to FG's `[0,1]` (the parser keeps
`<emission><red>2.0</red>` at 2.0, which the lamps rely on for bloom); and the
night still has no automatic eye adaptation.

### 2026-12-29 (forty-second pass): the UV-lit gauge backgrounds were too bright (C210)

Requested: *"reduce the emission intensity on the gauge backgrounds when the UV
light is at least 70%; the parameter goes into the G91R1B when the rendering
engine is fgfs-neo; the change goes in the Nasal that controls that
parameter"*.

G91-only, guarded by `/sim/rendering/fgfs-neo` (real FlightGear unchanged), same
method as C184/C187/C188/C189:

- `G91-R1B_HD/Models/G91_Params.xml`: new parameter
  `sim/G91/gauges/phosphorescent-scale` (default **1.0**).
- `G91-R1B_HD/Nasal/init.nas`: under `/sim/rendering/fgfs-neo` it is set to
  **1/3** (same factor as the SFOM disks and the glass panes).
- `G91-R1B_HD/Nasal/Lights/re_emit_green_red_gauges.nas`: when `fgfs_neo` and
  `/fdm/jsbsim/systems/lightning/light-uv-instrument >= 0.7`, the phosphorescent
  gauge family (`gauge_phosphorescent_light*`,
  `gauge_phosphorescent_light_type_*`, `gauge_UV_light_on_red_light`,
  `gauge_red_*_phosphorescent_light`) is published multiplied by that scale.
  The SFOM disks keep their own scale (C189) and the console/emergency lamp
  colours are unchanged.

Verified against the real script through the Nasal host (temporary probe, then
removed): at UV 0.50 `gauge_phosphorescent_light` = 0.577 (unscaled), 0.69 →
0.796, **0.70 → 0.269** (clamped 0.807 × 1/3), 1.00 → 0.333; with the flag
absent (real FG) UV 1.00 → 1.000. Render (new moon, cockpit 1200×800, UV-on
`re_emit` values): panel mean **12.56 → 4.37**, p90 **49 → 17**, max **196 →
122**; with scale 0 the panel region is 0, so all of its glow belongs to the
scaled family. No Rust change.

### 2026-12-29 (forty-third pass): the UV gauge re-emission was still 4-5x too strong (C211)

Reported: *"besides the darkness problem, the gauge re-emission under UV is
really enormous, at least 4-5 times the plausible level; this is what ruins the
effect completely"*.

The 1/3 of C210 was not enough: the `gauge_phosphorescent_light_type_b` channel
reaches 3.0 (`green_type_b = 3.0` in the aircraft data) and the material
`<factor>` is 0.15-0.3, so at UV 1.0 the dial faces sat at 0.2-0.6 linear before
tone mapping (196/255 in the render). Lowered the fgfs-neo scale to **1/15**
(5× less than C210): only `G91-R1B_HD/Nasal/init.nas` changes
(`sim/G91/gauges/phosphorescent-scale` 1/3 → 1/15; the 1.0 default in
`Models/G91_Params.xml` stays for real FG). The 70% UV threshold in
`Nasal/Lights/re_emit_green_red_gauges.nas` is unchanged.

Verified with the real script in the Nasal host (temporary probe, then removed):
fgfs-neo UV 1.00 → `gauge_phosphorescent_light` **0.0667** (was 0.3333),
`gauge_phosphorescent_light_type_b` **0.2000** (was 1.0), `gauge_red_type_b`
0.0667; UV 0.70 → 0.0538 (unscaled below the threshold: 0.69 → 0.7957); real
FG UV 1.00 → 1.0000 / 3.0000 (unchanged). Render (new moon, cockpit 1200×800,
UV-on `re_emit` values): panel mean **4.37 → 0.67**, p90 **17 → 2**, max
**122 → 36**; the rest of the frame (non-gauge lamps) is unchanged (max 51).
No Rust change.

### 2026-12-29 (forty-fourth pass): a live scale for the UV gauge reduction in the Debug tab (C212)

Reported: *"it does not work; could you put a regulator for this UV gauge
background reduction value in Debug so I can determine it and then have you
apply it"*.

First the reason it did not work: the running viewer had been started before
the aircraft scripts were changed. Aircraft Nasal is loaded at startup, so the
old script was still running — the live control socket answered `error: no such
property` for `sim/G91/gauges/phosphorescent-scale` and published the unscaled
`re_emit/gauge_phosphorescent_light = 0.846` at UV = 0.734. A restart with the
current aircraft data is required.

To let the maintainer tune the value by eye, the **Debug** tab now has a
regulator for `sim/G91/gauges/phosphorescent-scale`:

- `crates/fg-launcher/src/web/index.html`: *Riduzione gauge UV* slider
  (0..0.5, step 0.002) + numeric field + live value read from the renderer;
  moving it writes the property through `/api/prop` (live `set` on the viewer,
  0.5 s until the Nasal timer republishes `re_emit/*`), releasing it saves the
  choice in `launcher-memory.json`; `applyMemory` restores it.
- `crates/fg-launcher/src/api_misc.rs` (86): new `GET /api/gauge-uv` returns
  `{path, live, stored}` (live from the control socket, stored from memory).
- `crates/fg-launcher/src/main.rs` **4139 → 4168** (baseline raised):
  `OptionsMemory.gauge_uv_scale: Option<f64>` (absent = the aircraft's own
  value, so non-G91 aircraft get nothing), `RunOpts`, the `/api/run` fallback
  from memory, `--prop /sim/G91/gauges/phosphorescent-scale=<v>` on launch,
  route `/api/gauge-uv`, memory round-trip test asserts the new field.
- `scripts/size-baseline.txt`: `fg-launcher/src/main.rs` 4139 → 4168.
- `README.md`: `gauge_uv_scale` added to the `launcher-memory.json` row.

Verification: `cargo clippy --workspace --all-targets -D warnings`, `cargo test
-p fg-launcher` (26 passed, including the memory round trip), JS syntax check
with `node --check`, `check-size` and `check-layers` clean.

### 2026-12-29 (forty-fifth pass): the UV gauge scale settled at 0.5 (C213)

Maintainer: *"I discovered I was using the wrong aircraft; the initial value of
the gauge UV is 0.5, so 0.5 is great"*.

The live Debug regulator (C212) was used on the correct `G91-R1B_HD`
(`/sim/model/path = Aircraft/G91-R1B_HD/Models/G91-R1B.xml`) and the value
chosen by eye is **0.5** (also stored as `options.gauge_uv_scale` in
`launcher-memory.json`). The earlier 1/3 and 1/15 were calibrated on the wrong
setup and are superseded.

- `G91-R1B_HD/Nasal/init.nas`: under `/sim/rendering/fgfs-neo`
  `sim/G91/gauges/phosphorescent-scale` = **0.5** (was 1/15); `Models/G91_Params.xml`
  default stays 1.0 for real FG and the 70% UV threshold in
  `Nasal/Lights/re_emit_green_red_gauges.nas` is unchanged (comment updated).

Verified with the real script in the Nasal host (temporary probe, then
removed): fgfs-neo UV 1.00 → `gauge_phosphorescent_light` **0.5000**,
`gauge_phosphorescent_light_type_b` **1.5000**, `gauge_red_type_b` 0.5000; UV
0.70 → 0.4036; UV 0.69 (below threshold) → 0.7957 unscaled; real FG UV 1.00 →
1.0000 / 3.0000 unchanged. Render (new moon, cockpit 1200×800, UV-on `re_emit`
values): panel mean **12.56 → 6.63**, p90 49 → 26, max 196 → 151. No Rust
change.

### 2026-12-29 (forty-sixth pass): wheel zoom in the external views (C214)

Requested: *"add the zoom with CTRL+wheel also for the external views"*.

Root: in external views (no aircraft view / orbit camera, or an external view
spec) a wheel turn that no control consumed did nothing. C203 had left the plain
wheel to the control under the cursor only, and CTRL+wheel needs the modifier
state, which on Wayland goes only to the **focused** surface: the pointer wheel
reaches the window under the cursor, but after using the browser/launcher the
3D window is unfocused and `self.ctrl` stays false. In the cockpit it worked
because clicking a knob had focused the window.

- `crates/fgviewer/src/window.rs` **2797 → 2844** (baseline raised):
  `wheel_zooms(ctrl, external, control_took_it)`; the handler still offers the
  turn to the control under the cursor when CTRL is not held, and an unconsumed
  turn now **zooms in the external views** (no view or `!spec.internal`), like
  FG; CTRL+wheel keeps zooming in every view. The zoom drives `view_zoom`
  (`base fov / zoom`) for an aircraft view and `self.view.zoom` (orbit
  distance) for the free external camera. New test
  `the_wheel_zooms_in_external_views_even_without_ctrl`.
- `scripts/size-baseline.txt`: `fgviewer/src/window.rs` 2797 → 2844.

Verified: unit test, `cargo test -p fgviewer` (97 passed), `clippy -D warnings`,
`check-size`/`check-layers` clean. The viewer binary was rebuilt; a running
window still needs a restart.

Declared limit: while the 3D window is unfocused the CTRL modifier itself cannot
be seen (Wayland); the external-view fallback covers that case without
changing the in-cockpit rule (plain wheel stays on the knobs).

### 2026-12-29 (forty-seventh pass): the Canvas surfaces are live (C215)

Requested: *"can you activate the canvases?"* (the G91's SFOM-83A collimator
is a Canvas surface: `SFOM_83A_01.nas` draws the reticle image and moves it with
the view offset).

What blocked it:

1. `props.dump(node)` was missing from the Nasal host: the collimator script
   calls it right after building the Canvas, so the script (and its timer that
   computes `sim/G91/gauge/SFOM_83A/alpha` and `collimator_red/green/blue`) died
   at line 37 (`No such member: dump`, already listed among the residual Nasal
   errors).
2. `Canvas.createGroup/createChild` mapped a Canvas ghost through `canvas_of`
   (an **element**-id map), so every livery canvas's children landed in the
   first canvas record (SFOM had 6 elements, the livery canvases 0).
3. The script reads `sim/view/config/{x,y}-offset-m` and calls
   `string.trim(getValue())`: in FG those XML values are *unspecified* strings,
   our loader infers numbers, so `string.trim(0.0)` raised `object has no
   size()`. Fixed with a documented **overlay** (`assets/overlay/patches.txt`,
   2 rules on `SFOM_83A_01.nas`): read `/sim/view[0]/config/…` directly
   without the trim (logged as `2 correzioni ai dati dell'aereo`).
4. The texture was composed **once at load** from a static scan of the scripts:
   it could not follow `setTranslation` (the reticle must move with the view).

Now:

- `fg-assets/src/nasal_host.rs` **2766 → 2797** (baseline raised): `props.dump`
  (debug log of the node path); the Canvas/Element index fix;
  `CanvasElementRecord::default()` has `scale = [1,1]` and `visible = true`.
- `fg-assets/src/canvas.rs` (568): `placements_from_canvases`,
  `apply_live_state`, `render_image` (in-memory compose), `fingerprint` (FNV of
  object/background/size/layers); image layers accumulate parent group
  translations and skip hidden ancestors. New test
  `live_canvas_state_becomes_layers_and_tracks_translation` (also pins the
  two-canvas index fix and `props.dump`).
- `fg-render/src/texture.rs` (354): `bind_group_for_image` (RGBA + mip chain)
  shared by the file cache and live Canvas uploads; `fg-render/src/lib.rs`
  **2750 → 2764** (baseline raised): `Renderer::set_mesh_texture`.
- `fgviewer/src/canvas_live.rs` (new, 122): per frame after `pump_nasal`,
  recomposes only Canvas surfaces whose fingerprint changed and rebinds their
  texture; only the surfaces composed at load are tracked, so the livery
  canvases (painted natively, C71/C72) never touch the fuselage/wing.
  `fgviewer/src/main.rs` **3229 → 3239** and `window.rs` **2844 → 2856**
  (baselines raised): load uses the static scan as the surface set and
  overlays the live state; `canvas_root`/`canvas_initial` reach the window.
- `scripts/size-baseline.txt` updated; `assets/overlay/patches.txt` holds the
  two collimator rules.

Verified: real `SFOM_83A_01.nas` in the Nasal host (with the collimator switch
and bus seeded) → no errors, canvas 2 elements, reticle translation `[67, 0]`,
`alpha = 0.463`, `collimator = (1, 0.5, 0)`; moving
`/sim/current-view/x-offset-m` to 0.3 fires the listener and moves the image to
`[-2933, 0]`. Live windowed run (`--view 0 --jsbsim`): after the 1.3 s timer the
log shows `canvas: Collimator_glass_TargetDOWN aggiornata (1 mesh, 1 livelli)`.
`./part.sh SFOM_83A` logs `overlay: … (2 correzioni)` and
`canvas: 1 superfici dichiarate … 1 rese vetro (Collimator_glass_TargetDOWN)`.
Workspace tests and clippy `-D warnings` clean; size baselines raised and
recorded.

Not supported (declared): Canvas `text`, `path` and SVG elements are not drawn;
the Canvas methods we do not implement stay named by `canvas_summary()`. The
livery canvases are not rasterised from Nasal — the livery stays the native
compositor (C71/C72).

### 2026-12-29 (forty-eighth pass): the livery can be changed while running (C216)

Reported: *"I cannot change the liveries; they are tied to the canvases"*.

The G91's liveries **are** Canvas data (`set_livery.nas`: the Fuselage/Wing
canvases get base + dirt + symbols), and the renderer reproduces that
composite natively (C71). The active livery records
(`/sim/G91/liveries/active/livery_001/002`, `dirty_*`, `symbols_*`) were read
**once at load**: pressing a livery button in the aircraft dialog changed
`/sim/G91/liveries/active/id` and the records (the listener ran fine) but no
texture was recomposed or re-uploaded. Also `compose_layer` loaded sources with
`image::open`, which cannot read DDS (most G91 liveries are DXT1), so a new
livery would have failed to compose (only cached PNGs or PNG liveries worked);
the DDS decoder lives in `fg-render` and `fg-assets` may not depend on it.

Now:

- `fg-assets/src/livery.rs` **split at the 700-line hard limit**: the image
  compositor moved to `fg-assets/src/livery_compose.rs` (257: `compose_layer`,
  `compose_layer_with` with a caller-supplied image loader, `with_png_fallback`,
  `resolve`); `livery.rs` (467) keeps the mechanisms, adds
  `livery_slot()` (slot 1/2 from the `ITA_2_*_001`/`_002` placeholders) and
  `apply_canvas_livery_with` (DDS-aware loader passed by the binary).
- `fg-render/src/lib.rs` **2764 → 2780** (baseline raised):
  `Renderer::set_mesh_texture_file` (through the existing texture cache).
- `fgviewer/src/livery_tree.rs` (76): `load_image` decodes DDS with
  `fg_render::dds::decode_file` and PNG/JPEG with `image`; `fgviewer/Cargo.toml`
  gains the `image` workspace dependency; the load-time livery uses the
  DDS-aware compositor too (clearing the livery cache no longer loses the
  composite).
- `fgviewer/src/livery_live.rs` (new, 141): records the aircraft meshes that
  carry a livery slot before the load-time remap (130 on the G91: 80 slot 001 +
  50 slot 002), fingerprints the active livery records per slot, recomposes
  only a changed slot and rebinds its textures; `fgviewer/src/main.rs`
  **3239 → 3269** and `window.rs` **2856 → 2870** (baselines raised).
- `scripts/size-baseline.txt` updated.

Verified live on a running window (`--view 1 --jsbsim`), changing the livery via
the control socket (`set /sim/G91/liveries/active/id 9`): log
`livery: slot 001 aggiornato (80 mesh) da …/SPECIAL_2_001.png` and slot 002 (50
mesh). With livery 7 (DDS `R3/GER_1962_001.dds`, cache empty) the DDS decoder
composes the new PNGs and both slots update (`0af6f110….png`,
`5cebaba1….png`). Materials/gauges gated by `active/diffuse`,
`active/specular`, `PANR1`, `advanced_gauges` already update every frame in the
evaluator.

Not supported (declared): changing the livery resolution or the symbol input
fields only refreshes the texture when the script updates the
`/sim/G91/liveries/active/symbol_0N` records; the livery canvases themselves
are still painted by the native compositor, not by the Canvas rasteriser.

### 2026-12-30 (forty-ninth pass): the reticle vanished when the collimator lamp was on (C217)

Reported: *"the reticle disappeared ... it was there before"* (after the livery
work).

The livery change is not the cause. The session log shows the collimator lamp
switched on (`systems/electric/bus[1]/collimator-lighting/I = 0.040` every
tick) with **battery-only power** (bus[1] ~14 V → tension factor 0.2) at
11:00 local time. In `SFOM_83A_01.nas` the lamp-on branch computes
`whiteLight_sun = lightIntesity - ambient*0.9`: with the lamp at 0.6·0.2 and
the daylight chrome-light ~0.29 that is **-0.23**, and the material
`<transparency>` clips it to 0 → the glass and its emissive cross disappear
**exactly when the lamp is switched on**. With the lamp off the reflection
term alone (~0.3) kept the reticle visible, which is what "it was there
before" was.

- `assets/overlay/patches.txt`: third rule for `SFOM_83A_01.nas`, one line:
  when the lamp is on floor `whiteLight_sun` at **0.55**
  (`… ; if (whiteLight_sun < 0.55) whiteLight_sun = 0.55;`). No aircraft file
  edited. With the engine running at night the value is 0.557 (unchanged);
  day + weak battery becomes 0.55 instead of negative, so the reticle stays
  clearly visible; the first floor of 0.25 (30 Dec) was still nearly invisible
  in daylight with a half-charged bus (0.7 → 0.176 before the floor) against
  the sky and the sun glare.

Verified with the real script in the Nasal host: light on + battery factor 0.2
+ day chrome-light → `alpha = 0.25`, collimator `(1, 0.5, 0)`, `isLightActive
= 1`; light on + bus 0.93 + night → `alpha = 0.5567` (unchanged). The overlay
log names the file with 3 corrections; `fgviewer` release rebuilt.

### 2026-12-30 (fiftieth pass): the Thrustmaster T.Flight Stick X is a supported control device (C218)

Requested: *"in the control devices also put the Thrustmaster T.Flight Stick
X"*.

The FG profile already exists in fgdata (`Input/Joysticks/ThrustMaster/
T-Flight-Stick-X.xml`) but our parser broke it in two ways: (1) the profile
uses the older `<axis><number><unix>N</unix></number></axis>` form instead of
`n="…"` — document order gave throttle axis 2 and rudder axis 3, while on
Linux they are **3** (throttle) and **2** (rudder), so both controls were
swapped (and axes with only `<windows>` must be skipped on Linux, as FG's
`FGJoystickInput.cxx` does); (2) `<squared type="bool">true</squared>` on the
stick axes was ignored (FG's `property-scale`: power 2 when `<power>` is
absent). Button 7 is `controls.gearToggle()`, which the parser dropped.

- `fg-sim/src/control/profile.rs` (394): index selection like FG's loader and
  `FGJoystickInput` (`n`/document order, then `<number><unix>`, skip other
  platforms); `<squared>` → power 2; name matching trimmed and
  case-insensitive; `gearToggle` → `ButtonAction::GearToggle`. Tests
  `t_flight_stick_x_uses_unix_axis_numbers_and_squared` (fixture in the real
  file's shape) and `profile_names_match_case_insensitively`; checked against
  the real fgdata file: axes `(0 aileron, 1 elevator, 3 throttle, 2 rudder)`,
  buttons `(0 brakes, 7 gear-toggle)`.
- `fg-sim/src/control/mod.rs` (637), `calibration.rs`, `button.rs` (351):
  `ButtonAction::GearToggle` / `"gear-toggle"` in `BUTTON_ACTIONS` and the
  calibrator; the manager keeps the last `/controls/gear/gear-down` state so a
  toggle press flips the live value (sentinel free).
- `fgviewer/src/control.rs`, `window.rs` **2870 → 2874** (baseline raised):
  `set_gear_down` synced from the tree each frame before polling.
- `scripts/size-baseline.txt` updated.

The stick is auto-detected by the Control tab when plugged (`/dev/input/jsN`,
name `Thrustmaster T.Flight Stick X`), status `attivo (profilo FG
ThrustMaster/T-Flight-Stick-X.xml)`. `cargo test --workspace` (32 suites),
clippy `-D warnings`, check-size and check-layers clean; `fgviewer` release
rebuilt.

### 2026-12-30 (fifty-first pass): one axes/buttons table per control device (C219)

Asked: *"can you assure me that for every different control device the table
mapping axes and buttons is separate per device?"*.

Audit result: the tables were already per **device name** — each `Physical` owns
its `DeviceCalibration`, `control-profiles.json` is a map `device name → {
axes, buttons }`, `report` renders the selected device's own rows, and the
calibrator actions/commands address a device id (`js:0`, `js:1`) — but **two
identical joystick models** (same kernel name) shared one saved entry, and an
edit by name could hit the wrong instance. Fixed:

- `fg-sim/src/control/mod.rs` (670): `Physical.profile_key`;
  `profile_key(name, occurrence, total)` keeps the plain name for a unique
device (existing files untouched) and uses `name_0`, `name_1`, … when two
models with the same name are connected; `refresh` assigns the key from the
discovered list; edits (`set_axis_cal`, `set_button_*`, calibration apply) save
under `profile_key`; `set_profiles` reloads per `profile_key`;
  `physical_index` prefers the device id over the name (a name that matches two
  devices can no longer hit the wrong one).
- `fg-sim/src/control/button.rs` (330): button edits save under `profile_key`.
- New test `every_control_device_keeps_its_own_axes_and_buttons_table`
  (two devices: X52 gets axis 0 = aileron + button 5 = brakes, T.Flight Stick X
  gets axis 0 = rudder + button 5 = gear-down; the JSON report shows the right
  action per device; `set_profiles` restores each from its own entry); plus
  `profile_key` assertions for duplicate models.

UI: the Control tab's calibrator is built per selected device (`ctlSelected`,
`ctlCalSig` includes the device id; flash keys include `d.id`), so switching
device rebuilds the table from that device's report; the virtual device keeps
its own controls. `cargo test --workspace`, clippy, check-size and
check-layers clean; `fgviewer` release rebuilt.

### 2026-12-30 (fifty-second pass): the [OSM] tab — real geography from OpenStreetMap (C220)

Requested: *"FlightGear has the roads from OpenStreetMap data; add a new control
tab called [OSM] that lets you manage real geography"*.

TerraSync ships OSM-derived layers next to the terrain: `Roads/` (roads and
railways, AC3D meshes referenced by STG `OBJECT_ROAD_DETAILED/ROUGH` and
`OBJECT_RAILWAY_DETAILED/ROUGH`) and `Buildings/` (`OBJECT_BUILDING_MESH_*`),
plus `BUILDING_LIST`/`TREE_LIST` shader lists our loader does not draw. The
viewer only read `Terrain/`; roads were never loaded.

- `fg-assets/src/osm.rs` (new, 375): `OsmOptions { roads, railways, buildings,
  detailed }` (defaults: roads+railways+detailed on, buildings off) with
  `from_tree` for `/sim/rendering/osm/*`; `scene(roots, bucket, origin, fgdata,
  opts)` reads the layer STGs, filters the tokens (detailed vs rough), parses the
  AC3D meshes and places each at its anchor `(lon, lat, elev, heading)` in the
  terrain frame. Verified against the terrain in the Ötztal: raw AC3D axes are
  FG's `makeZUpFrame` local axes (X south, Y east, Z up, heights relative to the
  anchor elevation): mean terrain height error **4 m** (the other axis
  permutations: 366 m to 1459 m). Tests
  `options_select_layers_and_detail_levels`,
  `the_ac3d_frame_is_placed_at_the_anchor_in_fg_axes`.
- `fg-assets/src/ac3d.rs` **806 → 838** (baseline raised):
  `parse_with_texture_roots` so `Textures/osm2city/roads.png` and
  `atlas_facades.png` resolve from `$FG_ROOT` (TerraSync has no `Textures/`).
- `fgviewer/src/world.rs` (513): keeps `osm_tiles` beside the terrain tiles
  (same origin frame, retained/reloaded with `follow`), `merge_osm`, `set_osm`;
  the terrain is not re-uploaded when a layer toggles.
- `fgviewer/src/osm_live.rs` (new, 56): per frame compares
  `/sim/rendering/osm/*` with the world's options, reloads the OSM tiles and
  replaces only the OSM GPU scene; `fgviewer/src/main.rs` **3269 → 3292** and
  `window.rs` **2874 → 2892** (baselines raised): separate `osm_scene` GPU
  group in the window, merged into the terrain for offscreen renders.
- `fg-launcher/src/main.rs` **4168 → 4218** (baseline raised):
  `OptionsMemory`/`RunOpts` gain `osm_roads` (true), `osm_railways` (true),
  `osm_buildings` (false), `osm_detailed` (true), `/api/run` fallback from
  memory, `--prop /sim/rendering/osm/…` on launch; test memory round trip.
- `fg-launcher/src/web/index.html`: new tab **`[OSM]`** with checkboxes *Strade*,
  *Ferrovie*, *Edifici*, *Dettaglio* + *Applica*; changing them POSTs
  `/api/prop` (live reload) and saves in `launcher-memory.json`.
- `scripts/size-baseline.txt` updated.

Measured on LOWI (`~/.fgfs/TerraSync`, radius 1 = 9 buckets): default
(roads+railways, detailed) **190 meshes in 350–419 ms**, ≈474k triangles
(terrain 612k, aircraft 4.98M); with buildings **293 meshes in 629 ms**. Live
toggle over the control socket verified: roads off → `osm: strato spento`,
buildings only → 103 mesh, roads back → 293 mesh. Offscreen exterior render
shows the OSM roads on the valley slopes. Workspace tests (32 suites), clippy,
check-size/check-layers and JS syntax check clean; `fgviewer` and
`fg-launcher` release rebuilt.

Not supported (declared): `BUILDING_LIST` and `TREE_LIST` (procedural /
instanced shader lists), the other TerraSync layers (`Pylons`, `Details`,
`Objects` — `OBJECT_SHARED`), and entry pitch/roll (always 0 in the data).

### 2026-12-30 (fifty-third pass): reference study of FG's OSM geography, Rust port plan

Requested: after C220 *"it works well... but there are problems: look at the
internal FGFS application that manages houses, roads, power lines, bridges,
etc... I would like to convert it to Rust and use it as the base for this
part... we'll do that later"*.

Written `docs/osm.md`: how FlightGear's own system works (reference to port)
and the planned Rust structure. Summary of the reference:

- `BUILDING_LIST` (`SGBuildingBin.cxx` + `Shaders/HDR/model_building.vert` +
  `Effects/building.eff`): text lines `X Y Z R B W D H P S O F WT RT`
  (position/rotation/type/width/depth/height/pitch/roof shape 0–11/ridge
  orientation/floors/wall & roof atlas indices), instanced base mesh with
  vertex attributes 6/7/10–13, roofs and wall/roof atlas UV computed in the
  vertex shader from `Textures/buildings.png` (64×32 blocks), random defaults
  from `Materials/regions` (`building-*`), toggle
  `/sim/rendering/random-buildings`.
- `TREE_LIST` (`TreeBin.cxx` + `tree.vert`/`tree.eff`): `X Y Z [A B C]` per
  tree + material name from `Materials/regions` (`tree-texture` atlas,
  `tree-varieties`, height/width/range), three crossed instanced quads per
  forest, variety hash/rotation/scale/forest-density in the shader, toggle
  `/sim/rendering/random-vegetation`.
- `LINE_FEATURE_LIST` (`LineFeatureBin.cxx` +
  `VPBLineFeatureRenderer.cxx`): `W attr A B C D lon lat…` polylines clipped
  to the tile and **draped on the terrain mesh** (`getMeshIntersection` +
  `VPBElevationSlice`), extruded as ribbons with material texture strip
  (`OSM_Road`/`OSM_Railway` → `Effects/road-high/mid/low`), LOD by
  `line-features-min-width`.
- `OBJECT_SHARED` (`Pylons/`, `Details/`, `Objects/`): AC3D/XML models placed
  with `makeZUpFrame`.

Limits of C220 identified: no draping (baked OSM heights vs current terrain:
~4 m mean error in the Ötztal), no `BUILDING_LIST` cities/roofs, no trees, no
pylons/details/objects/line-feature power lines & bridges, no LOD, plain road
materials. The note lists a six-step plan (typed STG layers, buildings, trees,
draped line features, shared models, extended `[OSM]` tab) with acceptance
criteria and measurements; no code changed in this pass.

### 2026-12-30 (fifty-fourth pass, C222): the built-in UFO pointer

Requested: *"add an aircraft named UFO that moves like FlightGear's UFO — it is
effectively a 3D free pointer/camera to look at the scene from a viewpoint above
the ground; it must not be able to go below the ground"*.

- **Launcher**: `UFO` is a built-in entry (first in the catalogue, no files on
  disk). `/api/run` with aircraft `UFO` launches `fgviewer --ufo` (no
  `--aircraft`, no JSBSim, no live FG); `/api/views?aircraft=UFO` returns the
  two built-in views (0 first-person, 1 external); `/api/props?aircraft=UFO`
  exposes the control/damping/speed-max properties for overrides.
- **Viewer**: `--ufo` loads a small emissive 8-triangle marker and ports
  `flightgear/src/FDM/UFO.cxx` (`FGUFO`): damped controls
  (`/controls/damping/*`), throttle × `/engines/engine/speed-max-mps`, pitch/roll
  ±90° at π/4 rad/s, roll turn rate, rudder yaw, WGS84 direct geodesic, fixed
  1/120 s steps (FG's `/sim/model-hz` default), FG's doubled `climb` term.
  Keyboard while in UFO mode: Arrows (aileron/elevator, FG signs), PageUp/Down
  or W/S (throttle), Z/X (rudder), Home/End (hover), B (reverse); joystick and
  the control socket write the same `/controls/*` properties.
- **Ground clamp**: after every integration step `alt >= terrain(lat, lon) + 1 m`.
  Terrain and OSM paging follow the pointer, so the clamp always has the terrain
  under it (needed at up to 2000 m/s).
- Verified: `cargo test --workspace` (new 4 UFO tests + direct-geodesic test),
  clippy `-D warnings`, `check-size`, `check-layers`; offscreen view 0/1 PNGs;
  live window test via socket (reached the floor at 581.1 m, pitch −89.8°,
  camera 1.74 m above terrain; a second run at 2000 m/s east crossed the bucket:
  `mondo: centro 3138129 -> 3138130`, terrain reloaded, and the clamp lifted the
  pointer from 584.5 m to 907 m over rising terrain); launcher `/api/run`
  end-to-end PNG; `scripts/smoke.sh` ok.
- **C222b (same pass, after the maintainer's feedback)**: the UFO is a
  *viewpoint*, not an aircraft, so it now also runs **with any selected
  aircraft**: the launcher's *Camera e output* card has a `vista UFO` checkbox
  (`options.ufo`, remembered) passed as `--ufo` alongside `--aircraft`. The
  aircraft loads normally (JSBSim/Nasal/livery); the viewpoint starts at zero
  speed 12 m behind and 3 m above it looking forward (view 0), and view 1 is
  the chase/orbit around the aircraft centre (20.6 m on the G91, drag to orbit).
  In combined mode the UFO reads and writes its own controls under
  `/sim/model/ufo/controls/*` and state under `/sim/ufo/*`, so it never flies
  the aircraft; keys: W/S avanti/indietro, **R/F (o Home/End) su/giù**, **A/D
  laterale**, frecce ruota, Z/X timone, B retromarcia (all work at zero
  throttle). Verified: G91 + UFO view 0/1 PNG; live JSBSim: UFO throttle moved
  only the viewpoint (+2.8 km) while aircraft position and `/controls/*` stayed
  unchanged; workspace tests/clippy/size/layers clean.
- Declared unsupported: FG's UFO Nasal dialogs and scenery-object placement
  (`ufo.nas`/`modelmgr`).

### 2026-12-30 (fifty-fifth pass, C223): dense OSM buildings (`BUILDING_LIST`) and shadows

Reported from the UFO view: the scenery did not match FlightGear because the
building density was wrong and shadows were missing. Found: C220 loaded only
the pre-baked `OBJECT_BUILDING_MESH_*` AC meshes and `buildings` was off by
default, while the dense city fabric is `BUILDING_LIST` (74,902 buildings in
the 9 LOWI buckets; 255,812 in the 32 buckets around LOWI).

- New `crates/fg-assets/src/osm_buildings.rs` (597): parses the 14-field line
  format of `SGBuildingBin.cxx`, computes the wall/roof atlas UVs from
  `Textures/buildings.png` (small/medium/large block formulas), shapes walls
  and roofs from `model_building.vert` (`rooftop_scale` for flat/gabled/hipped/
  pyramid roofs), emits closed geometry per building in 1 km cells with
  `casts_shadow = true`, double-sided, `OSMBuildings` material.
- `fg-assets/src/osm.rs` **375 → 436**: reads `BUILDING_LIST <file> <material>
  lon lat elev` lines with their anchor, resolves `Textures/buildings.png`,
  and `OsmOptions::default()` now has `buildings: true` like FG's
  `/sim/rendering/random-buildings`.
- Launcher: `osm_buildings` defaults true (`OptionsMemory`/`RunOpts`) and the
  `[OSM]` *Edifici* checkbox starts checked; live toggle unchanged.
- Measured 9 LOWI buckets (UFO view over Innsbruck, 1200×800): OSM load
  305→599 ms; meshes 190→1,669; scene triangles 1.09M→2.52M (+1.43M); vertex
  buffer 285 MB; frame 7.0→11.3 ms (--no-shadows 8.3 ms); shadows affect 60.4%
  of pixels (mean diff 19.7, max 109): building shadows are visible.
- Still missing vs FG (tracked in `docs/osm.md`): `TREE_LIST` forests, draped
  `LINE_FEATURE_LIST`, `OBJECT_SHARED` (`Pylons`, `Details`, `Objects`), LOD /
  GPU instancing for the frame budget. Tests, clippy `-D warnings`, check-size,
  check-layers and `scripts/smoke.sh` clean; release rebuilt.

### 2026-12-30 (fifty-sixth pass, C224 + C223b): all OSM layers in the panel and the houses-in-the-sky fix

Follow-up reports: *"continuano ad esserci tantissime case in alto nel cielo!"* and
*"nel pannello OSM predisponi tutti gli oggetti"*.

- **C223b altitude fix**: `BUILDING_LIST` X/Y are in makeZUpFrame axes (X south,
  Y east), not X east/Y north; the 90°-rotated placement put mountain buildings
  over the valley (the houses at ~1000 m) and the city off its terrain. Fixed
  in `osm_buildings.rs` (point + normal), V-flipped atlas UVs like AC3D, new
  axis test. Over Innsbruck the dark-sky pixels in the top 30% drop from
  hundreds to **0**.
- **C224 all OSM objects**: new layers `Trees/` (`TREE_LIST`, crossed-quad
  billboards, material atlas from `Materials/regions`, `Blend::Cutout` alpha
  test), `Pylons/`, `Details/`, `Objects/` (`OBJECT_SHARED`/`OBJECT_STATIC`
  AC3D/XML models from `Models/`, plus the generated meshes in `Pylons/`).
  OSM panel now has Strade, Ferrovie, Edifici, Alberi, Elettrodotti, Dettagli,
  Oggetti, Dettaglio + **Tutti**; options remembered and passed to new runs.
- Measured 9 LOWI buckets, 1200×800 UFO view over Innsbruck, all on: OSM
  load 1,218 ms, 4,711 meshes, scene 4.35M triangles, 468 MB vertex buffer,
  frame 17.3 ms; image shows dense textured city, trees and shadows.
- Open: `LINE_FEATURE_LIST` (draped roads/railways/power lines), `OBJECT_SIGN`,
  GPU instancing/LOD for the frame budget.

### 2026-12-30 (fifty-seventh pass, C225): roof materials from the right half of the buildings atlas

Reported: roofs were not covered with their own materials. Verified in FG
(`SGBuildingBin.cxx` + `model_building.vert`): `Textures/buildings.png` has
walls in the left half and roofs in the right half; the roof geometry uses
negative U coordinates and `wrap-s repeat`, so the shader samples
`1 - roof_x0 - u·wall_roof_x1`. Our generator sampled the left half
(`roof_x0 + u·wall_roof_x1`), i.e. facade/window textures on roofs. Fixed
`osm_buildings.rs` roof UVs (right half, per-face u/v: eave→ridge on slopes,
footprint on the top face) and added a test asserting walls ≤ 0.5 and roofs
≥ 0.5. Screenshot crop now shows solid roof colour blocks; tests/clippy/size
clean; release rebuilt.

### 2026-12-30 (fifty-eighth pass, C226): road-network cleanup task (junctions and horizontal signage)

Requested: no cuts in the road layer; a task should analyse the road network
(its own layer), clean intersections and add horizontal signage.

- New `crates/fg-assets/src/osm_roads.rs` + `osm_roads/geom.rs`: the task
  reads the `Roads/` AC3D layer as a network, reconstructs each ribbon's end
  cross-sections (quad-grid boundary, degree-2 corners), merges narrow
  citizen bands of one physical road end, bridges collinear seams, clusters
  junction legs and fills them with an asphalt patch (asphalt strip of
  `osm2city/roads.png`, height-sampled on slopes), adding a stop line and a
  zebra crossing on every approach ≥ 4.5 m wide.
- `fg-assets/src/osm.rs` runs it with the Roads layer and logs the stats
  (components, end caps, seams, junctions, patch triangles, paint quads).
- Measured 9 LOWI buckets roads only: OSM load 345 → 870 ms; bucket 3138129:
  4500 components, 8870 end caps, 2232 junctions, 500 seams, 11,566 patch
  triangles, 20,525 paint quads; frame 5.0 ms at 45 m view.
- Limits declared: non-grid/branching ribbons untouched, `LINE_FEATURE_LIST`
  draping still open, no lane arrows/traffic lights, single white paint
  material, some residual seams remain.

### 2026-12-30 (fifty-ninth pass, C227): raised/smoothed roads, missing-road material fix, markerless UFO at 300 m

- Roads (C226 task extended): base road mesh emitted by `osm_roads` from raw
  AC3D quads with atlas UVs, lifted 30 cm, Taubin-smoothed (softer bends,
  width preserved), trapezoid embankment 30 cm out / 40 cm down on every
  boundary; patches/paint lifted above; AC material colours overridden to white
  (mat-0 `default` rgb 0 0 0 had blacked out road bands), roads double-sided;
  `OBJECT_RAILWAY_ROUGH` loaded regardless of the detailed flag (data has only
  ROUGH railways).
- UFO: pointer marker removed (0 meshes); standalone start = terrain + 300 m,
  speed 0; movement follows the camera look direction (`set_view_basis` from
  `ufo_model` + right-drag look offsets, A/D strafe along view right, R/F
  hover, ground clamp unchanged).
- Verified: all workspace tests, clippy, check-size/check-layers; offscreen
  UFO log `UFO: partenza a 883.1 m (300 m sopra il terreno), velocità 0`,
  `model: 0 meshes`, frame 14.5 ms at 1000×700 with all OSM layers; road
  close-up shows raised embankments + paint.
- Still open: newer streets missing from the 2021 TerraSync OSM layer vs
  photoscenery; non-grid road ribbons not capped; some seams remain;
  `LINE_FEATURE_LIST` draping.

### 2026-12-30 (sixtieth pass, C228): collision filtering, rough-only road chunks, UFO viewpoint controls

- OSM collision index (`fg-assets/src/osm_collide.rs`): procedural houses
  rejected when their footprint touches a road/railway (`infra`), trees
  rejected when their base touches a road, railway or building (`blocked`).
- `osm_roads` now pairs DETAILED/ROUGH chunks and falls back to the variant
  that exists (e.g. ROUGH-only r42 in 3138128), recovering the streets missing
  from the detailed set.
- UFO controls: Arrows = movement directions relative to the view, PgUp/PgDn
  = up/down, End = immediate stop; speed accelerates while held (15 m/s²,
  capped by speed-max-mps) and decelerates on release (25 m/s²); movement
  follows the mouse-look direction; no 3D marker; starts 300 m above ground.
- Verified: workspace tests, clippy, check-size/check-layers clean; release
  rebuilt.

### 2026-12-30 (sixty-first pass, C229): night lightmaps from FG data

- Added FG lightmap support in the renderer using existing FG textures:
  `buildings-lightmap.png` for procedural buildings (`buildings.png`),
  `atlas_facades_LM.png` for pre-baked osm2city facades (`atlas_facades.png`),
  `roads_LM.png` for OSM roads (`roads.png`). `lightmap_path` derives the LM
  path from the diffuse atlas, a second bind group (group 4) samples it at the
  same UV and the shader adds it at night (`1 - daylight`, exactly 0 by day),
  with a luminance gate + warm desaturation to avoid the green facade base.
- Test `lightmaps_follow_the_fg_texture_names`; night screenshot over
  Innsbruck shows lit windows and road strips (mean RGB ~12/14/10, 6.3% pixels
  bright > 40), frame 10.9 ms at 1200×800.
- Next: terrain urban emissive, surface-lights point sprites, sky glow/bloom.

### 2026-12-30 (sixty-second pass, C230): street-light spill and the 3 lamp families

- New `osm_night.rs`: road lamps sampled on a 16 m grid from the road
  surfaces, only where building density is urban; each lamp is one of three
  families (2700 K, sodium 60s, LED 4500 K) chosen from the percentage sliders
  and scaled by its own brightness slider; per-building-vertex `night_color`
  sums nearby lamps with `(1-d/50)²/(1+(d/12)²)` and weaker on roofs.
- Renderer: per-vertex night spill attribute (`Unorm8x4`), shader adds
  `albedo * night * (1 - daylight)`; lightmap desaturated and gain 1.6 to stop
  saturated facades.
- Launcher [OSM] tab: 3 percentage sliders + 3 brightness sliders, persisted
  and passed as `/sim/rendering/osm/night/*`; changing them reloads the OSM
  layer.
- Verified: night view over Innsbruck (1000×700): near-road facade lit warm,
  far buildings dark with lit windows; mean RGB 15.3/13.7/12.7, 8.15% pixels
  >40, frame 13.5 ms; workspace tests, clippy, check-size/check-layers clean.

### 2026-12-30 (sixty-third pass, C231): the six night-light sliders act live

- Reported: *"i sei cursori non sembrano funzionare, non riesco a variare il
  mix cromatico e densità della luce emessa"*. The sliders only entered the
  baked per-vertex spill; the visible night emission (C229 lightmaps on
  windows/roads) was fixed warm white, and every change reloaded all 9 OSM
  buckets (~6.5 s freeze, the launcher posting all 14 properties each time).
- `osm_night::light_color` mixes the three families by percentage and scales
  each by its brightness; the shader applies it as `u.night_light` to both the
  FG lightmap emission (gain 1.8, replacing the fixed warm tint) and the
  spill, whose `night_color` is now baked neutral. Measured on the LOWI night
  view: all-brightness-0 → max 2 (no lights), warm 200 % → max 173, LED →
  cooler/blue; live API `set` replies in 4–17 ms with no OSM reload.
- Launcher [OSM] tab posts only the changed property, debounced 40 ms while a
  slider is dragged; `OsmOptions::same_layers` keeps night sliders out of the
  geometry reload (wired in `osm_live::sync` / `World::set_light_options`).
- Tests: `osm_night::tests::lamp_colour_and_density_follow_the_six_sliders`,
  `osm::tests::night_sliders_do_not_count_as_a_layer_change`; workspace tests,
  clippy, check-size/check-layers clean.

### 2026-12-31 (sixty-fourth pass, C232): airport lights as 3D objects

- First increment of the airport lighting: real 3D fixtures generated from
  FlightGear's own `apt.dat` (row 100 light flags and row 21 PAPI rows;
  FlightGear's C++ loader ignores row 21, the data is in the same file).
- `fg-navdata`: `Runway` gains the per-end light fields (displaced threshold,
  stopway, surface, markings, center/edge lights, distance remaining,
  approach code, TDZ, REIL), `Airport::papis` from row 21. Fix: row 100
  width is metres in v850 (FG's `widthM()` returns it unchanged) — it was
  converted from feet.
- New `fg-assets/src/airport_lights.rs` (+ `geom.rs`, `tests.rs`): every lamp
  is a 3D object (pole/base/housing + emissive 3D glow octahedron; bloom gives
  the halo), laid out per ICAO: 60 m edge lights with yellow `min(600 m, L/3)`
  ends, threshold bar green/red in one housing, 15 m centerline
  (white/red-white/red), TDZ pairs, REIL pairs, 4-box PAPI (transition
  `glide + (i-1.5)×20'`). Heights sampled on the runway centreline. No
  duplicate lights from the reciprocal runway record.
- `fg-render`: static scenery now honours `material.emissive` as base pose;
  `fgviewer/src/airport_lights.rs`, `window.rs`, `main.rs`: build airports
  within 10 nm, upload as a separate group, per-frame poses for day/night
  (`smoothstep(-0.25,0.05,sun_el)`), PAPI red/white from viewer position and
  REIL 1 Hz flash.
- Measured LOWI night (1000×700): 257 3D objects (70 edge, 133 centerline, 34
  threshold, 16 PAPI boxes, 2 REIL), 23 meshes, 7692 triangles, 0.90% bright
  pixels; window 60.2 fps 16.7 ms (geometry 2.18 ms vs 2.17 before). Day
  close-up shows the 3D pole fixture; night close-up the bloom halo.
- Tests: `airport_lights::tests::{runway_layout_has_edge_centerline_threshold_papi_and_reil,
  reciprocity_is_not_doubled, papi_is_red_below_and_two_white_two_red_on_the_glide_path,
  airport_lights_are_off_by_day_and_flash_at_night}`, navdata row 100/21 tests;
  `scripts/airport-lights-check.sh`; workspace tests/clippy/check-size/layers.
- Not yet: approach lighting systems, VASI/wig-wag, helipads, taxiway lights
  (`apt.dat.ws3` light codes), airport paging while flying.

### 2026-12-31 (sixty-fifth pass, C233): approach lights, helipads, gates and airport paging

- Approach lighting systems from the row 100 code (X-Plane apt.dat 1000
  table 0..12: ODALS, MALSR, SSALR, ALSF-1, ALSF-2, Calvert, Calvert Cat
  II/III, SSALF, SALS, SALSF, MALS, SSALS): white centerline lamps every
  30 m (ODALS 120 m), 5-lamp crossbars, red side rows for ALSF-2 / Cat II/III,
  and five sequenced flasher lamps per system (individual 3D meshes, 1 Hz
  sequence outer -> threshold). LOWI 26 has the ODALS: 5 new approach lamps.
- Helipads (row 102 in `fg-navdata`, `Airport::helipads`): green perimeter
  lamps every 3 m when the edge-lights flag is on (unit test: 15.85 m pad ->
  22 lamps).
- Gates: `airport_lights::light_gate` with the visibility rule of FG's
  `GroundLightManager` (lights on below 5 km visibility, even by day) and the
  properties `/sim/rendering/airport-lights/{enabled,brightness}`; brightness
  may push the gate above 1. Window and headless use it.
- Live paging: `airport_lights::refresh_around` rebuilds the set when the
  aircraft moves more than 4 nm from the last centre (the `Arc<Store>` is kept
  in `WindowScene`), so flying to another airport lights it.
- Refactor for the size budget: `fg-navdata/src/apt_types.rs` (types split
  out of `lib.rs`), `fg-assets/src/airport_lights/{runway,approach,geom,tests}.rs`.
- Measured LOWI night 1000×700: 262 3D objects (5 approach), 23 meshes, 7822
  triangles, 0.90% bright pixels; tests: `airport_lights::tests::*`,
  `airport_lights::tests::day_night_visibility_and_brightness_gate_the_lights`,
  navdata row 102, `scripts/airport-lights-check.sh`.
- Still open: VASI/wig-wag, taxiway/apron lights from `apt.dat.ws3`,
  exact per-airport approach layouts.

### 2026-12-31 (sixty-sixth pass, C234): VASI, 2-box PAPI and wig-wags

- Row 21 remaining visual glide-slope types: VASI (codes 1 = 2 bars and
  5 = 3 bars, three lamp boxes per bar, 12 m apart along the runway, 5 m
  across), PAPI-S / 2-box PAPI (code 4, 2 boxes 9 m apart) and wig-wags
  (code 6, two amber lamps 2.4 m apart flashing alternately at 1 Hz, global
  per airport). Rows without a runway id (newer apt.dat files) match by
  heading and < 600 m from a threshold.
- All are 3D objects: VASI bars have a 3-box housing and one additive glow
  mesh; each wig-wag lamp has its own mesh for the alternation; `poses` drives
  the colours and flashes. `Stats` gains `vasi` and `wigwag`.
- LOWI data has none (PAPI only), so the airport check numbers are unchanged:
  262 3D objects, 23 meshes, 7822 triangles, 0.90% bright pixels. The
  synthetic fixture tests VASI (6 lamp fixtures, 1 white / 1 red on path),
  wig-wag alternation and 2-box PAPI transitions.
- Tests: `airport_lights::tests::{runway_layout_has_edge_centerline_threshold_papi_and_reil,
  papi_is_red_below_and_two_white_two_red_on_the_glide_path,
  airport_lights_are_off_by_day_and_flash_at_night}`; workspace tests,
  clippy, check-size/layers, `airport-lights-check.sh` clean.
- Declared: taxiway/apron lights not implemented — `apt.dat.ws3` light-code
  values are undocumented locally and absent at LOWI; no guessed mapping.

### 2026-12-31 (sixty-seventh pass, C235): 3D light quality and ICAO configuration

- **No point lights**: every lamp is a 3D fixture + a low-poly 3D glow sphere
  (48 triangles, additive, black by day), still drawn as ordinary indexed
  triangles. The glow sphere is a separate mesh per lamp and
  `poses_with_lod` scales it about its centre to keep at least 2.4 px of
  apparent diameter at the viewport height/FOV (`min_light_angle`), so runway
  lights stay visible on 1440p/4K monitors at kilometres instead of becoming
  a sub-pixel dot; near the lamp scale is 1 (physical ~0.6 m sphere).
- **Fixture 3D geometry improved**: edge light base flange + slim pole + lamp
  head + visor; inset centreline/TDZ ring + recess; threshold housing;
  PAPI/VASI boxed lamps; REIL/flasher/wig-wag posts with heads.
- **ICAO/FAA configuration fixes**: edge spacing 60 m (30 m for runways
  < 1200 m); displaced thresholds now get a separate red runway-end bar at
  the physical end and a green threshold bar at the displaced threshold
  (LOWI 08: +17 fixtures, soglia 34 -> 51); TDZ lights are pairs of 3-lamp
  barrettes with the inner lamp 9 m from the centreline (18 lamps per TDZ);
  centerline red/white alternation keyed to distance; REIL 6 m outside the
  edge and 10 m from the threshold; approach sizes from ICAO/FAA: ODALS 5
  lamps 91 m apart from 305 m, ALSF-1/2 730 m with 5 crossbars, Calvert
  900 m, short systems 420 m.
- Measured LOWI night 1000x700: 279 3D objects, 295 mesh, 27 600 triangles,
  4.04% bright pixels; window 60.1 fps / 16.7 ms (geometry 2.32 ms vs 2.17
  before: +0.15 ms for the 3D light meshes); headless upload of the light
  group 3 MB. Tests: `airport_lights::tests::*` (5, including
  `distant_glow_shells_are_scaled_up_as_3d_geometry`), workspace tests,
  clippy, check-size/check-layers, `airport-lights-check.sh` clean.

### 2026-12-31 (sixty-eighth pass, C236): [Airport] tab, angle table and distance reduction

- Reported: *"il glare è eccessivo specie allontanandosi ... inserisci una
  nuova finestra Airport ... cursore con il coefficiente di riduzione con la
  distanza, un pulsante a 5 stati per l'intensità del fascio ... tabella degli
  angoli modificabile ... le luci di pista hanno comunque una leggera
  luminosità locale visibile dall'alto"*.
- New launcher **[Airport]** tab and `crates/fg-launcher/src/airport.rs`:
  persistent `~/.config/fgfs-renderer/airport-lights.json` (enabled,
  brightness, `intensity_step` + 5-value `intensity_steps` table with a
  5-state button, `distance_reduction` slider, editable angle table per class:
  beam_deg/azimuth_deg/floor). `GET/POST /api/airport`; POST sanitises, writes
  temp+rename, pushes every value live as `/sim/rendering/airport-lights/*`;
  `/api/run` passes the same props to a new viewer.
- Viewer/asset response (`fg-assets/src/airport_lights/settings.rs` and
  `poses_with_settings`): angular intensity from the editable table
  (elevation beam fade to `floor` — local visibility from above — plus
  azimuth sector for PAPI/VASI) and quadratic distance reduction
  `1/(1+(k·km)²)`, on top of the 3D glow-shell LOD. Defaults: distance 0.45,
  steps [0.4,0.65,1.0,1.4,1.9] (selected 3rd), runway 18°/0.18, approach
  12°/0.10, PAPI 12°/10°/0.06, REIL/WIG-WAG 15°/0.08, helipad 25°/0.15.
- Measured LOWI night 1000×700: bright pixels 4.04% -> **2.24%** with the new
  defaults (same 279 3D objects / 295 mesh / 27 600 tris); far end visibly
  dimmer, overhead still faintly lit. Tests:
  `airport_lights::settings::tests::*`,
  `airport_lights::tests::the_angle_table_and_distance_reduction_shape_the_intensity`,
  `fgviewer::airport_lights::tests::the_angle_table_and_distance_coefficient_come_from_the_tree`,
  launcher `airport::tests::*`; `/api/airport` GET/POST verified with a temp
  `XDG_CONFIG_HOME` (file written, live push). Workspace tests/clippy/
  check-size/check-layers/smoke/airport-lights-check clean.

### 2026-12-31 (sixty-ninth pass, C237): visible angle response with the UFO

- Reported: *"non vedo gli effetti dell'angolo di vista per le luci, sto
  usando l'UFO, ma dovrebbe essere la stessa cosa essendo esso un punto di
  vista"*. The response was computed from the camera eye (so the UFO, as any
  viewpoint, is covered), but the old defaults (runway beam 18°, fade over
  another 18°) kept the whole view inside full intensity: the maintainer's
  UFO was ~760 m above the field at 3.4 km (elevation ~12.6° < 18°), and the
  transition was spread over 18–36°.
- Narrower regulatory defaults (schema version 2): runway 10°/floor 0.12,
  approach 8°/0.08, PAPI 10°/azimuth 10°/0.05, REIL and wig-wag 10°/0.06,
  helipad 18°/0.12; the fade to the local floor now happens over half a beam
  width, so climbing/descending over the runway visibly changes intensity
  while the faint floor keeps lights readable from above. Existing
  `airport-lights.json` v1 files whose angle rows still equal the old
  defaults are migrated on load, preserving user-customised rows, distance
  coefficient and selected intensity state.
- Measured LOWI night 1000×700 with the new defaults: bright pixels 2.24% ->
  1.11% (from 4.04% before C236), lights still visible along the runway and
  dimmer at distance. Tests: `airport_lights::settings::tests::*`,
  `fg-launcher::airport::migration_tests`, workspace/clippy/check-size/
  check-layers/`airport-lights-check.sh` clean.

### 2026-12-31 (seventieth pass, C238): PAPI colours follow the viewing angle per ICAO

- Requested: *"le luci PAPI devono cambiare di colore in funzione dell'angolo
  di vista come da normativa IATA verifica la normativa e gestisci i PAPI
  correttamente"*. Verified the standard (ICAO Annex 14 Vol. I §5.3.5 / FAA
  AIM 2-1-2: PAPI-4 transition angles 20' apart, glide path midway between
  the middle two: glide -30', -10', +10', +30'; unit white above its
  transition, red below: 2 white/2 red on path, 1/3 below, 3/1 above, 4 red
  well below, 4 white well above; horizontal coverage ±10°). IATA is not the
  PAPI regulator; the ICAO/FAA tables are used.
- `AirportLights::poses_with_settings` now computes each PAPI/VASI box's
  colour from the **scene eye** (the viewpoint, so UFO/cockpit/orbit camera
  all work), projected onto the vertical plane through the lamp's approach
  aim (`lamp.aim`), instead of the coarse geodetic aircraft position; the
  geodetic viewer remains as fallback. The angle table's PAPI row (beam,
  azimuth, floor) still applies to intensity/visibility.
- New test `airport_lights::tests::papi_follows_the_icao_four_colour_states_from_the_view_angle`:
  0 white at 2.0°, 1 at 2.7°, 2 at 3.0° (glide), 3 at 3.3°, 4 at 4.0°.
  Existing geodetic PAPI test kept; workspace tests/clippy/check-size/layers/
  airport-lights-check clean. Docs: `docs/airport-lights.md` PAPI section.

### 2026-12-31 (seventy-first pass, C239): [Airport] switch for lights always on by day

- Requested: *"le luci di pista, le PAPI e quelle del sentiero di avvicinamento
  si spengono con il giorno, in realtà posson essere comandate dalla torre
  ... normalmente le lascerei accese ... metti uno switch in Airport per
  attivare tale stato"*.
- New `always_on` boolean in `airport-lights.json` (schema version 3, default
  **true**), with checkbox **Luci sempre accese (giorno e notte)** in the
  [Airport] tab and live property
  `/sim/rendering/airport-lights/always-on`. `light_gate`: with `always_on`
  the gate is 1 by day too; with it off the lights still turn on at night or
  below 5 km visibility. Formal tower/PCL radio activation remains declared
  unsupported; the switch/property is that state (scripts/tower command can
  write it).
- Migration v2 → v3 sets `always_on = true` keeping all other values; v1 → v2
  beam migration still runs. Verified day LOWI 800×560: default on vs
  `always-on=0` differs in 9535 pixels (max diff 201); night check unchanged
  (279 objects, 295 mesh, 27600 tris, 1.11% bright pixels). Tests:
  `fgviewer::airport_lights::tests::day_night_visibility_brightness_and_tower_switch_gate_the_lights`,
  `fg-launcher::airport` migration/props (23 props now); workspace/clippy/
  check-size/check-layers/smoke/airport-lights-check clean.

### 2026-12-31 (seventy-second pass, C240): replaceable 3D fixture models folder

- Requested: *"trovi in rete dei modelli 3D delle luci di pista? per le
  laterali sono presenti nel G91R1B vanno poi inserite dentro gli oggetti
  standard dell'aeroporto in una apposita cartella in modo che possano essere
  facilmente sostituite o aggiornate"*.
- New `assets/airport-lights/` installation folder with `README.md`
  (filenames per fixture family, AC3D axes/origin conventions, licence notes)
  and new `fg-assets/src/airport_lights/models.rs`: `LightModels` loads
  AC3D models (`edge.ac`, `edge-grass.ac`, `centerline.ac`, `threshold.ac`,
  `papi.ac`, `vasi.ac`, `approach.ac`, `flasher.ac`, `reil.ac`, `wigwag.ac`,
  `helipad.ac`); missing files fall back to the procedural 3D fixture. Search:
  `FG_AIRPORT_LIGHTS_DIR`, cwd `assets/airport-lights`, executable ancestors.
  Model axes X south/Y east/Z up, origin at base; generator merges the model
  into the structure mesh and puts the emissive glow sphere at `top_m`.
- Copied the G91-R1B_HD lateral models unmodified: `LEMIR14.ac` -> `edge.ac`
  (3312 verts, 1104 tris, 0.41 m) wired to runway edge lights; `LEMIR-Cone.ac`
  -> `edge-grass.ac` (4200 verts, 1400 tris, 0.66 m) loaded, grass surface
  selection not wired yet. All other fixture types support a model file if
  present, procedural fallback otherwise. No web models fetched (licence/
  scale/axis uncertain); FG's own `Models/Accessories/RunwayLights` is the
  vetted source.
- `fgviewer/src/airport_lights.rs` loads `LightModels::load_default()` and
  logs the model count; `build_with_models` used for the airport set.
- Measured LOWI night 1000×700 with edge.ac: 279 3D objects, 295 mesh,
  **100 260 triangles**, 1.11% bright pixels; window 60.2 fps / 16.7 ms
  (geometry 2.26 ms). Test
  `airport_lights::tests::replaceable_models_folder_loads_the_g91_edge_lamp_and_falls_back`
  (LEMIR14 loads, bounds, +1000 triangles over procedural, missing-folder
  fallback); workspace/clippy/check-size/check-layers/`airport-lights-check.sh`
  clean.

### 2026-12-31 (seventy-third pass, C241): per-light model table with usage types

- Requested: *"in airport per le singole luci crea un metodo di caricamento del
  file 3D che mostra la luce ed il tipo di uso: aeroporto in erba, cemento,
  tipo alto, tipo piano, nessun tipo"*.
- `LightModels` redesigned (`fg-assets/src/airport_lights/models.rs`) around
  per-entry assignments `(family, file, usage)`: usage types `erba`, `cemento`,
  `alto`, `piano`, `nessuno` (strings `ModelUse`). Selection by context:
  grass+elevated -> erba/alto/cemento; paved+elevated -> cemento/alto/erba;
  flat -> piano/cemento; nessuno disables. `load_from_tree` reads the launcher
  properties `/sim/rendering/airport-lights/models/{count,<i>/{light,file,use-type}}`;
  search order: `FG_AIRPORT_LIGHTS_DIR`, user folder
  `~/.config/fgfs-renderer/airport-lights/`, cwd and exe-ancestor
  `assets/airport-lights`. Builder uses `place_model(family, grass, elevated, …)`
  for every fixture family; runway edge picks grass from `Runway.surface`
  (turf/dirt/gravel/lakebed).
- Launcher `airport-lights.json` schema v4 with `models` table (default:
  edge/edge.ac/cemento, edge/edge-grass.ac/erba, others nessuno), migration
  v3->v4, sanitising, 57 model properties; `POST /api/airport/model` saves an
  uploaded `.ac` (basename sanitised, ≤8 MB) into the user folder; [Airport]
  tab gets the per-light table (select family, file name, usage type, file
  upload, add/remove rows) with live push. Viewer `models_signature` rebuilds
  the airport set when the table changes; live model change tested with props
  (`models/count=1, edge=edge.ac, cemento` -> 1 104-tri model loaded).
- Measured LOWI night unchanged: 279 3D objects, 295 mesh, 100 260 triangles,
  1.11% bright pixels, 60.2 fps / 16.7 ms. Tests: launcher v4 migration/props,
  asset model/selection tests, viewer signature/gate tests; workspace,
  clippy, check-size/check-layers, smoke and airport-lights-check clean.
