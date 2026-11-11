# aritmetica, precedenze, stringhe, tipi
print(1 + 2 * 3, "|", (1 + 2) * 3, "|", 10 - 2 - 3, "|", 2 * 3 + 4 / 2, "\n");
print(7 / 2, "|", 7 - -2, "|", -2 * -0.5, "|", 1 / 3, "\n");
print("a" ~ 1 ~ "b", "|", "x" ~ (1 + 1), "|", size("ciao"), "\n");
print(typeof(1), "|", typeof("x"), "|", typeof([1]), "|", typeof({}), "|", typeof(func(){}), "\n");
print(str(1.5), "|", num("42"), "|", num("x"), "|", int(2.9), "|", int(-2.9), "\n");
print(1 == 1, "|", 1 == "1", "|", "a" == "a", "|", nil == nil, "|", [1] == [1], "\n");
print(1 < 2, "|", "2" < "10", "|", !0, "|", !1, "|", 5 & 3, "|", 5 | 3, "|", 5 ^ 3, "\n");
print(~5, "|", true, "|", false, "|", nil, "\n");
