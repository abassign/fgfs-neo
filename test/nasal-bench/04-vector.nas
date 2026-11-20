# Vettori: append, indici, foreach/forindex.
var v = [];
var i = 0;
while (i < 50000) { append(v, i * 2); i += 1; }
var sum = 0;
forindex (idx; v) { sum += v[idx]; }
foreach (var e; v) { sum += e; }
print(size(v), " ", sum);
