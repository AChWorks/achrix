import time,pathlib as p,os
f=p.Path('profile.log')
for _ in range(1200):
 if 'PASS-readiness' in f.read_text() or 'server stopped' in f.read_text(): break
 for x in p.Path('/proc').glob('[0-9]*/comm'):
  try:
   if not x.read_text().startswith(('web_management','web')): continue
   a=x.parent
   if 'postgres_publication_growth' not in (a/'cmdline').read_text():continue
   sched=[list(map(int,t.read_text().split())) for t in (a/'task').glob('*/schedstat')]
   print(round(time.time(),2),f.stat().st_size,*[sum(col) for col in zip(*sched)],*(p.Path('/proc/pressure/'+kind).read_text().splitlines()[0].split('=')[-1] for kind in ('cpu','io')),flush=True)
  except OSError:pass
 time.sleep(0.5)
