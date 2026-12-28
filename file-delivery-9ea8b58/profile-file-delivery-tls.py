#!/usr/bin/env python3
"""Isolated native body delivery comparison; no changes to product or live roots."""
import argparse, ssl, collections, gzip, hashlib, http.client, json, os, pathlib, random, signal, socket, statistics, struct, subprocess, time, uuid, zlib
P=pathlib.Path
ap=argparse.ArgumentParser()
for name in ("repo","work","nginx","module","artifact-root"): ap.add_argument("--"+name,required=True)
a=ap.parse_args()
repo=P(a.repo).resolve(); work=P(a.work).resolve(); work.mkdir()
head=subprocess.check_output(["git","-C",str(repo),"rev-parse","HEAD"],text=True).strip()
assert head=="9ea8b589efa01b8aaf4bb7baf00254949a90847b"
adapter=repo/"profiles/nginx/publication.js"; static=repo/"profiles/nginx/static-location.conf"
assert not subprocess.check_output(["git","-C",str(repo),"status","--porcelain"],text=True)
cert=work/"fixture-cert.pem"; key=work/"fixture-key.pem"
subprocess.run(["openssl","req","-x509","-newkey","rsa:2048","-nodes","-days","1","-subj","/CN=127.0.0.1","-addext","subjectAltName=IP:127.0.0.1","-keyout",str(key),"-out",str(cert)],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
tls=ssl.create_default_context(cafile=str(cert))
root=work/"publication"; objects=root/"objects-v2"; objects.mkdir(parents=True)
def sha(b): return hashlib.sha256(b).hexdigest()
def chunk(k,b): return struct.pack(">I",len(b))+k+b+struct.pack(">I",zlib.crc32(k+b))
rnd=random.Random(195); pixels=rnd.randbytes(512*512*3)
png=b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">IIBBBBB",512,512,8,2,0,0,0))+chunk(b"IDAT",zlib.compress(b"".join(b"\0"+pixels[i:i+1536] for i in range(0,len(pixels),1536))))+chunk(b"IEND",b"")
assets=P(a.artifact_root)/"public/build/assets"
js=max(assets.glob("app-*.js"),key=lambda f:f.stat().st_size).read_bytes()
css=max(assets.glob("style-*.css"),key=lambda f:f.stat().st_size).read_bytes()
vocab=("publication archive content native document policy source generation site account media "
       "immutable selected route rendering review edit text paragraph story public image section").split()
article=b"<html><body>"+b"".join(("<p>"+' '.join(rnd.choices(vocab,k=55))+"</p>").encode() for _ in range(35))+b"</body></html>"
svg=b'<svg xmlns="http://www.w3.org/2000/svg"><text>Example</text></svg>'
bodies={"/article":("html",article),"/asset.css":("css",css),"/asset.js":("js",js),"/image.png":("png",png),"/icon.svg":("svg",svg)}
compressed={}
def generation(name,changed=False,withdraw=False):
    def node(label):
        p=objects/str(uuid.uuid5(uuid.NAMESPACE_URL,"achrix-delivery:"+name+":"+label)); p.mkdir(exist_ok=True); return p
    selected=node("root")
    for route,(kind,body) in {**bodies,"/gone":("gone",b""),"/redirect":("redirect",b"https://example.test/article"),"/broken":("html",None)}.items():
        if changed and route=="/article": body=article.replace(b"<body>",b"<body>UPDATED ")
        if withdraw and route=="/article": kind,body="gone",b""
        h=sha(route.encode()); parent=node("branch:"+h[:2]); leaf=node("leaf:"+h[:4])
        for p,k,c in ((selected,h[:2],parent),(parent,h[2:4],leaf)):
            link=p/k
            if not link.is_symlink(): link.symlink_to("../"+c.name)
        key=leaf/h
        payload=b"\ndefault-src 'none';" if kind=="svg" else b"\n"+body if kind=="redirect" else b""
        key.with_suffix(".record").write_bytes(kind.encode()+b"\n"+route.encode()+payload)
        if kind not in ("gone","redirect") and body is not None:
            f=key.with_suffix("."+kind); f.write_bytes(body)
            if kind in ("html","css","js","svg"):
                gz=gzip.compress(body,compresslevel=6,mtime=0); f.with_suffix(f.suffix+".gz").write_bytes(gz)
                if name=="initial": compressed[route]={"bytes":len(body),"gzip_bytes":len(gz),"sha256":sha(body)}
    return selected
g1=generation("initial");g2=generation("changed",changed=True);g3=generation("withdrawn",withdraw=True)
def activate(gen):
    tmp=root/"next";tmp.symlink_to(gen.relative_to(root));tmp.replace(root/"current")
activate(g1)
variants={"base":"sendfile off; gzip off; gzip_static off;",
          "sendfile":"sendfile on; gzip off; gzip_static off;",
          "dynamic":"sendfile on; gzip on; gzip_static off; gzip_vary on; gzip_comp_level 2; gzip_min_length 1024; gzip_types text/css application/javascript application/xml application/json image/svg+xml text/plain;",
          "precompressed":"sendfile on; gzip off; gzip_static on; gzip_vary on;"}
class Server:
    def __init__(self,name):
        self.name=name; self.dir=work/name; self.dir.mkdir(); (self.dir/"body").mkdir()
        with socket.socket() as s: s.bind(("127.0.0.1",0)); self.port=s.getsockname()[1]
        include=self.dir/"static.conf"
        include.write_text(static.read_text().replace("    etag off;", "    "+variants[name]+"\n    etag off;"))
        conf=self.dir/"nginx.conf"
        conf.write_text(f"""load_module "{a.module}";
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
    location / {{
      set $achrix_publication_root "{root}";
      add_header Cache-Control "no-cache" always;
      add_header X-Content-Type-Options nosniff always;
      js_content achrix.serve;
    }}
    include "{include}";
  }}
}}""")
        cmd=[a.nginx,"-p",str(self.dir),"-c",str(conf)]
        subprocess.run(cmd+["-t"],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        self.proc=subprocess.Popen(cmd,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        try:
            for _ in range(100):
                if self.proc.poll() is not None: raise RuntimeError((self.dir/"error.log").read_text())
                try:
                    with socket.create_connection(("127.0.0.1",self.port),timeout=.2): break
                except OSError: time.sleep(.02)
            else: raise RuntimeError("nginx startup not verified")
        except BaseException: self.close(); raise
    def close(self):
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGQUIT)
            try: self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired: self.proc.kill(); self.proc.wait()
    def conn(self): return http.client.HTTPSConnection("127.0.0.1",self.port,timeout=10,context=tls)
    def cpu(self):
        raw=P(f"/proc/{self.proc.pid}/stat").read_text().rsplit(")",1)[1].split()
        return (int(raw[11])+int(raw[12]))/os.sysconf("SC_CLK_TCK")
def request(c,route,method="GET",headers=None):
    c.request(method,route,headers=headers or {})
    r=c.getresponse(); return r.status,r.read(),{k.lower():v for k,v in r.getheaders()}
def decoded(b,h):
    return gzip.decompress(b) if h.get("content-encoding")=="gzip" else b
def once(server,route,method="GET",headers=None):
    c=server.conn()
    try: return request(c,route,method,headers)
    finally: c.close()
def functional(s):
    activate(g1); n=s.name; cases={}
    for route,(kind,body) in bodies.items():
        for enc in ("identity","gzip","gzip;q=0"):
            status,b,h=once(s,route,headers={"Accept-Encoding":enc})
            assert status==200 and decoded(b,h)==body and h["cache-control"]=="no-cache" and "etag" not in h,(n,route,enc,h)
            assert h["x-content-type-options"]=="nosniff"
            assert (h.get("content-encoding")=="gzip") == (enc=="gzip" and ((n=="dynamic" and kind in ("html","css","js")) or (n=="precompressed" and kind in ("html","css","js","svg")))), (n,route,enc,h)
            if h.get("content-encoding")=="gzip": assert "accept-encoding" in h.get("vary","").lower()
            if kind=="svg": assert h.get("content-security-policy")=="default-src 'none';"
            cases[route+" "+enc]={"status":status,"bytes":len(b),"encoding":h.get("content-encoding"),"vary":h.get("vary")}
    status,b,h=once(s,"/asset.js","HEAD",{"Accept-Encoding":"identity"}); assert status==200 and b==b"" and int(h["content-length"])==len(js)
    status,b,h=once(s,"/asset.js",headers={"Range":"bytes=5-42","Accept-Encoding":"identity"}); assert status==206 and b==js[5:43] and h["content-range"]==f"bytes 5-42/{len(js)}"
    status,b,h=once(s,"/asset.js",headers={"Range":"bytes=5-42","Accept-Encoding":"gzip"})
    cases["negotiated-range"]={"status":status,"bytes":len(b),"encoding":h.get("content-encoding"),"range":h.get("content-range")}
    if status==206:
        if h.get("content-encoding")=="gzip":
            full=once(s,"/asset.js",headers={"Accept-Encoding":"gzip"})[1]
            assert b==full[5:43] and h["content-range"]==f"bytes 5-42/{len(full)}"
        else: assert b==js[5:43]
    else: assert status==200 and decoded(b,h)==js
    for route,want in (("/gone",410),("/redirect",308),("/missing",404),("/broken",503)):
        status,b,h=once(s,route,headers={"Accept-Encoding":"gzip"}); assert status==want,(n,route,status)
        if want==308: assert h.get("location")=="https://example.test/article"
    activate(g2); status,b,h=once(s,"/article",headers={"Accept-Encoding":"gzip","If-Modified-Since":"Sat, 01 Jan 2100 00:00:00 GMT"})
    assert status==200 and decoded(b,h)==article.replace(b"<body>",b"<body>UPDATED ")
    activate(g3); assert once(s,"/article",headers={"Accept-Encoding":"gzip"})[0]==410
    activate(g1)
    return cases
scenarios={"small_text":(["/article","/asset.css"],500),"large_text":(["/asset.js"],180),"large_binary":(["/image.png"],180)}
def measure(server,paths,count):
    c=server.conn(); times=[]; nbytes=0; enc=0; headers={"Accept-Encoding":"gzip"}
    try:
        for i in range(30): request(c,paths[i%len(paths)],headers=headers)
        start=server.cpu(); wall=time.perf_counter_ns()
        for i in range(count):
            route=paths[i%len(paths)]; t=time.perf_counter_ns()
            status,b,h=request(c,route,headers=headers)
            times.append(time.perf_counter_ns()-t)
            assert status==200 and len(b)>0
            nbytes+=len(b); enc+=h.get("content-encoding")=="gzip"
        elapsed=(time.perf_counter_ns()-wall)/1e9
        return {"cpu_us_per_request":round((server.cpu()-start)*1e6/count,2),"body_bytes_per_request":nbytes/count,"median_ms":round(statistics.median(times)/1e6,4),"wall_seconds":elapsed,"gzip_responses":enc}
    finally: c.close()
servers={}; results={}; checks={}
try:
    for name in variants: servers[name]=Server(name)
    for n,s in servers.items():
        checks[n]=functional(s); print("PASS",n,"identity/gzip, no-cache, CSP, HEAD, Range, immediate publication and withdrawal",flush=True)
    for name,(paths,count) in scenarios.items():
        rows=[]; order=list(variants)
        for i in range(4):
            row={n:measure(servers[n],paths,count) for n in order[i:]+order[:i]}
            rows.append(row)
        results[name]=rows
        print(name,{n:{k:statistics.median(r[n][k] for r in rows) for k in ("cpu_us_per_request","body_bytes_per_request","median_ms")} for n in order},flush=True)
    evidence={"head":head,"adapter_sha256":sha(adapter.read_bytes()),"static_sha256":sha(static.read_bytes()),"nginx_sha256":sha(P(a.nginx).read_bytes()),"module_sha256":sha(P(a.module).read_bytes()),"variants":variants,"fixture":"isolated same immutable tree, loopback HTTPS with a locally trusted synthetic certificate, one worker/client, warm cache, no live data; actual built app JS/CSS treated as sample compressible public assets, synthetic HTML and PNG; precompressed sidecars are not accepted product format", "samples":compressed,"image_bytes":len(png),"scenarios":scenarios,"checks":checks,"results":results}
    (work/"result.json").write_text(json.dumps(evidence,indent=2)+"\n")
finally:
    for s in servers.values(): s.close()
