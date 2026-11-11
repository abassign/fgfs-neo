# Strato di traduzione: modelli OSG/FlightGear → renderer 2026

Gli aerei di FlightGear sono fatti per **OSG**: la gerarchia `<model>`, gli
`<animation>`, gli `<effect>` e i materiali sono istruzioni per quel motore.
Il renderer nuovo non li esegue: li **traduce** in una descrizione neutra
(`fg-scene`) più un piano di animazioni valutato a ogni snapshot.

Obiettivo: **compatibilità senza porting**. Aggiungere un aereo significa
leggere i suoi XML/AC3D, non riscriverli.

```
XML dell'aereo ──► fg-assets::live::LiveModel ──► fg-scene (Mesh + MeshPose)
                        │                                   │
                        ├─ geometria (AC3D, locale)         └─► fg-render (wgpu)
                        ├─ base matrix (chain di <offsets>)       storage buffer
                        └─ ops per mesh (animazioni)              per-oggetto
```

## 1. Pipeline di caricamento

| fase | file | cosa fa |
|---|---|---|
| albero XML | `fg-assets/src/live.rs` | segue `<model><path>` (XML/AC3D), accumula gli `<offsets>` come `base` per ogni mesh, salta `Effects/` e i path in `--skip` |
| geometria | `fg-assets/src/ac3d.rs` | AC3D → `Mesh` in coordinate locali (Y-up → Z-up di FG), materiali, texture |
| animazioni | `fg-assets/src/anim.rs` | `<animation>` → `Op`, `<condition>` → `Cond`, gruppi, `<interpolation>` |
| classificazione | `live.rs` | `Blend` da AC3D `trans`, `<transparency>`, `<effect inherits-from>` |
| runtime | `live.rs::evaluate` | props live → una `MeshPose` per mesh (matrice + alpha + emission + diffuse) |

Le mesh **non vengono mai pre-trasformate**: `base` e le animazioni restano
matrici, così un pezzo può muoversi senza ricaricare vertici.

## 2. Tabella di traduzione

| FlightGear / OSG | renderer 2026 | note |
|---|---|---|
| `<model><path>` | riferimento al file, ricorsivo | `Aircraft/<nome>/…` risolto sulla radice dell'aereo |
| `<model><condition>` | `MeshAnim::gates` → `LiveModel::conditions` | il sottoalbero esiste solo se il predicato è vero (serbatoi, bombe, hook, gauge, luci): vedi §3 punto 4 |
| AC3D `SURF 0x20` ("two sided") | `Mesh::double_sided` | le superfici a una faccia usano la pipeline con `cull_mode = Back`, come SimGear |
| `<offsets><x-m>…<heading-deg>…` | `MeshAnim::base: Mat4` | concatenati lungo la gerarchia |
| oggetto AC3D | `Mesh` (nome conservato) | il nome è la chiave per le animazioni |
| materiale AC3D (`rgb/amb/emis/spec/shi/trans`) | `fg_scene::Material` | `trans` → `opacity = 1 - trans` |
| texture AC3D + livery | `Mesh::texture` | PNG preferito; DDS BC1/2/3 decodificato in `fg-render/src/dds.rs` |
| `<animation><type>translate` | `Op::Translate` | `property`, `factor`, `offset-m`, `min/max-m`, `center`, `axis` (x/y/z o x1→x2) |
| `<animation><type>rotate` | `Op::Rotate` | idem con `-deg`; sense orario come FG |
| `<animation><type>spin` | `Op::Spin` | valore = **RPM** (`rate = value/60`), integrato con `dt` |
| `<animation><type>select` | `Op::Select` | condizione falsa → matrice a scala zero (invisibile) |
| `<animation><type>material` | `Op::Material` | `transparency/alpha`, `emission`, `diffuse` + `factor`/`factor-prop` |
| `<animation><type>scale` | `Op::Scale` | `x/y/z-factor`, `-offset`, `-min`, `-max`, `<interpolation>` |
| `<animation><name>X</name><object-name>…` | **gruppo** | gli altri `<object-name>X</object-name>` si espandono nei membri (ricorsivo, anti-ciclo) |
| `<animation>` senza `<object-name>` | applica a **tutte** le mesh del file | come `SGAnimation::apply` (es. `big_dragchute`) |
| `<condition>` | `Cond` | equals, not-equals, greater/less(-equals), property, and/or/not |
| `<interpolation><entry><ind><dep>` | `Interp` | interpolazione lineare a tratti |
| `<effect><inherits-from>` | `Mesh::blend` | solo la semantica: `*transparent*`/`*glass*`/`canopy` → Alpha, `flame`/`procedural-light` → Additive |
| `<transparency><alpha>` | `Material::opacity` / `Mesh::blend` | alpha statico al load; con `factor-prop` a runtime |
| `<type>noshadow` | — | con le ombre CSM (F1) |
| `<type>light`, `<type>billboard` | — | sprite/lampade: pipeline effetti (F1) |
| `<type>dist-scale` | — | richiede la distanza camera→oggetto in spazio modello (previsto) |
| `<type>locked-track` | — | solver cinematico contro un target animato (solo Airbrake/Stores) |
| `<type>timed`, `texture`, `tex*` | — | LOD, swap texture e animazioni temporizzate |
| livery Canvas (Nasal) | base PNG/DDS | composizione completa = bake offline (F2 punto 5) |

## 3. Regole di montaggio (quelle che contano)

1. **Una matrice per mesh**, non per file: `world = group_root * base * A_n * … * A_1`.
   Le animazioni si **antepongono** in ordine di documento (la prima vale
   per prima). `base` è sempre l'ultima a sinistra.
2. **Gruppi** prima delle animazioni: un `<animation>` con `<name>` definisce
   un insieme di oggetti; le altre animazioni lo usano con `<object-name>`.
3. **Lista oggetti vuota = tutto il sottoalbero del file** (semantica di
   `SGAnimation::apply`), non "nessun oggetto".
4. **Condizioni**: un'animazione non attiva non muove nulla; una `select`
   falsa rende la mesh invisibile ma la mantiene nella lista (scala zero).
   Il `<condition>` di un **`<model>`** è un *gate* sul sottoalbero: eredità
   lungo la gerarchia (tutti i gate devono valere) e, se falso, la mesh è
   nascosta come una `select`. Ignorarlo carica **tutte** le varianti insieme
   (serbatoi 450/900/PAN + bombe + hook sovrapposti = z-fighting, le "strisce"
   che apparivano a intermittenza sulla pelle inferiore).
5. **Da dove arrivano le proprietà**: `fg_props::Tree` (albero tipo
   `SGPropertyNode`) è l'**unica** sorgente. Viene riempito dai default del
   `-set.xml`, dagli script Nasal dell'aereo (`setprop`) e, quando c'è, dallo
   snapshot di FG (`--fg`, autorevole); i `--prop` sono override finali.
   `--no-nasal` spegne gli script per bisecare. Le proprietà mancanti: `factor-prop` assente → 1 per alpha/diffuse,
   0 per emission (non si nera l'aereo, le lampade restano spente). Nei gate
   invece una proprietà mancante vale "falso", come in FG: senza FG collegato
   i carichi restano a terra. Per vederli: `--prop
   /fdm/jsbsim/systems/store/stations/dx/internal/type=12` (12 = 900 lb,
   10 = 450 lb, 11 = PAN, 20 = Mk81, 21 = Mk82).
6. **Trasparenze**: classificate al load (AC3D/`<transparency>`/`<effect>`),
   disegnate nel pass alpha con depth-write off e ordine back-to-front.
7. **Unità**: metri e gradi, come FG; gli assi sono quelli del modello
   (X dietro, Y destra, Z su) dopo la conversione Y-up → Z-up dell'AC3D.

## 4. Cosa **non** traduciamo (meccanismo OSG, non contenuto)

- tecniche e predicati degli `.eff` (compresi `<not>` e i workaround
  documentati in `docs/CHANGES.md` C8/C9);
- `render-bin`, sort key, `osg::StateSet`, i bin della trasparenza;
- lo switch WBOIT per tecnica: il nostro OIT sarà un pass nativo;
- `alpha-test` come stato: si farà alpha-to-coverage;
- shader GLSL degli `.eff`: scriviamo WGSL.

Queste cose dicono **come** OSG disegna, non **cosa** è l'aereo: replicarle
non serve alla compatibilità dei modelli.

## 5. Aggiungere un tipo di animazione (checklist)

1. `anim.rs`: nuovo `Op` + `parse_*` (leggi `property`, `factor`, `offset`,
   `min/max`, `center`, `axis`, `<condition>`, `<interpolation>`);
2. se è stateful (integrale nel tempo) → stato in `LiveModel` (vedi `spin_deg`);
3. se tocca il materiale → campo in `MeshPose` e parametro nel buffer
   per-oggetto (`fg-render`);
4. `apply()` per il percorso statico (`--bake-anim`) e test unitario;
5. misura con `../test/abshot.sh` e documenta in `docs/CHANGES.md`.

Strumenti: `--dump-anim [filtro]` (matrici per mesh), `--bake-anim`
(animazioni una volta sola, A/B), log `animazioni non valutate: {tipo: n}`
per ogni XML con tipi non implementati.
