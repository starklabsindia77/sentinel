// Every product stays below 2^53, so plain numbers are exact.
let total = 0;
for (let i = 0; i < 100000000; i++) {
    const r = i % 1000003;
    total += (r * r) % 1000003;
}
if (total === 49989740923750) console.log("loop = " + total);
