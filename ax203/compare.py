import os,subprocess,statistics as st,re
d='../ax203/'
data={'base':[],'new':[]}
for mode in ['base','new','new','base']*3:
 proc=subprocess.Popen([d+mode,'sparse_topology_cost','--ignored','--nocapture'],stdout=subprocess.PIPE)
 raw=proc.stdout.read().decode()
 pid,status,r=os.wait4(proc.pid,0)
 assert status==0 and '1 passed' in raw
 row=[int(v) for v in re.findall(r'(?:layouts_us|clones_us)=(\d+)',raw)]+[round((r.ru_utime+r.ru_stime)*1000,2),r.ru_maxrss]
 data[mode].append(row)
 print(mode,row,flush=True)
for mode,rows in data.items():print('median',mode,[st.median(values) for values in zip(*rows)])
