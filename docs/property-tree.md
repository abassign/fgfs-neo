# Inizializzazione della property list (vale per **ogni** oggetto di FG)

In FlightGear *tutto* passa dalla property list: modelli, animazioni, FDM,
strumenti, menù, meteo. Ogni oggetto (aereo, add-on, modello di scena) popola
l'albero nello stesso modo, e sbagliare questa fase significa animazioni che non
partono, parti che non compaiono, FDM non inizializzato. Questo documento fissa
le regole e come le verifichiamo contro FG.

## 1. Organizzazione dei file (esempio: G91-R1B)

```
G91-R1B_HD/
├── G91-R1B-set.xml          ← PUNTO DI INGRESSO, è un <PropertyList>
│   └─ include="G91-R1B-common.xml"        (fusione allo stesso livello)
│        └─ <sim include="G91-views.xml">   (fusione *dentro* /sim)
│             └─ <G91 include="Models/G91_Params.xml">   (dentro /sim/G91)
│        └─ <sim><menubar n="0">…           (menù dell'aereo)
│        └─ <sim><multiplay>…               (campi multiplayer)
├── G91-R1B-common.xml
├── G91-views.xml            (viste: /sim/view[n])
├── Models/G91_Params.xml    (catalogo livree: /sim/G91/liveries/livery[n])
├── Models/G91-R1B.xml       ← MODELLO: **non** è proprietà, è un file
│   └─ <model><path>…/Parts/Tail/Tail.xml   (geometria + animazioni + effect)
├── G91-R1B-JSBSim.xml       ← FDM: puntato da <sim><aero>, letto da JSBSim
├── Nasal/*.nas              ← script elencati in <nasal><file>/<script>
└── Dialogs/*.xml            ← dialoghi PUI aperti dai menù/script
```

Tre cose da non confondere:

| forma | chi la legge | effetto sulla property list |
|---|---|---|
| `<PropertyList include="x.xml">` o `<sim include="x.xml">` | `readProperties` (SimGear) | il file viene **fuso nel nodo corrente** |
| `<sim><model><path>…</path></model>` (valore) | il codice dei modelli | **nessuna** proprietà: il file è geometria |
| `<sim><aero>G91-R1B-JSBSim</aero>` (nome) | l'FDM (JSBSim) | nessuna: risolve `<nome>.xml` e lo carica |
| `<nasal><file>X.nas</file>` | `FGNasalSys` | esegue lo script (che scrive nell'albero) |

## 2. Regole di `readProperties` (`simgear/props/props_io.cxx`)

Sono poche e vanno rispettate alla lettera:

1. **radice**: l'elemento radice deve chiamarsi `PropertyList`;
2. **`include=`**: il file incluso viene letto nello *stesso* nodo; il percorso si
   risolve prima dalla **cartella del file che include**, poi dalle cartelle dati
   di FG (`ResourceManager::findPath`). Un `<sim include="G91-views.xml">` fonde
   le viste dentro `/sim`;
3. **indici**: `n="3"` → `nome[3]`. Senza `n`, si usa un **contatore per
   genitore-per-nome, per file**: il primo figlio è `nome` (= indice 0), il
   secondo `nome[1]`, e così via;
4. **nodi riusati per indice**: due file diversi che scrivono `<sim>` (entrambi
   indice 0) **fondono** in `/sim`; non nasce `/sim[1]`;
5. **`type=`**: `bool`, `int`, `float`, `double`, `string`; senza `type` FG deduce
   (numero con `.`/`e` → float, intero → int, `true`/`false` → bool, resto stringa);
6. `write`-protection e `<alias>` sono proprietà dell'albero, non del file.

**Corpus**: entrambe le regole 3-4 le abbiamo sbagliate e corrette con una prova
sul G91 (C74: figli ripetuti sovrascritti; C77: `<sim>` di due file finiva in
`/sim[1]`, quindi metà degli entry non era nell'albero giusto).

## 2.b Ordine di inizializzazione (misurato 2026-11-20)

FlightGear crea il **FDM prima** di eseguire gli script dell'aereo. Non è un
dettaglio: `src/Main/fg_init.cxx`, `fgPostInitSubsystems()`:

```cpp
// Initialize the Nasal interpreter.
// Do this last, so that the loaded scripts see initialized state
mgr->add<FGNasalSys>();
```

Il modello JSBSim, caricandosi, **crea i propri nodi** nell'albero (`/fdm/jsbsim/**`
e, via alias, `/systems/…`, `/fcs/…`): circa 1 800 sul G91. Gli script li leggono
con `getprop`, e se il nodo non c'è `getprop` restituisce `nil` — che in Nasal non
è 0: `nil * 10` è un errore, e l'errore uccide la callback.

Ordine corretto (quello di FG):

1. leggere i file di proprietà dell'aereo (`-set.xml` + `include=`);
2. **caricare l'FDM** (o almeno creare le proprietà che dichiara);
3. eseguire `<nasal>` (core di fgdata, poi gli script dell'aereo);
4. solo dopo, lo stato esterno (mirror di FG, `--prop`) e il loop.

Sbagliarlo costa: prima di questa correzione il G91 aveva 954 proprietà al
momento degli script e 8 callback fallite (`phi.nas`, `accelerometer.nas`,
`ambient_data.nas`, `StandIlluminator.nas`, `tacan_nav_arn_21.nas`,
`Nasal/string.nas`); dopo, 2 779 proprietà e **1** callback fallita.

### La trappola: `getNode(path, 0)` **non** è un nodo nullo

La teoria "FG restituisce un handle il cui valore è `nil`" è **sbagliata** per
questa FlightGear. `src/Scripting/nasal-props.cxx`:

```cpp
naRef propNodeGhostCreate(naContext c, SGPropertyNode* ghost)
{
  if(!ghost) return naNil();          // <- nodo assente = nil
  ...
}
```

Quindi `getNode("manca", 0)`, `getChild("manca")` e `getParent()` della radice
danno **`nil`**. Implementare l'handle "nullo" (`getValue()` → nil) fa girare
all'infinito i cicli che terminano su `!= nil`: il G91 ha esattamente uno di
questi in `set_livery.nas` (`while (search == 1)` fino a `getNode("symbol_NN")`,
che diventa `nil`). Il test `a_missing_node_is_nil_not_a_handle` in
`crates/fg-assets/src/nasal_host.rs` fissa la semantica giusta.

### Il bug gemello: due `setlistener`

`crates/fg-assets/src/nasal_host.rs` aveva **due** implementazioni: `_setlistener`
(che creava il nodo per la chiamata `initial`) e `setlistener` (che non lo
creava, e passava `nil`). Con la seconda, `Nasal/string.nas:498`
(`setlistener("/sim/startup/terminal-ansi-colors", func(n) n.getBoolValue(), 1, 0)`)
moriva su ogni aereo. Ora entrambe creano: una sola semantica, e il test
`an_initial_listener_gets_a_real_node` la copre.

## 3. Cosa finisce nell'albero: aereo vs motore

Misurato con `scripts/props-diff.sh` (G91 a LOWI, `/json/?d=12` di FG contro il
nostro `--dump-props`):

| | foglie | esempi |
|---|---:|---|
| **FG, tutto** | **34.959** | — |
| del quale **dati dell'aereo** | ~**940** | `/sim/G91` (540: livree, JATO, configurazione, menu), `/sim/menubar` dell'aereo, `/sim/view[n]` (viste), `/sim/startup`, `/sim/description`, `/sim/flight-model`, `/sim/aero`, `/sim/model/path`, `/sim/multiplay` |
| **motore** (creato da C++/Nasal di FG) | ~**34.000** | `/fdm/jsbsim` 3.168, `/canvas` 9.133, `/sim/error-report` 12.455, `/home/*` 2.058, `/input` 1.642, `/environment` 1.213, `/scenery` 1.073, `/controls` 517, `/instrumentation` 475, `/ai` 331, `/sim/rendering`, `/sim/gui`, `/sim/hud`, `/sim/view/config` |

Il nostro renderer popola **la parte dell'aereo** (942 foglie) con la stessa
catena di FG: `-set.xml` → include → `<nasal>` eseguiti dal nostro interprete.
La parte del motore la creiamo solo dove serve (stato FDM, comandi, ambiente):
non ha senso replicare `/sim/error-report` o `/canvas`.

Divergenze note e volute:

- `/sim/menubar` in FG contiene la barra **già materializzata** (497 foglie: menù
  di sistema tradotti + menù dell'aereo), costruita da Nasal; noi la costruiamo
  in Rust (`fg-assets/src/menu.rs`, C74) leggendo le stesse due sorgenti. Stesso
  contenuto, posto diverso (la UI è nel launcher);
- `/sim/G91/liveries/active/*` (95 foglie in FG) da noi viene scritto
  dall'attivazione del catalogo *dopo* la clonazione dell'albero (C72/C76): nel
  dump di `--dump-props` non compare, ma le animazioni lo leggono;
- `/sim/model/livery/*` (meccanismo livrea standard di FG) esiste solo per gli
  aerei che lo usano: il G91 no (ha il suo `set_livery.nas`).

## 4. Come verificarlo (riproducibile)

```bash
# FG aperto con --httpd=8080 e lo stesso aereo
FG=127.0.0.1:8080 AC=G91-R1B DIR=$HOME/fgfs-airplane/G91-R1B_HD ./scripts/props-diff.sh
#   -> /tmp/props-diff/fg.tsv (foglie FG) e our.tsv (le nostre)
diff <(cut -f1 /tmp/props-diff/fg.tsv) <(cut -f1 /tmp/props-diff/our.tsv) | grep '^<' | head
```

Quando un'animazione non parte, l'ordine di controllo è:

1. la proprietà che la `condition` legge **esiste** nel nostro albero?
   (`log::warn` "proprietà di condizione assenti", C76);
2. esiste ma con il **valore** sbagliato? (la scrive Nasal? un menù? la livrea?)
3. il `<type>` dell'animazione è fra quelli implementati?
   (`log::info` "animazioni non valutate", C76; inventario in `animations.md`).

## 5. Checklist per un aereo nuovo

1. `find -name '*-set.xml'` → punto di ingresso; verifica gli `include=`;
2. controlla `<sim><flight-model>` (`jsb`/`yasim`/`null`) e `<sim><aero>`;
3. `<sim><model><path>` → modello/i XML da caricare (e i loro `<model><path>`);
4. `<nasal><file>`/`<script>` → script da eseguire (`NasalRuntime`);
5. `<sim><menubar>` → menù dell'aereo (C74); `<dialog>` → dialoghi (C75);
6. confronta con `props-diff.sh`: se manca qualcosa **dentro** `/sim/<aereo>`,
   `/sim/view`, `/sim/menubar`, `/sim/multiplay` è un nostro bug di
   inizializzazione; se manca solo roba del motore, è atteso.
