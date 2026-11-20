# Chiamate di funzione: overhead della VM (o dell'albero AST).
var f = func(a, b) { return a + b; }
var i = 0;
var s = 0;
while (i < 200000) { s = f(i, 1); i += 1; }
print(s);
