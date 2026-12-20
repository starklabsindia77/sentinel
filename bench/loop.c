#include <stdio.h>
int main(void) {
    long long total = 0;
    for (long long i = 0; i < 100000000; i++) {
        long long r = i % 1000003;
        total += (r * r) % 1000003;
    }
    if (total == 49989740923750LL) printf("loop = %lld\n", total);
    return 0;
}
