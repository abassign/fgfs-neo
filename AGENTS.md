# Regole per lo sviluppo AI-assisted di `fgfs-neo`

Questo è il nuovo ambiente Rust del progetto. Le regole valgono per ogni
agente/persona che tocca il codice.

## Language

**All project artefacts are written in English**: documentation (including
titles), code comments, log messages, commit messages, identifiers and test
names. The project is going public on GitHub. Chat with the maintainer can stay
in Italian.

## Missione

Renderer 2026 per FGFS, **ibrido**: il simulatore (JSBSim, Nasal, property
tree, meteo, navdata) resta FG; il rendering è un processo Rust con wgpu.
Obiettivi: ≥120 fps a 1440p su 7900 XTX, CPU/GPU frame <8 ms, streaming,
mondo double-precision, pipeline GPU-driven. Riferimento:
`docs/renderer-2026.md`.


## Principio: riprodurre il motore, non l'aereo

(Regola fissata dall'utente, vale per ogni feature.)

Il progetto **riproduce il motore di FlightGear** (fisica, property tree, Nasal,
comandi, menu, dialoghi, meteo, …) e deve restare **compatibile con gli aerei
così come sono**: FG ha centinaia di aerei nel repository e ogni aereo è dato,
non codice nostro.

Conseguenze pratiche, obbligatorie:

- **Niente scorciatoie per-aereo.** Se un aereo ha bisogno di qualcosa, si
  implementa il meccanismo FG (stesso nome di proprietà, stesso comando, stesso
  file dati): `Systems/*.xml`, `<menubar>`, `Dialogs/*.xml`, `<animation>`,
  `-set.xml`. Mai codice Rust che "fa la stessa cosa" per quel modello.
- **Si leggono i dati di FG**, non si riscrivono: `$FG_ROOT/gui/menubar.xml`,
  `Translations/<lang>/*.xml`, i dialoghi PUI, i file JSBSim dell'aereo.
- **Il modello dell'aereo non si tocca.** `~/fgfs-airplane/**` resta la fonte di
  verità (usata anche da FG): se serve una variante, si scrive in una copia
  (cache del renderer) o in un overlay documentato, mai nell'originale.
- **I meccanismi dell'aereo si usano, non si affiancano**: l'avviamento motore
  del G91 passa dal suo menù → `sim/G91/menu/command` → i suoi script Nasal. Il
  renderer esegue *quel* percorso (C74), non pilota JSBSim per conto suo.
- **Dove va la UI di FG**: in FG menu e dialoghi stanno in cima al visualizzatore;
  qui stanno **nel launcher** (già: Volo, Property; ora anche Menù). È quello lo
  spazio delle funzioni "di sistema" — menù, dialoghi, meteo, impostazioni — e
  delle voci che aggiunge l'aereo.
- Se un comportamento di FG non è implementabile subito, si dichiara
  (`Unsupported(…)` nei comandi, log esplicito): niente fallimenti silenziosi.

## Regole di codice

- Rust stabile, edizione 2024, `rustfmt` e `clippy -D warnings` puliti.
- **Niente `unsafe`** senza un ADR che ne spieghi necessità e invarianti.
- **L'albero delle proprietà è il bus** (`docs/adr/0005-one-tree-many-clients.md`):
  ogni altro modulo è un client con interfaccia dichiarata e, per la scrittura,
  un sottoalbero dichiarato. Niente polling dell'albero, niente liste fisse di
  proprietà: i cambi si instradano, e chi possiede un sottoalbero è scritto in
  una tabella.
- **Architettura: `docs/adr/0004-modular-architecture.md`**. Un crate = una
  responsabilità, un file = un meccanismo. Le dipendenze ammesse sono nella
  tabella dell'ADR e verificate da `scripts/check-layers.sh`.
- `fg-scene` resta indipendente dal renderer (niente wgpu/OSG).
- `fg-assets` produce solo `fg-scene`; i loader non conoscono wgpu.
- **Ogni meccanismo sta dietro una porta** (`trait`) con un adattatore finto per
  i test; il trasporto (processo JSBSim, websocket FG, in-process) non deve mai
  comparire nel codice dell'applicazione.
- **File: soft 500 righe, hard fail a 700** (`scripts/check-size.sh`). Un file
  che supera il limite si spezza per meccanismo, non si rinomina.
- **Ogni modulo inizia con l'intestazione-contratto**: riferimento FG, contratto
  (input/output/invarianti), test che lo verifica, elenco di ciò che non è
  supportato. È normativa, non commento.
- **Niente percorsi di proprietà FG come stringhe sparse**: si nominano una volta
  in un modulo `paths`/`names` del crate proprietario, con il file FG di
  provenienza.
- **Ordine di inizializzazione = quello di FG**: prima i file di proprietà, poi
  le proprietà che l'FDM dichiara, poi il Nasal (`fg_init.cxx`: *"Initialize the
  Nasal interpreter. Do this last"*). Sbagliarlo dà `getprop` → `nil` dove FG dà
  un numero, e in Nasal `nil` in aritmetica è un errore, non 0. Regola,
  misure e trappole in `docs/property-tree.md` §2.b.
- **I workaround vivono in `compat/`, non accanto al meccanismo**, con una voce in
  `docs/compat-ledger.md` (perché, misurato, test, condizione di rimozione).
- **Le cache si azzerano prima di un A/B** (`./scripts/reset-cache.sh --all`,
  sposta, non cancella): sei cache nascondono sei classi di regressione, e la
  più insidiosa è `*-unrunnable.txt` di JSBSim. In dettaglio `docs/backlog.md`
  §"Cache: cosa azzerare, e quando"; per non toccare il profilo vero di FG:
  `FG_HOME=/tmp/fg-home`.
- **I test dei port sono contract test** (`tests/contract_*.rs`), eseguiti da ogni
  adattatore, con fixture registrate: mai dipendenti da FG/JSBSim vivi.
- `fg-render` è l'unico crate che parla con wgpu; il backend deve restare
  sostituibile (wgpu oggi, ash/Vulkan se servono mesh shader).
- Niente OSG/OpenGL nel nuovo codice. FG/OSG si toccano solo per il bridge
  (F2) e con snapshot.
- Dati orientati alle prestazioni: array/SoA per la GPU, niente gerarchie
  profonde nel hot path.
- Ogni feature nuova: test unitario + (se visiva) screenshot deterministico.
- Ogni ottimizzazione: misura prima/dopo (frame CPU/GPU, draw call, memoria).
- **Never absolute `f32` kilometres away from the origin**: the scene is shifted
  close to the camera in `f64` (floating origin). 0.2 mm panel layers are not
  representable at 1,300 m; symptom: surfaces swapping while moving the camera.
  Details and traps: `docs/world-precision.md`.
- Errori con `anyhow`/`thiserror` e contesto (`with_context`), niente `unwrap`
  nei percorsi utente.
- Log con `log`/`tracing`, mai `println!` nel renderer.

## Workflow AI

1. Leggi `README.md`, `docs/adr/` (in particolare 0004), il punto F corrente di
   `docs/renderer-2026.md` e **`docs/troubleshooting.md`**: cerca il sintomo fra
   le problematiche già incontrate prima di indagare da capo. Prima di toccare
   un file, leggi la sua intestazione e `docs/compat-ledger.md`: se il
   comportamento che vuoi cambiare è un workaround censito, la condizione di
   rimozione è scritta lì.
2. Scrivi prima il criterio di accettazione (test, screenshot, numero).
3. Implementa la modifica più piccola che lo soddisfa.
4. `cargo fmt`, `clippy`, `test`, `scripts/smoke.sh`.
5. Confronta lo screenshot con `assets/reference/` e aggiorna il riferimento
   **solo** se il cambiamento è voluto.
6. Documenta in `README.md`/`docs/` e, se è una decisione, in `docs/adr/`.
   **Ogni problema risolto va annotato in `docs/troubleshooting.md`** (sintomo,
   causa misurata, file/proprietà, verifica, trappole) e le voci esistenti vanno
   aggiornate se il comportamento cambia: è la memoria condivisa per accelerare
   la diagnosi successiva.
7. Niente refactor non richiesti, niente dipendenze in più senza motivo.

## Comandi

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
./scripts/smoke.sh
./scripts/nasal-diff.sh        # dopo ogni modifica a fg-nasal / bindings
./scripts/nasal-bench.sh       # prestazioni: C contro Rust, stesso sorgente
./scripts/nasal-parse.sh       # copertura del parser sui .nas veri
./scripts/reset-cache.sh       # cosa azzerare (ed elenco); --all sposta in /tmp
./scripts/precision-check.sh   # only if you touch cameras/transforms (C97)
./scripts/taa-motion-check.sh  # only if you touch TAA/cameras: ghosting in motion (§9)
./scripts/bloom-check.sh      # only if you touch the HDR chain: the glow must stay local (C171)
./scripts/lights-check.sh     # only if you touch lighting: no light dropped, cabin lit (C175)
```

## Budget di riferimento (F1)

| voce | target |
|---|---|
| CPU frame (scene prep + submit) | < 8 ms |
| GPU frame (1440p, LOWI + G91) | < 8 ms |
| draw call visibili | < 2.000 (poi meshlet/indirect) |
| memoria GPU scena LOWI | < 2 GB |
| stutter | 0 frame > 33 ms dopo il caricamento |
