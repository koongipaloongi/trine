#include <stdio.h>
#include <stdlib.h>
typedef struct T { struct T *l, *r; } T;
static T *make(int d) { T *t = malloc(sizeof(T)); if (d == 0) { t->l = malloc(sizeof(T)); t->r = malloc(sizeof(T)); t->l->l = t->l->r = t->r->l = t->r->r = NULL; } else { t->l = make(d - 1); t->r = make(d - 1); } return t; }
/* a leaf is a node with no children: check counts Node(..) nodes only, like the other versions */
static long check(T *t) { if (!t->l) return 0; return 1 + check(t->l) + check(t->r); }
static void del(T *t) { if (t->l) { del(t->l); del(t->r); } free(t); }
int main(void) {
    int max_depth = 16;
    T *s = make(max_depth + 1); printf("stretch %ld\n", check(s)); del(s);
    T *long_lived = make(max_depth);
    for (int d = 4; d <= max_depth; d += 2) {
        long iters = 1L << (max_depth - d + 4), total = 0;
        for (long i = 0; i < iters; i++) { T *t = make(d); total += check(t); del(t); }
        printf("%ld trees of depth %d check %ld\n", iters, d, total);
    }
    printf("long lived %ld\n", check(long_lived)); del(long_lived);
    return 0;
}
