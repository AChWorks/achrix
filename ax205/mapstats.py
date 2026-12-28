import json,statistics,sys,collections
for name in sys.argv[1:]:
 samples=collections.defaultdict(list)
 for line in open(name+'.jsonl'):
  c,v,m=json.loads(line);samples[c,v].append(m)
 for k,v in samples.items():print(k,len(v),{i:statistics.median(x[i] for x in v) for i in v[0]})
