import os, re, time, subprocess, pathlib, collections,json
D=pathlib.Path(__file__).resolve().parent
os.chdir(D)
for case,n in [('mixed',16),('unique',16)]:
 for b in ['old','base','base','old']*2:
  exe=str(D/'control.test')
  p=subprocess.Popen([exe,'mixed_work_cost','--ignored','--nocapture'],stdout=subprocess.PIPE,stderr=subprocess.STDOUT,env=dict(os.environ,**({'VERIFY_203':'1'} if b=='old' else {}),COUNT=str(n),REUSE=str(1 if case=='unique' else 16)))
  top=collections.Counter()
  while p.poll() is None:
   try:
    maps=pathlib.Path(f'/proc/{p.pid}/smaps').read_text()
   except OSError:break
   if exe not in maps: continue
   counts=collections.Counter()
   for region in re.split(r'(?m)^(?=[0-9a-f]+-[0-9a-f]+ )',maps)[1:]:
    parts=region.split('\n',1)[0].split()
    anon=int(re.search(r'Anonymous:\s+(\d+)',region)[1])
    rss=int(re.search(r'Rss:\s+(\d+)',region)[1])
    counts['anon']+=anon
    counts['rss']+=rss
    counts[parts[1] if parts[-1]==exe else 'other']+=rss-anon
   if counts['rss']>top['rss']:top=counts
   time.sleep(.015)
  assert p.wait()==0 and b'1 passed' in p.stdout.read()
  assert top['rss']
  print(json.dumps([case,b,top]),flush=True)
