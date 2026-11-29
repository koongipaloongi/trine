#include <stdio.h>
#include <stdlib.h>
#include <stdbool.h>
int main(void) {
    long n = 20000000; bool *is = malloc(n + 1); for (long i = 0; i <= n; i++) is[i] = true;
    long count = 0;
    for (long i = 2; i <= n; i++) if (is[i]) { count++; for (long j = i * i; j <= n; j += i) is[j] = false; }
    printf("%ld\n", count); free(is); return 0;
}
