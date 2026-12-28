#!/usr/bin/env python3
# Focused native serving from real before/after Tree::stage artifacts.
import argparse,collections,gzip,hashlib,http.client,json,os,pathlib,random,signal,socket,ssl,statistics,subprocess,time
P=pathlib.Path
ap=argparse.ArgumentParser()
for n in ('work','nginx','module'):ap.add_argument('--'+n,required=True)
a=ap.parse_args(); work=P(a.work).resolve(); samples=work.parent.parent/'samples'; parent=work.parent
cert=work/'fixture-cert.pem'; key=work/'fixture-key.pem'
subprocess.run(['openssl','req','-x509','-newkey','rsa:2048','-nodes','-days','1','-subj','/CN=127.0.0.1','-addext','subjectAltName=IP:127.0.0.1','-keyout',str(key),'-out',str(cert)],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
tls=ssl.create_default_context(cafile=str(cert))
variants={'base':'gzip off; gzip_static off; gzip_vary off;', 'candidate':'gzip off; gzip_static on; gzip_vary on;'}
class Server:
 def __init__(self,name):
  self.name=name; self.dir=work/name; self.dir.mkdir(); (self.dir/'body').mkdir()
  with socket.socket() as s:s.bind(('127.0.0.1',0));self.port=s.getsockname()[1]
  conf=self.dir/'nginx.conf';root=parent/(name+'-0'); adapter=work/(name+'.js');static=work/'static-location.conf'
  conf.write_text(f'''load_module "{a.module}";
daemon off;
master_process off;
worker_processes 1;
pid "{self.dir}/nginx.pid";
error_log "{self.dir}/error.log" error;
events {{ worker_connections 128; }}
http {{
  access_log off; keepalive_requests 20000;
  client_body_temp_path "{self.dir}/body";
  proxy_temp_path "{self.dir}/body";
  fastcgi_temp_path "{self.dir}/body";
  uwsgi_temp_path "{self.dir}/body";
  scgi_temp_path "{self.dir}/body";
  js_import achrix from "{adapter}";
  server {{
    listen 127.0.0.1:{self.port} ssl;
    ssl_certificate "{cert}";
    ssl_certificate_key "{key}";
    sendfile off; {variants[name]}
    location / {{
      set $achrix_publication_root "{root}";
      add_header Cache-Control "no-cache" always;
      add_header X-Content-Type-Options nosniff always;
      js_content achrix.serve;
    }}
    include "{static}";
  }}
}}''')
  cmd=[a.nginx,'-p',str(self.dir),'-c',str(conf)]
  subprocess.run(cmd+['-t'],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
  self.proc=subprocess.Popen(cmd,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
  try:
   for _ in range(100):
    if self.proc.poll() is not None:raise RuntimeError((self.dir/'error.log').read_text())
    try:
     with socket.create_connection(('127.0.0.1',self.port),timeout=.2):break
    except OSError:time.sleep(.02)
   else:raise RuntimeError('nginx startup not verified')
  except BaseException:self.close();raise
 def close(self):
  if self.proc.poll() is None:
   self.proc.send_signal(signal.SIGQUIT)
   try:self.proc.wait(timeout=5)
   except subprocess.TimeoutExpired:self.proc.kill();self.proc.wait()
 def conn(self):return http.client.HTTPSConnection('127.0.0.1',self.port,timeout=10,context=tls)
 def cpu(self):
  raw=P(f'/proc/{self.proc.pid}/stat').read_text().rsplit(')',1)[1].split();return (int(raw[11])+int(raw[12]))/os.sysconf('SC_CLK_TCK')
def request(c,route,enc='gzip'):
 c.request('GET',route,headers={'Accept-Encoding':enc});r=c.getresponse();return r.status,r.read(),{k.lower():v for k,v in r.getheaders()}
files={p.name:p.read_bytes() for p in samples.iterdir()};files['synthetic-article-063.html']+=b'<p>Updated</p>'
js=max((f for f in files if f.endswith('.js')),key=lambda f:len(files[f])); css=next(f for f in files if f.endswith('.css')); article='synthetic-article-063.html'; tiny='tiny-0.svg'
scenarios={'large_text':([js],250,'gzip'),'small_text':([article,css],750,'gzip'),'tiny_svg':([tiny],1200,'gzip'),'identity_large':([js],250,'identity')}
checks={};results={};servers={}
try:
 for n in variants:servers[n]=Server(n)
 for n,s in servers.items():
  c=s.conn();checked=0;encodings=0;total=0;body_bytes=0
  try:
   for f,body in sorted(files.items()):
    for enc in ('identity','gzip','gzip;q=0'):
     status,b,h=request(c,'/'+f,enc);compressed=h.get('content-encoding')=='gzip'
     assert status==200 and (gzip.decompress(b) if compressed else b)==body and h['cache-control']=='no-cache' and 'etag' not in h,(n,f,enc,status,h)
     if f.endswith('.svg'):assert h['content-security-policy']=="default-src 'none';"
     assert not compressed or (enc=='gzip' and n=='candidate' and 'accept-encoding' in h.get('vary','').lower())
     if enc=='gzip':total+=len(body);body_bytes+=len(b);encodings+=compressed
     checked+=1
  finally:c.close()
  checks[n]={'checked':checked,'encoded_routes':encodings,'identity_bytes':total,'body_bytes':body_bytes}
  print('PASS',n,checks[n],flush=True)
 for name,(names,count,encoding) in scenarios.items():
  rows=[]
  for i in range(5):
   row={}
   for n in (('base','candidate') if i%2==0 else ('candidate','base')):
    s=servers[n];c=s.conn();times=[];nbytes=0;encoded=0
    try:
     for j in range(30):request(c,'/'+names[j%len(names)],encoding)
     start=s.cpu();wall=time.perf_counter_ns()
     for j in range(count):
      t=time.perf_counter_ns();code,b,h=request(c,'/'+names[j%len(names)],encoding);times.append(time.perf_counter_ns()-t);assert code==200
      nbytes+=len(b);encoded+=h.get('content-encoding')=='gzip'
     row[n]={'cpu_us_per_request':round((s.cpu()-start)*1e6/count,2),'body_bytes_per_request':nbytes/count,'median_ms':round(statistics.median(times)/1e6,4),'wall_seconds':(time.perf_counter_ns()-wall)/1e9,'gzip_responses':encoded}
    finally:c.close()
   rows.append(row)
  results[name]=rows
  print(name,{n:{k:statistics.median(r[n][k] for r in rows) for k in ('cpu_us_per_request','body_bytes_per_request','median_ms')} for n in variants},flush=True)
 def sha(p):return hashlib.sha256(P(p).read_bytes()).hexdigest()
 (work/'result.json').write_text(json.dumps({'base':'6da8656e906c092c3be6108b3d7d41050eb21045','candidate':'343f16753b4195ba1b5a7c70d3eebba3b0b025c5','profile':'one native Nginx process and warm persistent loopback TLS client per variant, actual staged output, sendfile and dynamic gzip off; concurrent disposable Dev native test may add latency noise, CPU from proc stat, not capacity','adapter_sha256':{n:sha(work/(n+'.js')) for n in variants},'static_sha256':sha(work/'static-location.conf'),'nginx_sha256':sha(a.nginx),'module_sha256':sha(a.module),'scenarios':scenarios,'checks':checks,'results':results},indent=2)+'\n')
finally:
 for s in servers.values():s.close()
