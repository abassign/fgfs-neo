var doppio = func(x) { return x * 2; };
print(doppio(21), "\n");

var contatore = func() {
  var n = 0;
  return func() { n += 1; return n; };
};
var c1 = contatore();
var c2 = contatore();
print(c1(), c1(), c1(), "|", c2(), "\n");

var somma = func(a, b = 10) {
  return a + b;
};
print(somma(1), "|", somma(1, 2), "\n");

var ric = func(n) { return n <= 1 ? 1 : n * ric(n - 1); };
print(ric(5), "\n");

var applica = func(f, x) { return f(x); };
print(applica(func(y) { return y + 1; }, 41), "\n");

print(size(arg), "\n");
