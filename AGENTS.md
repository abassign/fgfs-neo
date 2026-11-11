# Regole per lo sviluppo AI-assisted di `renderer/`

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
`../docs/renderer-2026.md`.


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
- `fg-scene` resta indipendente dal renderer (niente wgpu/OSG).
- `fg-assets` produce solo `fg-scene`; i loader non conoscono wgpu.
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

1. Leggi `README.md`, `docs/adr/` e il punto F corrente di
   `../docs/renderer-2026.md`.
2. Scrivi prima il criterio di accettazione (test, screenshot, numero).
3. Implementa la modifica più piccola che lo soddisfa.
4. `cargo fmt`, `clippy`, `test`, `scripts/smoke.sh`.
5. Confronta lo screenshot con `assets/reference/` e aggiorna il riferimento
   **solo** se il cambiamento è voluto.
6. Documenta in `README.md`/`docs/` e, se è una decisione, in `docs/adr/`.
7. Niente refactor non richiesti, niente dipendenze in più senza motivo.

## Comandi

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
./scripts/smoke.sh
./scripts/precision-check.sh   # only if you touch cameras/transforms (C97)
```

## Budget di riferimento (F1)

| voce | target |
|---|---|
| CPU frame (scene prep + submit) | < 8 ms |
| GPU frame (1440p, LOWI + G91) | < 8 ms |
| draw call visibili | < 2.000 (poi meshlet/indirect) |
| memoria GPU scena LOWI | < 2 GB |
| stutter | 0 frame > 33 ms dopo il caricamento |
