# `foreach` in posizione di espressione: vale nil (codegen.c: "Leave something
# on the stack"), e `return` dentro il corpo esce dalla funzione.
var find = func(v, what) {
  foreach (var e; v) if (e == what) return e * 10;
  return nil;
}
print(find([1,2,3], 2));
print(find([1,2,3], 9) == nil ? "nil" : "no");
