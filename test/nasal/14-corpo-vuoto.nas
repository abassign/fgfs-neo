# `if (cond)` senza corpo (solo un commento, poi `}`): repl.nas:358 lo fa, e in
# Nasal non è un errore — il corpo semplicemente non c'è.
var f = func(a) {
  if (a)
  # niente da fare
}
print("ok", f(0), f(1));
