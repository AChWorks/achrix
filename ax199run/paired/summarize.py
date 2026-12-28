import statistics as st, math
rows=[dict(w.split('=') for w in line.split()[1:]) for line in open('measure.log') if line.startswith('PAIRED index=')]
assert len(rows)==1022
for i,r in enumerate(rows):
 v='new' if i//16%4 in (0,3) else 'old'
 assert int(r['index'])==i and r['variant']==v and int(r[v+'_checks'])==9 and int(r[('old' if v=='new' else 'new')+'_checks'])==0
def series(rows,v):return [int(r['elapsed_us'])/1000 for r in rows if r['variant']==v]
for v in ['old','new']:
 a=series(rows,v)
 print(v,len(a),st.mean(a),st.median(a),sorted(a)[math.ceil(len(a)*.95)-1])
ds=[st.mean(series(rows[i:i+64],'new'))-st.mean(series(rows[i:i+64],'old')) for i in range(0,960,64)]
print('delta',ds,st.mean(ds),st.median(ds))
