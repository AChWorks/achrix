from statistics import median,mean
rows=[l.split() for l in open('bench.log') if l.startswith('BENCH ')]
assert len(rows)==16
for i,row in enumerate(rows):
 assert int(row[1])==i and row[2]==('tree' if i%4 in (1,2) else 'old_bench_tree')
for kind in ['old_bench_tree','tree']:
 a=[list(map(int,r[3:])) for r in rows if r[2]==kind]
 print(kind,len(a),[median(col) for col in zip(*a)],'mean', [mean(col) for col in zip(*a)])
for j in (3,4):
 print('cycle differences us',[(int(rows[i+1][j])+int(rows[i+2][j])-int(rows[i][j])-int(rows[i+3][j]))/2 for i in range(0,16,4)])
