let count = 0;
for (let n = 2; n < 2000000; n++) {
    let prime = true;
    for (let d = 2; d < n; d++) {
        if (d * d > n) break;
        if (n % d === 0) { prime = false; break; }
    }
    if (prime) count++;
}
if (count === 148933) console.log("primes = " + count);
