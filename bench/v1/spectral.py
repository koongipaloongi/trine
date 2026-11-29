import math
def a(i, j):
    return 1.0 / float((i + j) * (i + j + 1) // 2 + i + 1)
def mul_av(v, n):
    return [sum_(lambda j: a(i, j) * v[j], n) for i in range(n)]
def sum_(f, n):
    s = 0.0
    for j in range(n):
        s = s + f(j)
    return s
def mul_atv(v, n):
    return [sum_(lambda j: a(j, i) * v[j], n) for i in range(n)]
n = 1000
u = [1.0] * n
v = []
for k in range(10):
    v = mul_atv(mul_av(u, n), n)
    u = mul_atv(mul_av(v, n), n)
vbv = vv = 0.0
for i in range(n):
    vbv = vbv + u[i] * v[i]
    vv = vv + v[i] * v[i]
print(int(math.sqrt(vbv / vv) * 1000000000.0))
