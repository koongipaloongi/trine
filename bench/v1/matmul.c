#include <stdio.h>
#include <stdlib.h>
static double *rand_matrix(int n, int m, long long seed) {
    double *r = malloc(sizeof(double) * n * m); long long s = seed;
    for (int i = 0; i < n * m; i++) { s = (s * 1103515245 + 12345) % 2147483648LL; r[i] = (double)(s % 2000 - 1000) / 7.0; }
    return r;
}
int main(void) {
    int n = 512; double *a = rand_matrix(n, n, 1), *b = rand_matrix(n, n, 2), *c = malloc(sizeof(double) * n * n);
    for (int i = 0; i < n; i++) for (int j = 0; j < n; j++) { double s = 0; for (int t = 0; t < n; t++) s = s + a[i * n + t] * b[t * n + j]; c[i * n + j] = s; }
    double total = 0; for (int i = 0; i < n * n; i++) total = total + c[i];
    printf("%lld\n%lld\n%lld\n", (long long)total, (long long)(c[0] * 1000.0), (long long)(c[n * n - 1] * 1000.0));
    return 0;
}
