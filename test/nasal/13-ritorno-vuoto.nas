# `()` è un'espressione che vale nil, e `return()` esce con nil (local_weather.nas).
var f = func() { return(); }
print(f() == nil ? "nil" : "no");
var g = func() { return; }
print(g() == nil ? "nil" : "no");
