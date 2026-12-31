# Menù e dialoghi (compatibilità con gli aerei)

Regola di fondo: **si riproduce il motore di FG, non l'aereo** (vedi
`AGENTS.md`). Menù, dialoghi e comandi sono dati di FG, non codice nostro.

## Da dove vengono i menù

| sorgente | file | note |
|---|---|---|
| menu di sistema | `$FG_ROOT/gui/menubar.xml` | `<menu><name>file</name><item><name>reset</name><key>…</key><binding><command>reset</command></binding>` |
| etichette | `$FG_ROOT/Translations/<lang>/menu.xml` | tabella piatta `chiave → testo`; senza traduzione si mostra la chiave (come FG) |
| menu dell'aereo | `/sim/menubar[n]/default/menu[…]` nel `-set.xml` | `<label>` e `<item><label>…<binding>`; si **accoda** al barra di sistema (`FGNasalMenuBar::configure`) |

Il G91 dichiara il suo in `G91-R1B-common.xml`:

```xml
<menubar n="0"><default n="0"><menu n="100">
  <label>Fiat G91</label>
  <item><label>[F1] activate menu</label>
    <binding><command>property-assign</command>
      <property>sim/G91/menu/command</property><value>1</value></binding></item>
  …
```

Quella voce è **la regia dell'aereo**: `Nasal/menu.nas` ascolta
`sim/G91/menu/command` e apre i suoi dialoghi (`gui.Dialog.new(id, path)`), da
cui partono avviamento motore, pilot-assistant, configurazione, JATO, …

## Dove vive la UI

In FG il menù sta in cima alla finestra di volo. Qui sta **nel launcher**
(`crates/fg-launcher`), che è lo spazio delle funzioni di sistema:

```
GET  /api/menu?aircraft=G91-R1B       → barra completa (sistema + aereo) in JSON
POST /api/menu/invoke {aircraft, id}  → esegue le <binding> di quella voce
```

`id` è il **percorso della proprietà** della voce
(`/sim/menubar[0]/default[0]/menu[100]/item[1]`): la UI non deve conoscere
niente dell'aereo, chiede al backend di eseguire *quel* nodo.

## Comandi (`crates/fg-assets/src/commands.rs`)

Verbi implementati (nomi FG, semantica FG):

| verbo | cosa fa |
|---|---|
| `property-assign` | scrive `<property>` con `<value>`, tenendo il tipo del nodo (il listener Nasal del G91 confronta con `1` INT) |
| `property-toggle` | inverte un bool |
| `property-adjust` | `valore += <step>` |
| `nasal` | esegue `<script>` nel runtime Nasal dell'aereo |
| `dialog-show`, `dialog-toggle`, `dialog-close` | restituiscono `Dialog`/`DialogToggle`/`DialogClose`: il launcher risolve `<dialog-name>` nel catalogo FG e apre/chiude il pannello |
| `dialog-apply`, `dialog-update` | `Done`: i widget scrivono già la proprietà a ogni modifica (`/api/prop`) |
| `reset`, `reinit` | restituisce `Restart(...)`: il chiamante decide cosa riavviare |
| altri | `Unsupported("<verbo>")`, sempre loggato (mai silenzioso) |

I comandi girano **sul runtime Nasal dell'aereo**: le voci del menù toccano le
proprietà che i suoi script ascoltano, quindi la regia dell'aereo funziona come
in FG. Il runtime Nasal non è `Send`: la richiesta HTTP ricostruisce il runtime,
riapplica gli override accumulati, esegue la binding e salva le proprietà
cambiate (che il renderer riceve come `--props-file`/`--prop`).

## Catalogo dei dialoghi (regola di FG)

`NewGUI::init` (`src/GUI/new_gui.cxx`) registra i dialoghi da due cartelle:
`$FG_ROOT/gui/dialogs/*.xml` (core) e `<aircraft-dir>/gui/dialogs/*.xml`
(dell'aereo, che sostituisce il core a parità di nome). Il nome è il tag
`<name>` del file, **non** il nome del file: `c172p/gui/dialogs/immat.xml` →
`registration-dialog`, `c172p-ground-equipment.xml` → `ground-operations`. Un
file senza `<name>` non è un dialogo (`c172p-menu.xml` è un menubar include).
Le voci `<command>dialog-show</command><dialog-name>…</dialog-name>` (MiG-15bis,
c172p, …) aprono quei dialoghi; il G91 usa invece la vecchia via PUI (chiave di
menù + `gui.Dialog.new` da Nasal), e i due meccanismi convivono.

- `get /api/dialog` risolve per nome FG o percorso; con `open=1` esegue
  `<nasal><open>` del dialogo nel runtime dell'aereo (c172p inizializza lì i
  flag delle varianti), con `open=0` no (i refresh della pagina non resettano
  ciò che l'utente ha appena scelto);
- `<enable>` / `<visible>` dei widget e `<condition>` delle `<binding>` sono
  predicate FG (stesso linguaggio delle animazioni), valutate sull'albero vivo;
- i widget scrivono la proprietà e poi eseguono le proprie binding (c172p:
  il radio «Floats» porta `bushkit=3`, `sim/model/variant=3`, gli oil dialog, …).

## Dialoghi (`crates/fg-assets/src/dialog.rs`)

Il menù dell'aereo non fa il lavoro: **apre un dialogo**. Il G91 lo fa con
`gui.Dialog.new(id, path).open()` dentro `Nasal/menu.nas`; il "sistema" che deve
mostrarlo in FG è la PUI, qui è il launcher.

- il parser legge l'XML del dialogo come FG (`group` con `layout`
  hbox/vbox/**table**, `text` con `<property>`/`<live>`, `button`, `slider`,
  `input`, `checkbox`, `combo`, `hrule`/`vrule`, `empty`);
- ogni widget ha un **id = percorso del nodo** (`dialog/group[2]/button[1]`): la
  UI chiede di eseguire quello, senza sapere nulla dell'aereo;
- `POST /api/dialog/invoke {aircraft, path, widget}` esegue le sue `<binding>` sul
  runtime dell'aereo (stessi comandi del menù), quindi i pulsanti «Engine auto
  start» / «Stop engine» passano dalla regia dell'aereo.

## Stato e prossimi passi

- [x] barra di sistema con traduzioni (10 menù su `gui/menubar.xml`)
- [x] barra dell'aereo accodata (`Fiat G91` + le sue 4 voci)
- [x] esecuzione delle binding (`property-assign`, `nasal`, toggle/adjust)
- [x] API del launcher + esecuzione verificata sul G91
- [x] **dialoghi PUI**: parser + `gui.Dialog` + `/api/dialog` (14/17 dialoghi
      del G91 leggibili, «Engine» compreso); catena menù → timer Nasal → dialogo
      verificata
- [ ] parser tollerante per i 3 XML non ben formati (`G91-Help`,
      `G91-Configuration`, `G91-test`): stesse riparazioni di `tools/fg-panels`
- [ ] tab "Menù" nella pagina del launcher (stessa API)
- [x] `dialog-show`/`dialog-toggle`/`dialog-close` degli aerei (MiG-15bis,
      c172p): catalogo `gui/dialogs` + `<name>`, `<nasal><open>`, `<enable>`/
      `<visible>`, `<condition>` delle binding; verificato su c172p `Aircraft
      Options` (varianti Default/26"/36"/Floats/Amphibious/Snow skis)
- [ ] `<nasal><close>` dei dialoghi (nessun aereo in prova lo usa)
- [ ] dialoghi di sistema (`meteo`, `mappa`, …)
