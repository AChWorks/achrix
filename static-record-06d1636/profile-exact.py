#!/usr/bin/env python3
"""Focused synthetic native-publication route profile; no CMS or live data."""
import argparse, collections, hashlib, http.client, json, os, pathlib, random, signal, socket, statistics, subprocess, time, uuid
P=pathlib.Path
ap=argparse.ArgumentParser()
ap.add_argument("--repo",required=True); ap.add_argument("--work",required=True)
ap.add_argument("--nginx",required=True); ap.add_argument("--module",required=True)
ap.add_argument("--requests",type=int,default=6000); ap.add_argument("--rounds",type=int,default=3)
a=ap.parse_args()
repo=P(a.repo).resolve(); work=P(a.work).resolve(); work.mkdir(exist_ok=True)
commit=subprocess.check_output(["git","-C",str(repo),"rev-parse","HEAD"],text=True).strip()
profile=repo/"profiles/nginx"
base_commit="d73f623fc0222439aa3d4c7d211f36fb0e79b01d"
sources={"base":subprocess.check_output(["git","-C",str(repo),"show",base_commit+":profiles/nginx/publication.js"],text=True),"candidate":subprocess.check_output(["git","-C",str(repo),"show",commit+":profiles/nginx/publication.js"],text=True)}
assert commit=="06d1636b3ead234e615616830af678912abe410e"
roots={label:work/("publication-"+label) for label in sources}
objects={label:root/("objects" if label=="base" else "objects-v2") for label,root in roots.items()}
for label,source in sources.items():
    (work/(label+".js")).write_text(source)
    objects[label].mkdir(parents=True)
def node(label,name):
    p=objects[label]/str(uuid.uuid5(uuid.NAMESPACE_URL,"achrix-static-profile:"+name)); p.mkdir(exist_ok=True); return p
selected={label:node(label,"root") for label in sources}
for label,root in roots.items():
    (root/"current").symlink_to(selected[label].relative_to(root))
def leaf(label,route):
    h=hashlib.sha256(route.encode()).hexdigest()
    n1=node(label,"branch:"+h[:2]); n2=node(label,"leaf:"+h[:4])
    for parent,seg,child in ((selected[label],h[:2],n1),(n1,h[2:4],n2)):
        link=parent/seg
        if not link.is_symlink(): link.symlink_to("../"+child.name)
        assert link.resolve()==child
    return n2/h
def create(route,kind,data=b"",csp=None):
    old=leaf("base",route); new=leaf("candidate",route)
    old.with_suffix(".key").write_bytes(route.encode())
    payload=(data if kind=="redirect" else csp.encode() if csp else None)
    new.with_suffix(".record").write_bytes((kind or "invalid").encode()+b"\n"+route.encode()+(b"\n"+payload if payload is not None else b""))
    if kind:
        old.with_suffix("."+kind).write_bytes(data)
        if kind not in ("redirect","gone"): new.with_suffix("."+kind).write_bytes(data)
    if csp: old.with_suffix(".csp").write_text(csp)
    return old,new
routes=collections.defaultdict(list); expected={}
def add(route,kind,data=b"",csp=None):
    create(route,kind,data,csp)
    routes[kind].append(route); expected[route]=(410 if kind=="gone" else 308 if kind=="redirect" else 200,data)
add("/","html",b"<html>"+b"homepage "*512+b"</html>")
for i in range(512): add("/article/"+str(i),"html",b"<html>"+(str(i).encode()+b" ")*1300+b"</html>")
for kind,size,count in [("css",4096,12),("js",8192,12),("png",8192,48),("jpeg",8192,48),("webp",4096,24),("woff",4096,8),("woff2",4096,8),("json",2048,8),("xml",4096,8),("txt",1024,8)]:
    for i in range(count):
        add("/assets/"+kind+"/"+str(i)+"."+kind,kind,(kind.encode()+b"x"*size)[:size])
for i in range(12): add("/assets/icon/"+str(i)+".svg","svg",b'<svg xmlns="http://www.w3.org/2000/svg"/>',"default-src 'none';")
for i in range(24):
    add("/gone/"+str(i),"gone")
    add("/redirect/"+str(i),"redirect",b"https://example.test/article/0")
for i in range(64): routes["missing"].append("/missing/"+str(i))
add("/\u0645\u062a\u0646 \u0641\u0627\u0631\u0633\u06cc/","html",b"unicode")
def file_stats(root):
    entries=[p.stat() for p in root.rglob("*") if not p.is_symlink() and p.is_file()]
    return {"files":len(entries),"logical_bytes":sum(s.st_size for s in entries),"allocated_file_bytes":sum(s.st_blocks*512 for s in entries)}
file_inventory={label:file_stats(root) for label,root in roots.items()}
old,new=create("/bad-key","html",b"bad")
old.with_suffix(".key").write_text("/different"); new.with_suffix(".record").write_bytes(b"html\n/different")
create("/bad-empty",None)
old,new=create("/bad-directory","html",b"bad")
old.with_suffix(".gone").mkdir(); new.with_suffix(".html").unlink(); new.with_suffix(".html").mkdir()
old,new=create("/bad-enotdir","html",b"bad")
old.with_suffix(".gone").symlink_to(old.with_suffix(".html").name+"/child")
new.with_suffix(".html").unlink(); new.with_suffix(".html").symlink_to(new.with_suffix(".record").name+"/child")
create("/bad-redirect","redirect",b"invalid")
create("/bad-svg","svg",b"<svg/>")
def unused_port():
    with socket.socket() as s: s.bind(("127.0.0.1",0)); return s.getsockname()[1]
class Server:
    def __init__(self,label):
        self.label=label; self.dir=work/label; self.dir.mkdir(); (self.dir/"body").mkdir()
        self.port=unused_port()
        conf=self.dir/"nginx.conf"
        conf.write_text(f"""load_module "{a.module}";
daemon off;
master_process off;
worker_processes 1;
pid "{self.dir}/nginx.pid";
error_log "{self.dir}/error.log" error;
lock_file "{self.dir}/lock";
events {{ worker_connections 128; }}
http {{
  access_log off;
  keepalive_requests 20000;
  client_body_temp_path "{self.dir}/body";
  proxy_temp_path "{self.dir}/body";
  fastcgi_temp_path "{self.dir}/body";
  uwsgi_temp_path "{self.dir}/body";
  scgi_temp_path "{self.dir}/body";
  js_import achrix from "{work/(label+".js")}";
  server {{
    listen 127.0.0.1:{self.port};
    location / {{
      set $achrix_publication_root "{roots[label]}";
      add_header Cache-Control "no-cache" always;
      add_header X-Content-Type-Options nosniff always;
      js_content achrix.serve;
    }}
    include "{profile/'static-location.conf'}";
  }}
}}""")
        cmd=[a.nginx,"-p",str(self.dir),"-c",str(conf)]
        subprocess.run(cmd+["-t"],check=True,stdout=subprocess.DEVNULL)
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
    def conn(self): return http.client.HTTPConnection("127.0.0.1",self.port,timeout=10)
    def cpu(self):
        raw=P(f"/proc/{self.proc.pid}/stat").read_text().rsplit(")",1)[1].split()
        return (int(raw[11])+int(raw[12]))/os.sysconf("SC_CLK_TCK")
def request(c,method,route,headers=None):
    c.request(method,route,headers=headers or {})
    r=c.getresponse()
    return r.status,r.read(),{k.lower():v for k,v in r.getheaders() if k.lower() not in ("date","connection","keep-alive")}
from urllib.parse import quote
checks=[("GET",quote(r,safe="/"),{},status) for r,(status,body) in expected.items() if r=="/" or r.startswith("/\u0645") or r.endswith("/0") or r.endswith("/0."+r.split(".")[-1]) or r.endswith("/0.svg")]
checks += [("HEAD","/article/0",{},200),("GET","/article/0?query=1",{},200),("GET","/article/0",{"Range":"bytes=0-9"},206),("GET","/article/0",{"If-Modified-Since":"Sat, 01 Jan 2100 00:00:00 GMT"},200),("GET","/missing/0",{},404),("GET","/bad-key",{},404),("GET","/bad-empty",{},503),("GET","/bad-directory",{},503),("GET","/bad-enotdir",{},503),("GET","/bad-redirect",{},503),("GET","/bad-svg",{},503),("GET","/article//0",{},404),("POST","/article/0",{},405)]
rng=random.Random(180)
assets=[r for k,rs in routes.items() if k not in ("html","gone","redirect","missing") for r in rs]
negative=routes["gone"]+routes["redirect"]+routes["missing"]
html=[r for r in routes["html"] if r.isascii()]
mix=html+assets*2+negative
scenarios={"html":html,"assets":assets,"mixed":mix,"redirect-gone-missing":negative}
def sequence(rs):
    return [("HEAD" if i%5==0 else "GET",rng.choice(rs)) for i in range(a.requests)]
samples={n:[sequence(rs) for _ in range(a.rounds)] for n,rs in scenarios.items()}
def measure(server,seq):
    c=server.conn()
    try:
        for method,route in seq[:300]: request(c,method,route)
        timings=[]; counts=collections.Counter()
        cpu0=server.cpu(); start=time.perf_counter_ns()
        for method,route in seq:
            t=time.perf_counter_ns(); status,body,headers=request(c,method,route); timings.append(time.perf_counter_ns()-t)
            want=expected.get(route,(404,b""))[0]; assert status==want,(server.label,method,route,status,want)
            if status==200:
                assert body==(b"" if method=="HEAD" else expected[route][1]), (server.label,route)
            counts[str(status)]+=1
        elapsed=(time.perf_counter_ns()-start)/1e9; cpu=server.cpu()-cpu0
        return dict(cpu_seconds=round(cpu,4),cpu_us_per_request=round(cpu*1e6/len(seq),3),wall_seconds=round(elapsed,4),median_ms=round(statistics.median(timings)/1e6,4),p95_ms=round(sorted(timings)[int(.95*(len(timings)-1))]/1e6,4),status_counts=counts)
    finally: c.close()
servers={}
results={}
try:
    for label in sources: servers[label]=Server(label)
    for method,route,headers,want in checks:
        values=[]
        for s in servers.values():
            c=s.conn()
            try: values.append(request(c,method,route,headers))
            finally: c.close()
        assert values[0][0]==want,(method,route,values[0][0],want)
        assert all(values[0]==v for v in values[1:]),(method,route,values[0][0],values[1][0],values[0][2],values[1][2])
    print("PASS: exact HTTP parity on",len(checks),"checks, including non-ENOENT and non-file errors",flush=True)
    for name,rounds in samples.items():
        results[name]=[]
        for i,seq in enumerate(rounds):
            row={}
            for label in (list(sources)[i%2:]+list(sources)[:i%2]):
                row[label]=measure(servers[label],seq)
            assert all(row["base"]["status_counts"]==v["status_counts"] for v in row.values())
            results[name].append(row); print(name,i+1,json.dumps(row),flush=True)
    evidence={"commit":commit,"base_commit":base_commit,"file_inventory":file_inventory,"fixture":"separate exact physical format trees, committed baseline and candidate Nginx/njs adapters; equivalent malformed cases; synthetic isolated representative routes and identical response bodies; not CMS publication or capacity qualification","routes":{k:len(v) for k,v in routes.items()},"nginx":subprocess.run([a.nginx,"-v"],capture_output=True,text=True).stderr.strip(),"nginx_sha256":hashlib.sha256(P(a.nginx).read_bytes()).hexdigest(),"module_sha256":hashlib.sha256(P(a.module).read_bytes()).hexdigest(),"profile_sha256":{k:hashlib.sha256(v.encode()).hexdigest() for k,v in sources.items()},"static_conf_sha256":hashlib.sha256((profile/"static-location.conf").read_bytes()).hexdigest(),"cpus":os.cpu_count(),"ticks_per_second":os.sysconf("SC_CLK_TCK"),"requests_per_scenario_round":a.requests,"rounds":a.rounds,"http_parity_checks":len(checks),"results":results}
    (work/"result.json").write_text(json.dumps(evidence,indent=2)+"\n")
    for name,rows in results.items():
        b=statistics.median(x["base"]["cpu_us_per_request"] for x in rows)
        for label in ("candidate",):
            n=statistics.median(x[label]["cpu_us_per_request"] for x in rows)
            print(name,label,"median CPU us/request",b,"->",n,"delta %",round((n/b-1)*100,1),flush=True)
finally:
    for s in servers.values(): s.close()

