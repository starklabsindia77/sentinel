count = 0
for n in range(2, 2000000):
    prime = True
    for d in range(2, n):
        if d * d > n:
            break
        if n % d == 0:
            prime = False
            break
    if prime:
        count += 1
if count == 148933:
    print(f"primes = {count}")
