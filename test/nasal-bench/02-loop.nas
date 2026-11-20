# Cicli annidati e un po' di aritmetica: la parte piu' calda di uno script di aereo.
var i = 0;
var total = 0;
while (i < 3000) {
    var j = 0;
    while (j < 100) { total += (i * j) > 1000 ? 1 : 2; j += 1; }
    i += 1;
}
print(total);
