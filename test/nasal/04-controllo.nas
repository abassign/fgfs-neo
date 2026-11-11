var out = "";
for (var i = 0; i < 6; i += 1) {
  if (i == 1) continue;
  if (i == 4) break;
  out ~= i;
}
print(out, "\n");

var n = 0;
while (n < 3) n += 1;
print(n, "\n");

var s = 0;
foreach (x; [1, 2, 3]) s += x;
print(s, "\n");

var idx = "";
forindex (i; ["a", "b"]) idx ~= i;
print(idx, "\n");

var ternari = "";
foreach (k; [0, 1, 2]) ternari ~= (k == 1 ? "uno" : (k == 0 ? "zero" : "due"));
print(ternari, "\n");

var alt = nil;
print(alt ?? "default", "|", 5 ?? 9, "\n");
