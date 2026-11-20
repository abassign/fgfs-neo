# Nasal in Rust — il motore che "regola" i modelli

Il renderer non può limitarsi a leggere `<animation>`: in FG sono gli **script
Nasal** dell'aereo a decidere gran parte dei valori che poi le animazioni
consumano. Sul G91, delle 520 proprietà distinte citate dai modelli:

| chi le produce | n. prop |
|---|---|
| JSBSim `systems/gauges/*` (aghi e spie) | 193 |
| JSBSim `systems/*` (impianti) | 186 |
| Nasal dell'aereo (`sim/G91/*`: livree, parti, pilota) | 80 |
| FG core (`controls/*`, `gear/*`, `sim/*`) | 29 |
| JSBSim FCS/carrello/motore | 25 |
| altro | 7 |

Tenere FG come autorità (`--fg`, snapshot httpd) copre tutto ma lega il
renderer al simulatore. Convergere in Rust richiede due pezzi:

1. **`fg-nasal`** — l'interprete (questo documento);
2. **`fg-props`** — l'albero delle proprietà con listener/alias (milestone M2),
   più i binding FG (`setprop`, `getprop`, `settimer`, `setlistener`, `std`,
   `props`, `io`, `aircraft`), che sono il ponte fra i due.

## 1. Come è fatto l'interprete

Porting di `simgear/nasal` (LGPL-2.1-or-later, come il resto del progetto),
con la stessa semantica ma una rappresentazione diversa:

| FG (C) | Rust | note |
|---|---|---|
| `lex.c` | `crates/fg-nasal/src/lexer.rs` | stessi lessemi, `#` commenti, stringhe `'`/`"`/backtick, `0x`/`0o`, esponente |
| `parse.c` + `codegen.c` | `src/parser.rs` + `src/ast.rs` | **AST valutato** invece di byte-code (`code.h`): stessa precedenza, niente VM |
| `code.c` (VM) | `src/interp.rs` | `boolify`/`numify`/`stringify`, scope per chiamata, chiusure per riferimento |
| `lib.c` | `src/builtins.rs` | 44 native + `print`: stessi nomi, stessi messaggi d'errore |
| `string.c` | `src/num.rs` | formattazione numerica a **16 cifre significative** (`str(0.1+0.2)` = `"0.3"`) |
| GC (`gc.c`) | `Rc<RefCell<…>>` | niente raccolta dei cicli: accettabile per script di durata limitata |

Semantica ripresa alla lettera (sono le cose che fanno la differenza nei
modelli):

- **`and`/`or` restituiscono l'operando**, non un booleano; `truthy` è
  `boolify` (nil, 0, `""`, vettore/hash vuoto = falso);
- **le funzioni restituiscono l'ultimo valore del corpo**: `func() { var y = 2; }()`
  vale 2, `func(a) if (a) 7 else 8` vale 7 o 8;
- **`~`** concatena stringhe *o vettori*; unario `~x` è la negazione bit a bit;
- `==` confronta numericamente anche `1` e `"1"`; vettori/hash/funzioni per
  identità;
- **lo scope esiste solo per chiamata** (`if`/`for`/`while` non creano namespace);
- `var` è un **operatore di prefisso** (vale il valore assegnato: si usa in
  `if ((var x = f()) != nil)`), con spacchettamento `var (a, b) = vettore`;
- **`return` come espressione** (`a or return;`), usato molto negli aerei;
- **argomenti con nome** `f(nome: valore, …)`: l'hash diventa il namespace della
  chiamata (`OP_FCALLH`), con `Missing arg: X` per gli obbligatori mancanti;
- `func` ha **corpo facoltativo** e può essere una sola istruzione
  (`func(a, b) a > b ? a : b`), e `func` senza corpo è una dichiarazione vuota;
- variadico nella forma di FG `func(a, b...)`;
- `size`/`substr`/`index` lavorano sui **byte**, non sui caratteri;
- `split(delimitatore, stringa)` (ordine di `lib.c`!), `find(ago, pagliaio)`,
  `sort(vettore, comparatore)` che **restituisce un nuovo vettore**.

Differenze note:

- `keys()` di un hash segue l'ordine di **inserimento** (in FG dipende dalla
  tabella hash in C, quindi non è un contratto) — così i test sono riproducibili;
- `caller()` restituisce un vettore vuoto (in FG serve al debug);
- niente `...rest` in testa alla lista (`func(...r)`) come nel C: FG usa la forma
  postfissa `func(a, r...)`; entrambe sono accettate;
- restano fuori, per ora: stringhe triple (`"""…"""`, che in FG sono stringhe
  adiacenti concatenate), `foreach (k; var v; lista)`, `while (inizio; cond)`.

## 2. Verifica: confronto differenziale con il C

L'oracolo è `nasal-bin`, compilato dai sorgenti in `simgear/simgear/nasal`
(nessuna dipendenza oltre a libc/pthread/m):

```bash
./scripts/nasal-diff.sh        # corpus test/nasal/*.nas: stdout + exit code
./scripts/nasal-parse.sh       # copertura del parser sui .nas veri
BUILD=1 ./scripts/nasal-diff.sh   # ricompila l'oracolo dai sorgenti
```

Stato al primo giro:

| misura | risultato |
|---|---|
| corpus semantico (`test/nasal/*.nas`, 6 file) | **6/6 identici al C** (stdout + codice d'uscita) |
| `.nas` degli aerei + `fgdata/Nasal` (455 file che il C accetta) | **445/455 parsati** (97.8%) |
| test unitari `cargo test -p fg-nasal` | 19 |

I 10 file che restano usano costrutti marginali (stringhe triple, `while`
a due parti, `foreach` a tre parti, una riga di un copione rotto).

Dimensione del porting: ~4.000 righe Rust in `crates/fg-nasal` (contro ~7.500
righe di C, che includono GC, threading, iolib/unixlib/utf8lib non portati).

## 3. M2 (fatto): `fg-props` + binding FG

**`crates/fg-props`** — albero delle proprietà tipo `SGPropertyNode`:

- quattro tipi (`bool`, `int`, `double`, `string`) con le conversioni di FG;
- percorsi con indici (`a/b[2]/c`), creazione su richiesta, **alias**
  (`<alias>`, risolti in lettura e scrittura, con protezione dai cicli);
- `include="…"` dei file di proprietà (FG li fonde sul posto);
- **listener** e coda dei cambi (`drain_changes`);
- `flatten()` per il livello animazioni (che lavora ancora su `PropMap`).

**`crates/fg-assets/src/nasal_host.rs`** — il ponte con l'interprete:

| FG | qui |
|---|---|
| `setprop`, `getprop`, `setlistener`, `removelistener` | `Host::call` |
| `props.globals`, `props.Node.new/wrap`, nodi con `getValue`/`setValue`/`getChildren`/`initNode`… | ghost `props.Node` (`Host::member`) |
| `settimer`, `maketimer`, `Timer.start/stop/restart`, `singleShot` | `Timer` + `tick` |
| `io.include` (sincrono, come FG), `io.read_properties`, `io.stat` | `Host::take_scripts` |
| modulo `math` (`abs`, `pow`, `round`, `log`, `cos`, `sin`, …) | `math_module()` |
| `<set-file>`: default delle proprietà + script `<nasal>` | `find_set_file`, `load_aircraft_defaults`, `nasal_scripts` |

Il ciclo è quello di FG: proprietà → listener/timer → animazioni. L'host però
**non rientra** nell'interprete: accoda le callback (`take_callbacks`) e le
esegue `Interp::pump`, così non ci sono prestiti rientranti; `io.include` è
l'eccezione (sincrono, perché gli script includono definizioni e le usano
subito).

Sul G91 l'avvio esegue **23 script** (set_livery, init, menu, store, luci,
starter, gauge…) con **4 errori** residui (`canvas`, `modules`, `DelayTime`,
`std`), e mette in albero **878 proprietà**: la conseguenza visibile è che i
pezzi condizionati dalla livrea (`PANR1`, `advanced_gauges`, `id`) compaiono
come in FG — il numero di mesh nascoste passa da 795 a **543** e la copertura
del canopy si chiude.

```bash
# regia Nasal attiva (default), senza FlightGear
./target/release/fgviewer --obj /tmp/fgviewer-test-lowi.obj --aircraft .../G91-R1B.xml \
  --aircraft-root .../G91-R1B_HD --fgdata "${FG_ROOT:-../install/flightgear/fgdata}" \
  --at 47.2588,11.3309,640,80 --focus 47.2588,11.3309,640 --distance-m 7 \
  --yaw 300 --pitch=-35 --out /tmp/g91.png --width 1600

--no-nasal              # per bisecare: solo i default del -set.xml
--dump-props PANR1      # stampa le proprietà che contengono "PANR1"
--set <file>-set.xml    # set-file esplicito
```

## 3.bis M3 (fatto in parte): una sola sorgente di proprietà

Le animazioni non leggono più una `PropMap` piatta: `fg-assets::anim` e
`live::evaluate` prendono `&fg_props::Tree`. La catena diventa:

```
-setsim/-set.xml ──► fg_props::Tree ──► <animation>, <condition>, <model><condition>
script Nasal ─────►        ▲
snapshot FG (--fg) ────────┘  (sovrascrive, è autorevole)
--prop … ──────────────────┘  (override espliciti, vincono su tutto)
```

`fg-assets::prop_bridge` fa le conversioni (`tree_from_map`, `overlay`,
`map_from_tree`): `fg-sim` continua a parlare il formato "di filo" del httpd,
ma nel renderer esiste **un solo** stato.

Nella finestra interattiva, quando FG non è collegato, `App::pump_nasal` fa
avanzare timer e listener a ogni frame e rivaluta le animazioni sull'albero
aggiornato (stesso ruolo del loop di FG).

## 3.ter `--nasal-core`: i moduli core di fgdata (in corso)

`fgdata/Nasal/loadpriority.xml` elenca i moduli che FG carica all'avvio:
`props.nas`, `globals.nas`, `math.nas`, `string.nas`, `io.nas`, `std.nas`,
`debug.nas`, `modules.nas`, …. Sono **script Nasal veri**: `--nasal-core` li
esegue nell'ordine dichiarato (opt-in, non è il default).

Cosa è stato necessario (`crates/fg-assets/src/nasal_props_low.rs`):

- le **32 primitive** di `nasal-props.cxx` (`_globals`, `_getValue`, `_setValue`,
  `_setValues`, `_setIntValue/_setBoolValue/_setDoubleValue/_toggleBoolValue`,
  `_adjustValue`, `_getChild/_getChildren/_addChild/_addChildren`,
  `_removeChild/_removeChildren/_removeAllChildren`, `_setChildren`,
  `_getNode`, `_new`, `_getType/_getName/_getIndex/_getParent/_equals/_location`,
  `_isNumeric/_isInt`, `_getAttribute/_setAttribute`, `_alias/_unalias/_getAliasTarget`),
  con la convenzione di FG: primo argomento = ghost del nodo, secondo = vettore
  di argomenti, `MOVETARGET` per il percorso relativo iniziale;
- le **estensioni di `NasalSys.cxx`**: `_setlistener`, `makesingleshot`,
  `logprint`, `systime`, `resolvepath`, `finddata`, `directory`, `srand`,
  `abort`, `_cmdarg`, `_fgcommand`, `addcommand/removecommand`, `_interpolate`;
- le **costanti di log** (`LOG_DEBUG`, `LOG_WARN`, …) e `globals` come **hash
  dei moduli**;
- il caricamento **come modulo** (`Interp::run_module`): le variabili di
  `Nasal/string.nas` diventano i membri di `globals.string`, come fa
  `FGNasalSys::loadModule` — è quello che serve a `globals.string.replace`;
- `caller()` vero (`[locals, func, sorgente, riga]` con pila delle chiamate) e
  le funzioni di `mathlib` anche come **globali** (`ln`, `abs`, `pow`…: gli
  aerei le usano senza `math.`).

Stato: su 14 moduli nella lista, **8 si caricano**; restano 6 errori residui
(`stat` globale, un `setlistener` di `debug.nas`, un valore non scalare in
`modules.nas`). Finché non sono a posto il default resta il `props`/`io`/`std`
Rust: gli aerei funzionano e `--nasal-core` serve a misurare quanto manca.

## 3.quater Animazioni: `locked-track` e `dist-scale`

Entrambe erano nell'elenco "non valutate"; ora ci sono (`anim.rs` + `live.rs`):

- **`<locked-track>`** (`simgear/scene/model/SGTrackToAnimation.cxx`): ruota
  l'oggetto attorno a `lock-axis` (per `center`) perché `track-axis` punti al
  `target-center` dell'oggetto `target-name`. Serve un **secondo passaggio** in
  `LiveModel::evaluate`: la posizione del target dipende dalle sue animazioni,
  quindi si risolve dopo aver posato tutte le mesh (`resolve_locked_tracks`).
  Non è implementata la variante a 2 DOF (`slave-name`/`root-length`), che
  negli aerei in uso non compare. Sul G91: **18 casi** (leva del freno aria,
  hook delle stive), e non compare più il log "animazioni non valutate".
- **`<dist-scale>`** (`SGDistScaleAnimation` di animation.cxx): scala uniforme
  `factor * dist(center, occhio) + offset` limitata a `[min,max]`, attorno a
  `center`. L'occhio arriva in `EvalCtx` in **spazio modello** (`fgviewer` lo
  calcola da `aircraft_model⁻¹ * camera.eye`); senza occhio (render statico o
  `--bake-anim`) la scala resta 1.

## 3.quinquies `<submodel>` e valori JSBSim

**`<submodels>`** (`crates/fg-assets/src/submodels.rs`, porting semplificato di
`SubmodelSystem.cxx`): definizioni lette dal set-file (anche dagli `include=`),
innesco su **fronte di salita** di `<trigger>`, `<delay>`, `<repeat>`,
`<life>`, `<speed>`, `<offsets>` + yaw/pitch/roll di lancio, `<slaved>`.
Fisica semplificata: gravità costante, niente vento/aero/buoyancy/collisioni.
Il renderer carica una volta i modelli delle istanze e disegna una `DrawGroup`
per istanza:

```bash
# cannoni del G91 che sparano (17 istanze attive dopo 2 s simulati)
fgviewer … --prop ai/submodels/trigger=1 --submodel-time 2
```

**Valori JSBSim senza JSBSim**: `--save-props <file>` scrive l'albero delle
proprietà (da `--fg`, quindi con tutti i valori del FDM: aghi, spie, impianti)
e `--props-file <file>` lo rigioca. `test/props-dump.sh` fa il dump da un FG
acceso. È la strada per render deterministici "come in volo" senza dipendere
da un simulatore vivo; un daemon che linka `libJSBSim` resta l'alternativa
lunga (M4).

## 3.sexies Ispettore delle proprietà (tab "Property" del launcher)

La tab **Property** del launcher (`crates/fg-launcher`) mostra l'albero delle
proprietà dell'aereo selezionato con la stessa "regia" del renderer (default
del `-set.xml` + script Nasal, cache per aereo) come **albero collassabile**
(rami `▸`/`▾`, Espandi/Comprimi, conteggio per ramo, solo i rami aperti nel DOM,
area a tutta altezza finestra con scroll), permette di filtrare per percorso,
modificarne i valori e aggiungerne di nuovi. Le modifiche sono
override `--prop` passati al render successivo; per non rompere il `Send`
dell'`Arc<Shared>` fra i thread HTTP la cache tiene **stringhe**
(`percorso → (tipo, valore)`) e non l'albero, che vive solo durante il
caricamento.

## 4. Cosa manca

**M3 — unificare XML e Nasal** (prossimo)

- `fg-assets::anim` oggi legge una `PropMap` piatta: va sostituita dall'albero
  (`fg-props`), così `<condition>`, `<model><condition>`, `<animation>` e
  `setprop` vedono gli stessi valori;
- implementare `locked-track` (freno aria, hook stive) e `dist-scale` (LOD);
- `<submodel>` (chute, fumo, reti) e `<systems>`: stessa sorgente di proprietà;
- binding di basso livello `_…` di `nasal-props.cxx` per eseguire i moduli core
  di fgdata (`props.nas`, `globals.nas`, `io.nas`, `std.nas`, `modules.nas`) e
  togliere le ultime differenze fra il nostro `props` e quello di FG.

**M4 — caricare l'aereo senza FG**

- `-set.xml`: `<sim>` (default), `<nasal>` (`<file>`/`<script>` con ordine di
  esecuzione), `<model>`, `<aircraft-data>`;
- esecuzione degli script di avvio (`set_livery.nas`, `Canopy`, …) → le
  proprietà `sim/G91/liveries/active/*` che oggi mancano e che fanno comparire
  copertura canopy, pilota, strumenti e carichi giusti.

Con M4 il comando diventa: `fgviewer --aircraft … --props-from-aircraft`, senza
`--fg`; `--fg` resta per l'A/B e per il volo live.
