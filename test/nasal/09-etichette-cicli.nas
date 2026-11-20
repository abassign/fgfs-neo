# Etichette di ciclo: `while (ETICHETTA; cond)`, `for (ETICHETTA; init; test; step)`.
# Il C le accetta (codegen.c: la testa ha una parte in più) e `tanker.nas` le usa.
# Nota: `break(ETICHETTA)` in questo Nasal **non** si risolve ("bad break/continue
# label"): non è in questo test perché l'oracolo lo rifiuta.
var i = 0;
while (esterno; i < 3) { i += 1; }
print("while=", i);
var somma = 0;
for (ciclo; var k = 0; k < 4; k += 1) { somma += k; }
print("for=", somma);
var v = [1, 2, 3];
var tot = 0;
foreach (ogni; var e; v) { tot += e; }
print("foreach=", tot);
var idx = 0;
forindex (perindice; var n; v) { idx += n; }
print("forindex=", idx);
