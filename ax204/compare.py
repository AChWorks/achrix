import subprocess, time, os,statistics as st
out={'base':[],'new':[]}
for mode in ['base','new','new','base']*3:
 start=time.monotonic()
 p=subprocess.Popen(['../ax204/'+mode,'mixed_work_cost','--ignored','--nocapture'],stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
 raw=p.stdout.read().decode()
 _,status,r=os.wait4(p.pid,0)
 assert status==0 and '1 passed' in raw,raw
 row=[round((time.monotonic()-start)*1000,2),round((r.ru_utime+r.ru_stime)*1000,2),r.ru_maxrss,r.ru_inblock,r.ru_oublock]
 out[mode].append(row)
 print(mode,row,flush=True)
for key,v in out.items():print('median',key,[st.median(x) for x in zip(*v)])
