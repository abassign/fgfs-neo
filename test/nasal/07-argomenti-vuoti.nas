# Argomenti saltati in una chiamata: `f(1,,3)` (usato dagli aerei, es.
# setlistener(path, cb,, 0)). L'oracolo C accetta e lascia nil al posto saltato.
var f = func(a, b, c) { print(a, "|", b, "|", c); return [a, b, c]; }
print("len=", size(f(1,,3)));
var g = func(x, y) { return x == nil ? "nil" : x; }
print(g(,,));
