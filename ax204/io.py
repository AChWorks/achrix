import subprocess,time,statistics as st
from pathlib import Path
out={'base':[],'new':[]}
for mode in ['new','base','base','new']*2:
 p=subprocess.Popen(['../ax204/'+mode,'mixed_work_cost','--ignored','--nocapture'],stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
 high=[0]*5
 while p.poll() is None:
  try:
   fields={}
   for f in ['status','io']:
    for line in Path(f'/proc/{p.pid}/{f}').read_text().splitlines():
     k,_,v=line.partition(':')
     if k in ('VmHWM','RssAnon','RssFile','rchar','read_bytes'):fields[k]=int(v.split()[0])
   high=[max(a,fields.get(k,0)) for a,k in zip(high,('VmHWM','RssAnon','RssFile','rchar','read_bytes'))]
  except (OSError,ValueError):pass
  time.sleep(.005)
 assert p.returncode==0
 out[mode].append(high)
 print(mode,high,flush=True)
for mode,rows in out.items():print('median',mode,[st.median(x) for x in zip(*rows)])
