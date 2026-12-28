import json,statistics,collections,sys
r=collections.defaultdict(list)
for line in open(sys.argv[1]):
 s,n,m,a=json.loads(line);r[s,n,m].append(a)
for k,v in r.items(): print(k,len(v),[round(statistics.median(z),2) for z in zip(*v)])
