# ADR 0001 — wgpu come backend iniziale (non ash)

- Stato: accettato per F0/F1
- Data: 2026-11-07
- Decisori: progetto FGFS new/ (renderer Rust)

## Contesto

Il nuovo renderer deve partire in tempi utili e restare portabile
(Vulkan su Linux, Metal/DX12 altrove). Le feature "moderne" che contano:
command encoder multi-thread, descriptor array (bindless), indirect draw,
timestamp GPU, pipeline cache. Mesh shader e descriptor indexing pieno non
sono ancora esposti da wgpu su tutte le piattaforme.

## Decisione

Usare **wgpu 30** per F0/F1. Tenere `fg-render` sottile: un eventuale backend
`ash` (Vulkan puro) dovrà poter sostituire solo il layer device/pipeline, non
gli asset loader o la scena.

## Conseguenze

- Velocità di sviluppo e test offscreen immediati (già funzionanti).
- Portabilità gratuita su Metal/DX12.
- Se la spike F1 mostra che servono mesh shader, bindless pieno, timeline
  semaphore o tuning Vulkan, si valuta `ash` per i pass critici.
- Criteri per rivedere: GPU frame > 8 ms a 1440p non spiegato da banda;
  necessità di meshlet in hardware; necessità di descriptor indexing non
  supportato; regressioni di performance rispetto a un prototipo ash.
