#include <stdio.h>
static long long fib(long long n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
int main(void) {
    long long r = fib(35);
    if (r == 9227465) printf("fib(35) = %lld\n", r);
    return 0;
}
