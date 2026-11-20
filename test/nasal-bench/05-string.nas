# Stringhe: concatenazione, substr, size, ricerca.
var s = "";
var i = 0;
while (i < 20000) { s = "x" ~ i; i += 1; }
print(size(s), " ", substr(s, 0, 3), " ", find("2", s));
