from statistics import median
from collections import defaultdict
s=defaultdict(list)
for line in open('alloc.out'):
 if line.startswith('allocation '):
  _,old,n,start,peak,end=line.split()
  s[n,old].append([int(start),int(peak),int(end)])
for k,v in s.items():print(k,len(v),[median(x) for x in zip(*v)])
