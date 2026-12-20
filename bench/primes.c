#include <stdio.h>
int main(void) {
    long long count = 0;
    for (long long n = 2; n < 2000000; n++) {
        int prime = 1;
        for (long long d = 2; d < n; d++) {
            if (d * d > n) break;
            if (n % d == 0) { prime = 0; break; }
        }
        if (prime) count++;
    }
    if (count == 148933) printf("primes = %lld\n", count);
    return 0;
}
