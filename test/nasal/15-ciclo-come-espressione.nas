# I cicli sono espressioni in Nasal (`codegen.c` emette `OP_PUSHNIL` alla fine):
# è la forma di `weather_scenario.nas`, dove il ciclo contiene un `return` che
# esce dalla funzione. Il **valore** che un ciclo-espressione lascia nel `var`
# non è specificato in modo utile (vedi docs/nasal-rust.md, "divergenze note"):
# qui si verifica il comportamento che gli script usano davvero.
var find = func(lista, what) {
  var found = foreach (var e; lista) if (e == what) return e * 100;
  return found;
}
print(find([1, 2, 3], 3));
print(find([1, 2, 3], 9));
