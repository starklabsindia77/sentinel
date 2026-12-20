const words = ["alpha", "beta", "gamma", "delta", "epsilon"];
let chars = 0, same = 0;
for (let i = 0; i < 1000000; i++) {
    let line = "";
    for (let j = 0; j < 8; j++) line = line + words[(i + j) % 5] + ",";
    chars += line.length;
    if (line === "alpha,beta,gamma,delta,epsilon,alpha,beta,gamma,") same++;
}
if (chars === 49600000 && same === 200000) console.log("text = " + chars + " " + same);
