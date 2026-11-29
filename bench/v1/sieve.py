def count_primes(n):
    is_p = [True] * (n + 1)
    count = 0
    i = 2
    while i <= n:
        if is_p[i]:
            count += 1
            j = i * i
            while j <= n:
                is_p[j] = False
                j += i
        i += 1
    return count
print(count_primes(20000000))
