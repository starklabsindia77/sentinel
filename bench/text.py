words = ["alpha", "beta", "gamma", "delta", "epsilon"]
chars = same = 0
for i in range(1000000):
    line = ""
    for j in range(8):
        line = line + words[(i + j) % 5] + ","
    chars += len(line)
    if line == "alpha,beta,gamma,delta,epsilon,alpha,beta,gamma,":
        same += 1
if chars == 49600000 and same == 200000:
    print(f"text = {chars} {same}")
