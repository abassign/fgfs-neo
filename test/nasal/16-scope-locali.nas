# Semantica dei locali (verificata con l'oracolo prima di risolverli in slot):
# 1) un `var` è visibile solo **dopo** la sua dichiarazione
# 2) una chiusura legge e scrive il locale della funzione esterna
# 3) un locale ombreggia un globale
# 4) `var` dentro un ciclo: stesso locale, ridefinito a ogni giro
var g = 100;
var ombra = func() { var g = 1; g += 1; return g; }
print("ombra=", ombra(), " globale=", g);
var chiusura = func() {
  var n = 0;
  var inc = func() { n += 1; return n; };
  inc(); inc();
  return inc();
}
print("chiusura=", chiusura());
var tot = 0;
var i = 0;
while (i < 3) { var k = i * 2; tot += k; i += 1; }
print("ciclo=", tot);
var errore = func() { print("x=", x == nil ? "nil" : x); var x = 7; return x; }
print("dopo=", errore());
