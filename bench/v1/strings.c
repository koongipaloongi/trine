#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(void) {
    int n = 300000; size_t cap = 1 << 20, len = 0; char *text = malloc(cap);
    for (int i = 0; i < n; i++) {
        char buf[64]; int k = snprintf(buf, sizeof buf, "%sitem%d,%d,%d", i ? "\n" : "", i, i * 7 % 1000, i % 13);
        if (len + k + 1 > cap) { cap *= 2; text = realloc(text, cap); }
        memcpy(text + len, buf, k); len += k;
    }
    text[len] = 0;
    long total = 0; size_t longest = 0;
    char *line = text;
    while (line) {
        char *nl = strchr(line, '\n'); if (nl) *nl = 0;
        char *c1 = strchr(line, ','), *c2 = strchr(c1 + 1, ',');
        size_t l0 = c1 - line; if (l0 > longest) longest = l0;
        long a = 0, b = 0; for (char *p = c1 + 1; p < c2; p++) a = a * 10 + (*p - '0'); for (char *p = c2 + 1; *p; p++) b = b * 10 + (*p - '0');
        total += a * b;
        if (nl) { *nl = '\n'; line = nl + 1; } else line = NULL;
    }
    printf("%ld\n%zu\n%zu\n", total, longest, len);
    return 0;
}
