# Ricorsione: costo della chiamata e degli scope.
var fib = func(n) { if (n < 2) return n; return fib(n - 1) + fib(n - 2); }
print(fib(24));
