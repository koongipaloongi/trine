counts = {}
seen = set()
i = 0
while i < 300000:
    k = (i * 7919) % 50021
    if k in counts:
        counts[k] = counts[k] + 1
    else:
        counts[k] = 1
    seen.add(k % 1000)
    i += 1
total = 0
for k in counts:
    total = total + counts[k] * (k % 7)
print(len(counts))
print(total)
print(len(seen))
