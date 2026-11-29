def parse_int(s):
    n = 0
    for c in s:
        n = n * 10 + "0123456789".index(c)
    return n
lines = []
for i in range(300000):
    lines.append("item" + str(i) + "," + str(i * 7 % 1000) + "," + str(i % 13))
text = "\n".join(lines)
total = 0
longest = 0
for line in text.split("\n"):
    f = line.split(",")
    total = total + parse_int(f[1]) * parse_int(f[2])
    longest = max(longest, len(f[0]))
print(total)
print(longest)
print(len(text))
