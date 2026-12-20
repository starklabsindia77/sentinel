#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(void) {
    const char *words[] = {"alpha", "beta", "gamma", "delta", "epsilon"};
    const char *target = "alpha,beta,gamma,delta,epsilon,alpha,beta,gamma,";
    long long chars = 0, same = 0;
    for (long long i = 0; i < 1000000; i++) {
        size_t len = 0, cap = 16;
        char *line = malloc(cap);
        for (long long j = 0; j < 8; j++) {
            const char *w = words[(i + j) % 5];
            size_t n = strlen(w);
            if (len + n + 1 > cap) { cap *= 2; if (len + n + 1 > cap) cap = len + n + 1; line = realloc(line, cap); }
            memcpy(line + len, w, n); len += n; line[len++] = ',';
        }
        chars += len;
        if (len == strlen(target) && memcmp(line, target, len) == 0) same++;
        free(line);
    }
    if (chars == 49600000 && same == 200000) printf("text = %lld %lld\n", chars, same);
    return 0;
}
