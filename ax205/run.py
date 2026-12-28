import subprocess as sp, os, time, re, statistics, sys,json
from pathlib import Path
D=Path(__file__).resolve().parent
os.chdir(D)
def run(bin,scenario,env):
 cmd=['./'+bin]
 if bin.endswith('.test'):cmd+=['stage_cost' if 'ARCHIVE'in env else 'retained_graph_cost' if 'GRAPH'in env else 'mixed_work_cost','--ignored','--nocapture']
 start=time.monotonic()
 p=sp.Popen(cmd,env=dict(os.environ,**{k:str(v) for k,v in env.items()}),stdout=sp.PIPE,stderr=sp.STDOUT)
 high=[0]*6;peak=[0]*3
 while True:
  pid,status,r=os.wait4(p.pid,os.WNOHANG)
  if pid:break
  try:
   if os.readlink(f"/proc/{p.pid}/exe")!=str(D/bin):continue
   fields={k:int(v) for k,v in re.findall(r'^(VmRSS|RssAnon|RssFile|rchar|read_bytes|VmSwap):\s*(\d+)',(Path(f'/proc/{p.pid}/status').read_text()+Path(f'/proc/{p.pid}/io').read_text()),re.M)}
   sample=[fields.get(k,0) for k in ('VmRSS','RssAnon','RssFile','rchar','read_bytes','VmSwap')]
   if sample[0]>peak[0]:peak=sample[:3]
   high=list(map(max,high,sample))
  except OSError:pass
  time.sleep(.004)
 p.returncode=os.waitstatus_to_exitcode(status)
 raw=p.stdout.read().decode()
 assert status==0 and (len(cmd)==1 or '1 passed' in raw),raw
 metrics=[round((time.monotonic()-start)*1000,2),round((r.ru_utime+r.ru_stime)*1000,2),r.ru_maxrss,*high[1:],*peak]
 for k in ['stage_us','rchar','RssAnon','RssFile']:
  match=re.search(k+r'[:=]\s*(\d+)',raw)
  if match: metrics.append(int(match[1]))
 print(json.dumps([scenario,bin,metrics,raw]),flush=True)
def series(a,b,scenario,env,n):
 for bin in [a,b,b,a]*n:run(bin,scenario,env)
if sys.argv[1]=='graph':
 for n in (128,4096):series('base.test','new.test','graph'+str(n),dict(COUNT=n,GRAPH=1),2)
 sys.exit()
if sys.argv[1]=='mixed':
 for key,n,k,size,jobs,pages,reps in [('mixed',16,16,1048576,3,128,3),('verify',16,16,1048576,0,0,2),('unique',16,1,1048576,0,0,2),('many',1024,2,1024,0,0,2),('publish',16,16,1048576,0,128,2),('jpeg',16,16,1048576,3,0,2),('serial',16,16,1048576,1,128,2),('equal',16,1,1048576,3,128,2)]:
  series('old.test','base.test',key,dict(COUNT=n,REUSE=k,BYTES=size,JOBS=jobs,PAGES=pages),reps)
else:
 for key in sys.argv[4:]:
  series(sys.argv[2],sys.argv[3],key,dict(COUNT=key.split('-')[0],ARCHIVE=key+'.tgz'),int(sys.argv[1]))
