total = 0
for i in range(100000000):
    r = i % 1000003
    total += (r * r) % 1000003
if total == 49989740923750:
    print(f"loop = {total}")
