import re,statistics as st
from pathlib import Path
rows=[]
for line in Path(__import__('sys').argv[1] if len(__import__('sys').argv)>1 else 'profile.log').read_text().splitlines():
 if line.startswith('PROFILE '):
  m,stage,d,file,h,sy,r,_,files,dirs,reused=map(int,re.findall(r'\d+',line))
 if line.startswith('GRAPH '):g=int(line.split()[1])
 if line.startswith('Growth global settings:'):
  total,q=map(int,re.search(r'duration_ms=(\d+) all_calls=(\d+)',line).groups())
  assert bool(reused)==bool(m&1)
  rows.append([m,total,stage/1000,g/1000,total-stage/1000-g/1000,d/1e6,file/1e6,h/1e6,sy/1e6,r/1e6,files,dirs,reused,q])
print('mode elapsed stage graph other dirsync filesync carrylink symlink recordlink files dirs reused sql')
for row in rows:print(*[round(v,2) for v in row])
rows=rows[1:]
if len(rows)==16:
 for group in [[0],[1],[2],[3],[0,2],[1,3],[0,1],[2,3]]:
  data=[r[1:] for r in rows if r[0] in group]
  print(group,'med',*[round(st.median(x),2) for x in zip(*data)])
 for toggled in [1,2]:
  pairs=[]
  for k in range(0,16,4):
   block={r[0]:r[1:] for r in rows[k:k+4]}
   for i in range(4):
    if not i&toggled:pairs.append([a-b for a,b in zip(block[i+toggled],block[i])])
  print('factor',toggled,'paired med',*[round(st.median(x),2) for x in zip(*pairs)])
  print('elapsed differences',[d[0] for d in pairs])
