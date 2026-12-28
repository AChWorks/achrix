import csv,subprocess,pathlib,sys,json,os,statistics
p=pathlib.Path(sys.argv[1]); samples=p.parent/'samples'
results=[]
for i in range(5):
 for v in (('base','candidate') if i%2==0 else ('candidate','base')):
  root=p/f'{v}-{i}'
  with (p/f'{v}-{i}.csv').open('w') as out:
   proc=subprocess.Popen([str(p/'stage-probe'),v,str(root),str(samples)],stdout=out)
   _,status,usage=os.wait4(proc.pid,0); proc.returncode=os.waitstatus_to_exitcode(status)
   assert proc.returncode==0
  stats={}
  for row in csv.reader((p/f'{v}-{i}.csv').read_text().splitlines()):
   name,*vals=row; stats[name]=dict(zip(('wall_ms','directories','entries_read','links','files','bytes'),[float(vals[0]),*map(int,vals[1:])]))
  user,system,rss=usage.ru_utime,usage.ru_stime,usage.ru_maxrss
  unique={}
  for folder,dirs,files in os.walk(root,followlinks=False):
   for name in files:
    item=pathlib.Path(folder)/name
    if item.is_symlink():continue
    st=item.stat(); unique[(st.st_dev,st.st_ino)]=(st.st_size,st.st_blocks*512,name.endswith('.gz'))
  results.append(dict(variant=v,round=i,stages=stats,cpu_seconds=user+system,peak_rss_kib=rss,unique_files=len(unique),allocated_bytes=sum(x[1] for x in unique.values()),gzip_files=sum(x[2] for x in unique.values()),gzip_bytes=sum(x[0] for x in unique.values() if x[2])))
(p/'paired-results.json').write_text(json.dumps(results,indent=2)+'\n')
for v in ('base','candidate'):
 group=[x for x in results if x['variant']==v]
 print(v,json.dumps({'stage_ms':{s:statistics.median(x['stages'][s]['wall_ms'] for x in group) for s in ('full','incremental','verify')},'work':{s:{k:value for k,value in group[0]['stages'][s].items() if k!='wall_ms'} for s in ('full','incremental','verify')},**{k:statistics.median(x[k] for x in group) for k in ('cpu_seconds','peak_rss_kib','unique_files','allocated_bytes','gzip_files','gzip_bytes')}},sort_keys=True))
