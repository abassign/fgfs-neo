# Hash: costruzione, lookup, iterazione (keys/values).
var h = {};
var i = 0;
while (i < 20000) { h["k" ~ i] = i; i += 1; }
var k = keys(h);
var sum = 0;
foreach (var e; k) { sum += h[e]; }
print(size(k), " ", sum);
