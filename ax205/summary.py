import json,sys,statistics as stats,collections,pathlib
d=pathlib.Path(__file__).parent
for name in sys.argv[1:]:
 out=collections.defaultdict(list)
 for l in (d/(name+'.jsonl')).read_text().splitlines():
  case,version,m,raw=json.loads(l)
  out[case,version].append(m)
 print('case bin n wall cpu rss anon file rchar read_bytes swap peak_rss anon@peak file@peak stage_us [io] anonEnd fileEnd')
 for k,v in out.items():
  print(*k,len(v),*[round(stats.median(i),2) for i in zip(*v)])
