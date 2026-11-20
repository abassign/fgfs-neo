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

| misura | risultato (2026-11-20) |
|---|---|
| corpus semantico (`test/nasal/*.nas`) | **15/15 identici al C** (stdout + codice d'uscita) |
| `.nas` degli aerei + `fgdata/Nasal` (511 file) | **510/511 parsati**; l'unico rifiutato (`canvas/gui/widgets/Frame.nas`, `func(;)`) è rifiutato **anche dal C** |
| test unitari `cargo test -p fg-nasal` | 19 |

I sette costrutti che mancavano sono implementati e fissati dai corpus 07-15
(ognuno verificato con l'oracolo prima e dopo): argomenti saltati `f(1,,3)`,
assegnamenti composti (`var x -= e`), etichette di ciclo
(`while (ETICHETTA; cond)`, `for (ETICHETTA; …)`), stringhe triple, letterali
stringa **adiacenti** (`"ab" "cd"`), corpo vuoto (`if (x)` senza istruzioni),
`()`/`return()`, e cicli in posizione di espressione (`var x = foreach (…) …`).

Due divergenze note, misurate:

- `break(ETICHETTA)` in questa Nasal **non si risolve** (`codegen.c`:
  "bad break/continue label"); noi la risolviamo. È un sovrainsieme che nessuno
  script usa (il corpus 09 non lo contiene, perché l'oracolo lo rifiuta);
- il **valore** che un ciclo-espressione lascia nel `var` non è specificato in
  modo utile (il C a volte lascia nil, a volte no): il corpus 15 copre la sola
  forma che gli script usano davvero (`weather_scenario.nas`, con un `return`
  dentro il ciclo).

### 2.b Prestazioni (misurate, non stimate)

`./scripts/nasal-bench.sh` esegue **lo stesso sorgente** nei due interpreti e
riporta il migliore di N giri (`REPS`). Numeri su questa macchina (7900X3D,
rilascio, 2026-11-20), prima e dopo il lavoro di ottimizzazione:

| benchmark | C (ms) | Rust prima | Rust dopo | C/Rust dopo |
|---|---:|---:|---:|---:|
| 200 000 chiamate di funzione | 39 | 127 | 78 | 1.53 |
| 300 000 iterazioni con rami | 25 | 108 | 74 | 2.96 |
| 20 000 insert/lookup su hash | 9 | 18 | 15 | 1.67 |
| 50 000 append + 100 000 iterazioni | 11 | 38 | 26 | 2.36 |
| 20 000 concatenazioni di stringhe | 4 | 8 | 6 | 1.50 |
| `fib(24)` ricorsivo | 17 | 59 | 35 | 2.06 |

Cosa è cambiato (ogni voce con la sua misura):

1. **Identificatori internati nel lexer**: una sola `Rc<str>` per nome distinto in
   un sorgente, così il confronto nei namespace parte da `Rc::ptr_eq`.
2. **Frame di chiamata come vettore**, non `HashMap`: 2-5 nomi, scansione lineare
   e nessuna allocazione per chiamata. Da sola: −35% complessivo
   (chiamate 127→80, ricorsione 59→45, vettori 38→24).
3. **`EvalErr` in scatola**: era 72 byte, e quel tipo è il valore di ritorno di
   **ogni** `eval`; ora `Result` sta in 40. (Miglioramento misurato: piccolo, ma
   il tipo è al centro del ciclo caldo.)
4. **`Stmt` da 168 a 88 byte** (espressioni grandi in scatola): nessun guadagno
   misurabile — l'AST era già in cache — ma memoria dimezzata e nessuna regressione:
   resta, con una guardia (`crates/fg-nasal/tests/layout.rs`) che impedisce di
   tornare indietro.
5. **LTO sottile + una codegen unit** nel profilo `release`: chiamate 80→69,
   ricorsione 45→34. Misurato anche sul renderer (`test.sh`): frame 9.3→6.5 ms,
   submit p50 2.6→2.3 ms, quindi non è un guadagno solo di Nasal.
6. **Il dirupo dei namespace grandi**: con 2 000 globali (come in `Nasal/*.nas` o
   nelle costanti di un aereo) un ciclo costava **668 ms** dove il C ne mette 49,
   perché il frame di *chunk* era un vettore con scansione lineare. Ora `Vars` è
   **ibrido**: vettore finché è piccolo, promozione a mappa oltre 64 nomi. Lo
   stesso ciclo: **41 ms** (0,8× del C).

### 2.c Locali in slot (secondo ciclo, stesso giorno)

Il passo successivo era la risoluzione statica dei locali (`OP_LOCAL` del C):
un'uscita verificata prima con l'oracolo, perché le regole di scope di Nasal
non sono quelle di C o di Rust:

| regola (misurata con `nasal-bin`) | conseguenza |
|---|---|
| `print(x); var x = 1;` → **"undefined symbol: x"** | un locale è visibile solo **dopo** il suo `var`: la tabella dei locali si riempie scendendo |
| una chiusura legge e **scrive** il locale della funzione esterna (`n += 1` dentro `func()`) | il percorso dinamico deve trovare i locali dei frame **esterni**, per nome |
| un locale ombreggia un globale | la risoluzione statica ha la precedenza |
| `var` in un ciclo | stesso slot, ridefinito a ogni giro |

Disegno: il parser tiene una pila di tabelle (`params` + `var` in ordine di
dichiarazione, per funzione) e risolve `Expr::Local(slot)` / `LValue::Slot(slot)`
per i nomi già dichiarati; il frame di una chiamata ha uno **slot array** e la
tabella dei nomi, che serve solo al percorso dinamico (chiusure). Il livello di
**chunk** resta dinamico: lì i `var` sono globali di script e il namespace è
grande (è il caso che usa la promozione a mappa).

Effetto misurato sullo **stesso** lavoro, dentro e fuori una funzione
(`test/nasal-bench/02-loop.nas` contro `07-locali.nas`):

| | C (ms) | Rust (ms) | C/Rust |
|---|---:|---:|---:|
| ciclo al livello di chunk | 25 | 78 | 3.12 |
| stesso ciclo in un corpo di funzione | 26 | 65 | **2.50** |

Cioè **−20%** quando i locali sono slot, che è la forma in cui girano gli script
veri (listener, timer, procedure). Il corpus `test/nasal/16-scope-locali.nas`
fissa le quattro regole qui sopra, compreso l'errore "undefined symbol" con la
catena `called from:` (che ora `nasal-rs` stampa come il C).

E una nota di onestà: i benchmark a livello di chunk (`01`-`06`) **non** sono
migliorati con questo passo — misurano l'altro caso. Il guadagno c'è, ma va
letto nel banco giusto.

Lettura del divario che resta (1,5-3×): il C compila in **byte-code** con una
pila di operandi contigua e un GC a copia; noi camminiamo l'AST con `Rc` e
`Box` — un `eval` ricorsivo per nodo, con il match sul tag e un salto di puntatore
per figlio. Chiudere del tutto quel divario vuol dire compilare in byte-code, che
è un progetto a sé (e il documento sceglie l'AST per manutenibilità). Il passo intermedio (risoluzione dei locali in slot) è **fatto** (2.c); il
prossimo, se servirà, è dare gli slot anche ai **chunk** di primo livello (serve
`parse` che restituisca la tabella dei locali e l'export dei moduli che legga gli
slot), oppure compilare in byte-code.

## 2.d Il bootstrap di FG: i moduli core (`--nasal-core`)

FlightGear carica `$FG_ROOT/Nasal` in due passi (`NasalSys.cxx`,
`loadScriptDirectory`): prima i file di `loadpriority.xml` (14), poi **tutti**
gli altri `.nas` della cartella, ognuno come *modulo*. Le regole che contano, e
che abbiamo scoperto una per una (misurate con l'oracolo C e con i log del G91):

| regola di FG | cosa succede se non la si rispetta |
|---|---|
| `createModule()` esegue il file in `_globals[module]`, e per il modulo **`globals`** quella entry *è* `_globals` stessa (riferimento circolare) | con un namespace separato, `values`, `min`, `max`, `cmdarg` definiti in `globals.nas` non sono simboli globali: `multiplayer.nas` muore su `values` |
| `iolib` espone `stat`, `readln` **anche** come globali (`io.nas` chiama `stat(file)`) | primo errore del core: `undefined symbol: stat` |
| `aircraft` **non è un builtin**: è il modulo `aircraft.nas` (hash con `tyresmoke_system`, `rain`, …) | uno stub nostro che restituiva `nil` lo ombreggiava: `aircraft.tyresmoke_system` → "Type func is not an object" |
| `props.Node` di fgdata tiene il ghost in `_g` e chiama le primitive come `_getNode(me._g, arg)` | senza `_g` e senza la convenzione "ghost come primo argomento" il `props.Node` scritto in Nasal non funziona |
| FG imposta `/sim/fg-root`, `/sim/fg-home` prima degli script | `modules.nas` fa `getprop("/sim/fg-root") ~ "/Nasal/modules/"`: con `nil` è "non-scalar in string context" |

Cosa è implementato (2026-11-20): il namespace condiviso per il modulo
`globals`, `stat`/`readln` globali, via lo stub `aircraft`, `/sim/fg-root` e
`/sim/fg-home` in `load_core`, `setlistener` che accetta **un nodo** oltre a un
percorso (`debug.nas` lo fa), `Node._g`.

Altre tre regole scoperte nella seconda passata (tutte con la loro misura):

| regola di FG | cosa rompeva |
|---|---|
| `createModule` **riusa** l'hash del modulo se esiste (i moduli scritti in C: `props`, `io`, `math`, `string`, `bits`, `canvas`): il file Nasal lo *arricchisce* | sostituendolo, `math.nas` cancellava `math.round` → "No such member: round" in `phi.nas` |
| `call(f, **vettore**, me, ns)` (`lib.c` `f_call`): il secondo argomento è il vettore degli argomenti, il terzo `me`, il quarto un namespace | noi passavamo il vettore come argomenti posizionali: `props.nas` fa `call(props.globals.getNode, arg, props.globals)` e `me` arrivava `nil` → `me._g` |
| un errore **dentro** una funzione si attribuisce al file in cui è definita | si riportava `std.nas` (l'ultimo `io.include`) con la riga di un commento: diagnosi inutile |

E un bug nostro, non di FG: `static_name` faceva da **seconda lista** di nomi
ammessi accanto a quella di `install`; aggiunsi `stat`/`readln` solo alla prima e
i due builtin ebbero nome **vuoto** ("funzione Nasal non legata: "). Ora il nome
si memorizza e basta, e l'ignoranza dei metodi Canvas che non disegniamo è decisa
al punto di chiamata, con il contatore `canvas_ignored` che la rende visibile.

Stato misurato (G91, `--fdm-seconds 1`), dopo le due passate:

| | script | errori | callback fallite | listener | proprietà |
|---|---:|---:|---:|---:|---:|
| default (core spento) | 22 | 4 | 1 | 32 | 2 779 |
| `--nasal-core` | 23 | 7 | 3 | **58** | **2 955** |

Quindi il core *funziona* ma non è ancora pulito. **La flag resta spenta di
default** finché quel conto non torna a 0: accenderla ora cambierebbe il
comportamento di ogni aereo senza un guadagno garantito.

Il prossimo ostacolo è **strutturale** e va deciso, non rattoppato: `caller()`
deve restituire il **namespace del chiamante**, e in FG un namespace *è un hash*
(`f_caller` in `lib.c` restituisce `frame->locals`). Da noi un frame è un
`Rc<Frame>` con slot e `vars`, non un `Value::Hash`: `fgdata/Nasal/io.nas` fa
`contains(caller()[0], module)` per non ricaricare un modulo, e senza quella
capacità `io.include` si ferma. Le due strade, da decidere in un ADR:

1. esporre il frame come **vista hash** (`Value::Hash` che condivide lo storage
   del frame) — è il modello di FG, e sblocca anche `closure`, `caller`,
   `debug.local`, `bind`;
2. tenere i due tipi e dare a `caller()` solo un hash **di sola lettura**
   costruito al volo (copia) — più semplice, ma `contains(ns, x)` e le scritture
   via `caller()` resterebbero divergenti.

Gli altri due errori del core scendono da lì: `foreach enumeration of non-vector`
in `modules.nas:346` (aspetta una lista dal namespace del chiamante) e
`No such member: list` in `view.nas:593` (cascata di `multiplayer.nas`).

## 2.e Namespace come hash (ADR 0006)

`fgdata/Nasal/io.nas` non ha una funzione per leggere un file: ha `readfile`
scritto in Nasal su `stat` + `bits.buf` + `open`/`read` + `bits.string`, e
`include` che usa `caller()[0]` come **hash** per non ricaricare un modulo. Per
questo il modello "il namespace di una funzione è un hash" (ADR 0006) non è un
lusso: è la condizione per far girare *i loro* file.

Implementato:

- `value::Hash` ha due supporti: una mappa e una **vista su un `Frame`**
  (`Hash::over_frame`), che legge i locali (slot, risolti al parse) e i `vars`
  del frame e ci scrive dentro. È una proiezione, non una copia: non possono
  divergere, e i guadagni degli slot restano (misurati: `07-locali` 2,46×);
- `Interp` porta nella pila delle chiamate il namespace del **chiamante** e la
  funzione, quindi `caller()` restituisce `[hash, func, sorgente, riga]` come
  `lib.c`; sotto il primo frame c'è il contesto globale (in FG c'è sempre);
- `bits.buf`/`bits.string` (i buffer binari, come vettori di byte) e
  `open`/`read`/`close` (handle = percorso, lettura dall'inizio): è il minimo che
  `io.nas` usa. `bits.value`/`bits.switch` (campi IEEE) rispondono "non legata",
  quindi il limite si vede.

Effetto: gli errori del core scendono da 3 a 3 ma **cambiano natura** — i primi
due sono ora dentro il codice di fgdata che gira (`io.nas:91` `bind(...)`,
`modules.nas:346`), non più su simboli mancanti. Il primo, in particolare, è
`readfile` che torna `nil` (quindi `bind(nil, …)`): il posto è stretto e
strumentato, è lì che si riparte.

Nota di onestà: la vista hash rende `Hash::iter/keys/values` **per valore**
(nessun riferimento prestabile da un `RefCell`); i consumatori raccolgono, e
`scripts/nasal-bench.sh` non mostra regressioni fuori dal rumore.

### 2.f Il resto del core (47 moduli) e i 7 che restano

`loadScriptDirectory` di FG carica, dopo i 14 prioritari, **tutti** gli altri
`.nas` della cartella (alfabetico, ognuno come modulo). Anche noi: 12 → **47
moduli**, e con loro `aircraft`, `multiplayer`, `gui`, `canvas`, `menus`, …

| | prima (solo prioritari) | ora (tutti) |
|---|---:|---:|
| moduli core eseguiti | 12 | **47** |
| listener armati | 58 | **119** |
| proprietà nell'albero | 2 955 | **3 028** |
| moduli in errore | 3 | **7** |

I 7 sono ora un elenco preciso, non un mistero:

| modulo | errore | causa |
|---|---|---|
| `modules.nas` | `foreach` di non-vettore | `io.subdirectories()`, che **non esiste** né in questo `iolib.c` né nel C++ di FG: è una funzione rimossa e il blocco in `modules.nas` è commentato «a metà» (`#var _findModules = func() {` su una riga sola, il resto vivo). Da verificare contro FG vivo; probabilmente è un difetto di fgdata |
| `view.nas` | `No such member: list` | `me.list` lo scrive `multiplayer.nas`, che dipende dall'ordine di caricamento; è una cascata |
| `aircraft.nas` | non-scalar in string context (riga 356) | `getprop("/sim/aircraft") ~ ".xml"`: le proprietà `/sim/aircraft` e `/sim/aircraft-dir` ora le impostiamo prima del core (`load_core(fgdata, Some(<cartella aereo>))`) e la diagnosi è ancora aperta (la riga è la stessa, il valore non è ancora quello giusto) |
| `dynamic_view.nas`, `emexec.nas` | `undefined symbol: aircraft` | cascate di `aircraft.nas` |
| `emesary.nas` | `No such member: Hash` | `std.Hash` non c'è: `io.include` deve far atterrare i `var` del file incluso **nel namespace di chi include** (`std`) |
| `route_manager.nas` | `registerFlightPlanDelegate` | funzione del C++ di FG (flight-plan), non implementata |

**Esperimento riavvolto, con la prova dal C.** `code.c::naCall(ctx, func, argc,
argv, obj, locals)` fa `ctx->fStack[0].locals = locals`: **il frame del chunk
chiamato *è* l'hash passato**, e `lib.c::f_call` gli passa il 4° argomento
(`callns`). Quindi `io.include` (`call(bind(code, ns, fn), [], nil, ns)`) esegue
il file incluso **nel namespace del chiamante**: la mia prima prova era
semanticamente giusta.

Il fallimento che l'ha fatta riavvolgere («No such member: normpath») viene da
altrove ed è ora identificato: `normpath` è definita in `fgdata/Nasal/string.nas`
come **membro del modulo `string`** (`normpath = func(path) …` a livello di
chunk), e `io.nas` la chiama come `string.normpath`. Non è un problema di chi
possiede i `var` inclusi: è che `io.include` stesso (`io.nas:69`,
`file = string.normpath(file)`) gira prima che quel membro sia raggiungibile in
quel modo. La differenza tra i due stati andava misurata, non indovinata — e l'A/B è stato
fatto, con l'interruttore `FG_NASAL_INCLUDE_NS=caller|module` in
`builtins::bind` + `Interp::call_in`:

| modalità | moduli core | elenco dei moduli in errore |
|---|---:|---|
| `module` (default) | 47 | 7: `modules`, `view`, `aircraft`, `dynamic_view`, `emesary` (**`std.Hash`**), `emexec`, `route_manager` |
| `caller` | 46 | 8: come sopra, ma `emesary` diventa «undefined symbol: std» **e** `std.nas` si ferma su `io.nas:69` `string.normpath` |

Cioè: la regola del C (eseguire l'incluso nel namespace del chiamante) è quella
giusta, ma nel nostro albero oggi **rompe `std`**: `globals.string` esiste senza
il membro `normpath` proprio quando `io.include` lo usa. Quel membro lo definisce
`fgdata/Nasal/string.nas` (assegnazione senza `var`, quindi membro del modulo
`string`): la domanda aperta è *quando* e *dove* quell'assegnazione atterra nel
nostro caso. Il default resta `module` (meno errori) e l'A/B resta disponibile
con l'ambiente, per rifarlo identico dopo la correzione.

### 2.f.b L'anello di trace (lo strumento che mancava)

Un errore Nasal dice *dove*, non *come*: «non-scalar in string context» in una
funzione con tre `~` non basta. `Interp` tiene ora un **anello delle ultime 64
istruzioni** (`trace_on(bool)` / `trace_tail()`), spento di default (un test su
`Option` per istruzione), e l'host lo accende quando il log è a `trace` e lo
stampa per il modulo fallito. `fg-nasal` continua a non dipendere da `log`.

Serve anche a vedere dove si è fermato uno script con `RUST_LOG=…=trace`:
```
Nasal trace aircraft: props.nas:436 -> props.nas:13 -> props.nas:351 -> … -> props.nas:450
Nasal trace modules:  modules.nas:346 -> io.nas:45 -> io.nas:26 -> … -> io.nas:46
```
Cioè: i due errori rimasti passano da `props.nas` (il `props.Node` di fgdata) e
da `io.subdirectories` — non da `aircraft.nas` stesso. È l'informazione che
mancava per chiudere i due casi.

### 2.f.c Tre difetti di fedeltà trovati coi test (2026-11-20, sera)

Ognuno scoperto da una prova mirata, non leggendo:

| difetto | come si vedeva | regola di FG |
|---|---|---|
| `getChild(name, 0)` tornava `nil` | `props.Node` di fgdata: `nodeList` → `getPath()` su nil | l'indice **0** è il primo figlio, che si chiama `nome` (non `nome[0]`): `SGPropertyNode::getChild` |
| `x ~= vettore` dava «non-scalar in string context» | `props.nas:439` `list ~= nodeList(i)` → `aircraft.nas` non caricava | `~`/`~=` concatenano **vettori** (`code.c::evalCat`) |
| `setlistener(…, init=1)` era **accodata** al frame dopo | `view.nas` faceva `m.reset()` prima della callback iniziale (`me.list` nil) | il C++ (`NasalSys::setListener`) chiama la funzione **dentro** la chiamata: ora `Host::take_immediate_calls` la fa eseguire appena l'host ritorna (l'host non rientra nell'interprete) |

Il terzo è quello che ha spostato di più: con la callback sincrona `view.nas`
arriva più avanti e altri due moduli (`controls.nas`, `hdr.nas`) mostrano
«nil in numeric context» — cioè proprietà che FG ha all'avvio e noi no: è la
classe «proprietà lato motore», la prossima lista da popolare.

Il messaggio `No such member` ora nomina **l'oggetto** (`hash with N members:
…`): è così che si è visto che in modalità "namespace del chiamante" la parola
`string` finisce per essere il `string` parziale di `std/string.nas:109`
(`{parents, new}`) e non il modulo C — motivo per cui l'A/B resta su `module`.

Corpus: `17-concat-vettori.nas` (verificato con l'oracolo) fissa `~`/`~=` sui
vettori; il test isolato `props_node_from_fgdata_works_on_our_low_level`
(`#[ignore]`, richiede `$FG_ROOT`) prova **15 membri** di `props.Node` più la
sincronia di `setlistener`, in un secondo, senza il viewer.

### 2.g Il numero di mesh è una misura (e un falso allarme utile)

Durante i test la scena del G91 è passata da 1 760 a 3 223 mesh. Attribuito:

| esecuzione | mesh |
|---|---:|
| `./test.sh` (modello **ridotto**, 6 `--skip`) | 1 760 |
| `./test.sh FULL=1` (`/tmp` completo: cabina, serbatoi, accessori) | 3 223 |
| `./test.sh EXTRA=--no-nasal` (ridotto) | 1 760 |

Il salto **non era del renderer né del Nasal**: `scripts/check-all.sh FULL=1`
esportava `FULL=1` anche a `test.sh`, che quindi caricava l'aereo completo. Il
numero "prima" (1 760) e quello "dopo" (3 223) erano due modelli diversi — un
errore di *harness*, non di codice. Corretto in due punti: `check-all` ora passa
`FULL=0` a `test.sh` (lì `FULL` significa "fai anche i test lenti", non "aereo
completo") e `scripts/scene-budget.sh` tiene **due baseline** (ridotto e
completo) e avvisa oltre il 5%.

Resta un dato vero, misurato a parte: la regia Nasal **riempie** lo stato della
livrea (`/sim/G91/liveries/active/*`: 38 proprietà con Nasal, 12 senza, con
`id = 1` e i percorsi `pan_1_00*.dds`), e il modello ha sottoalberi `<model>`
con `<condition>` su quei valori. Con il modello ridotto il conteggio resta
stabile a 1 760; il controllo automatico c'è, così un salto vero — nel bene o
nel male — si vede subito.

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
