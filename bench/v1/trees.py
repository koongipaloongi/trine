import sys
sys.setrecursionlimit(10000)
def make(d):
    return (make(d - 1), make(d - 1)) if d else (None, None)
def check(t):
    l, r = t
    return 1 + (check(l) if l else 0) + (check(r) if r else 0)
max_depth = 16
print("stretch " + str(check(make(max_depth + 1))))
long_lived = make(max_depth)
d = 4
while d <= max_depth:
    iters = 2 ** (max_depth - d + 4)
    total = 0
    for i in range(iters):
        total += check(make(d))
    print(f"{iters} trees of depth {d} check {total}")
    d += 2
print("long lived " + str(check(long_lived)))
