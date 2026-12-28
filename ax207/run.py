from pathlib import Path
import os,re,subprocess,time,json,signal
bin=next(p for p in Path('target/debug/deps').glob('app-*') if p.is_file() and os.access(p,os.X_OK))
for slots,n in [('012',4096),('0',4096)]:
 for mode in (['prep'] if slots=='012' else [])+['idle','raw','verify','reclaim','reclaim','verify','raw','idle']*2:
  start=time.monotonic()
  p=subprocess.Popen([str(bin),'sql_overlap','--ignored','--nocapture'],env=dict(os.environ,SLOTS=slots,COUNT=str(n),MODE=mode),stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
  high=[0]*3
  while True:
   pid,status,r=os.wait4(p.pid,os.WNOHANG)
   if pid:break
   if time.monotonic()-start>60:p.kill();raise RuntimeError('timeout')
   try:
    d=dict(re.findall(r'^(RssAnon|RssFile|VmSwap):\s+(\d+)',Path(f'/proc/{p.pid}/status').read_text(),re.M))
    high=list(map(max,high,[int(d.get(k,0)) for k in ('RssAnon','RssFile','VmSwap')]))
   except OSError: pass
   time.sleep(.002)
  p.returncode=os.waitstatus_to_exitcode(status)
  raw=p.stdout.read().decode()
  assert status==0 and '1 passed' in raw,raw
  times=dict(re.findall(r'slot=(\d+) us=(\d+)',raw))
  assert len(times)==len(slots)
  print(json.dumps([slots,n,mode,[(time.monotonic()-start)*1000,1000*(r.ru_utime+r.ru_stime),r.ru_maxrss,*high,*[int(times[s])/1000 for s in slots]]]),flush=True)
