def sieve(n):
    is_prime = []
    for i in range(n + 1):
        is_prime.append(i >= 2)
    p = 2
    while p * p <= n:
        if is_prime[p]:
            m = p * p
            while m <= n:
                is_prime[m] = False
                m += p
        p += 1
    return [i for i in range(n + 1) if is_prime[i]]
print(sieve(100))
print("count below 10000: " + str(len(sieve(10000))))
