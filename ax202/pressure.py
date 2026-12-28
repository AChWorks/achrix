from pathlib import Path
s=Path('disk.log').read_bytes()
watch=[list(map(float,x.split())) for x in Path('diskwatch.log').read_text().splitlines()]
import re
print('mode seconds process_cpu_s runqueue_s host_cpu_pressure_pct host_io_pressure_pct')
for m in re.finditer(rb'^PROFILE mode=(\d).*?^Growth global settings: affected=1064 duration_ms=(\d+)',s,re.M|re.S):
 k=s.rfind(b'PROFILE mode=',m.start(),m.end())
 end=next((a for a in watch if a[1]>=m.end()),None)
 duration=int(m[2])/1000
 if not end:continue
 start=min(watch,key=lambda a:abs(end[0]-duration-a[0]))
 dt=end[0]-start[0]
 if not dt:continue
 print(chr(s[k+13]),duration,*(round((end[i]-start[i])/1e9,2) for i in [2,3]),*(round((end[i]-start[i])/1e4/dt,1) for i in [5,6]))
