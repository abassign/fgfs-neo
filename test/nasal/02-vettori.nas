var v = [10, 20, 30, 40];
print(size(v), "|", v[0], "|", v[-1], "|", v[1], "\n");
print(size(v[0:2]), "|", v[0:2][2], "|", size(v[1:]), "|", v[1:][2], "\n");
append(v, 50);
print(size(v), "|", v[4], "\n");
v[1] = 99;
print(v[1], "\n");
var w = v[0:1] ~ [7, 8];
print(size(w), "|", w[0], "|", w[2], "\n");
print(subvec(v, 2), "|", size(subvec(v, 2)), "|", subvec(v, 1, 2)[0], "\n");
print(vecindex(v, 30), "|", vecindex(v, "nope"), "\n");
print(contains(v, 30), "|", contains(v, 31), "\n");
print(pop(v), "|", size(v), "\n");
var s = [3, 1, 2];
print(sort(s, func(a, b) { return b - a; })[0], "\n");
print(size(keys({ b: 2, a: 1 })), "|", contains({ b: 2 }, "b"), "\n");
print(range(3)[2], "|", size(range(1, 4)), "|", range(0, 10, 3)[2], "\n");

