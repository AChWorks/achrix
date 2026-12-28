from pathlib import Path
import os,subprocess,statistics as st,time
bin=max((x for x in Path('target/debug/deps').glob('app-*') if os.access(x,os.X_OK)),key=lambda p:p.stat().st_mtime)
print(bin)
data={'true':[],'false':[]}
for mode in ['false','true','true','false']*2:
 start=time.monotonic()
 proc=subprocess.Popen([bin,'shared_decode_cost','--ignored','--nocapture'],env=dict(os.environ,ACHRIX_TEST_SHARED=mode),stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
 raw=proc.stdout.read().decode()
 pid,status,r=os.wait4(proc.pid,0)
 assert status==0 and '1 passed' in raw,raw
 row=[round((time.monotonic()-start)*1000,2),round((r.ru_utime+r.ru_stime)*1000,2),r.ru_maxrss]
 data[mode].append(row)
 print(mode,row,flush=True)
 if mode=='true':print(raw)
for mode,rows in data.items():print('median',mode,[st.median(values) for values in zip(*rows)])
