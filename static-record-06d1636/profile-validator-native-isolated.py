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
profile=work/"profile"; profile.mkdir()
for name in ("publication.js","static-location.conf"):
    (profile/name).write_bytes((repo/"profiles/nginx"/name).read_bytes())
static=profile/"static-location.conf"
adapter=profile/"publication.js"
original=adapter.read_text()
marker="        r.variables.achrix_file = relative + '.' + type;"
assert marker in original
adapter.write_text(original.replace(marker, """        r.headersOut.ETag = '"' + selected.split('/')[1] + '"';
"""+marker))
(work/"candidate.js").write_bytes((profile/"publication.js").read_bytes())
roots={"candidate":work/"publication"}
root=roots["candidate"]; objects=root/"objects-v2"; objects.mkdir(parents=True)
route="/same-size"; h=hashlib.sha256(route.encode()).hexdigest()
def node(body,kind="html"):
    selected=objects/str(uuid.uuid4()); leaf=selected/h[:2]/h[2:4]; leaf.mkdir(parents=True)
    p=leaf/h
    p.with_suffix(".record").write_bytes((kind+"\n"+route).encode())
    if kind=="html":
        target=p.with_suffix(".html"); target.write_bytes(body); os.utime(target,(1700000000,1700000000))
    return selected
def activate(selected):
    tmp=root/"next"; tmp.symlink_to(selected.relative_to(root)); tmp.replace(root/"current")
first=node(b"AAAA"); second=node(b"BBBB"); gone=node(b"","gone")
activate(first)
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
cases={}
for name,method,headers_spec in [
    ("same_if_none_match","GET",{"If-None-Match":"SAME"}),
    ("same_head_if_none_match","HEAD",{"If-None-Match":"SAME"}),
    ("same_if_match","GET",{"If-Match":"SAME"}),
    ("same_if_range","GET",{"Range":"bytes=1-2","If-Range":"SAME"}),
    ("wrong_if_match","GET",{"If-Match":'"different"'}),
    ("wrong_if_range","GET",{"Range":"bytes=1-2","If-Range":'"different"'}),
    ("changed_if_none_match","GET",{"If-None-Match":"SAME"}),
    ("withdrawn_if_none_match","GET",{"If-None-Match":"SAME"})
]:
    activate(first)
    (work/(name+".js")).write_bytes((profile/"publication.js").read_bytes())
    roots[name]=root
    server=Server(name)
    try:
        c=server.conn()
        initial=request(c,"GET",route)
        c.close()
        etag=initial[2].get("etag")
        if etag is None:
            cases[name]={"initial_status":initial[0],"error":"ETag not preserved"}
            continue
        if name.startswith("changed_"): activate(second)
        if name.startswith("withdrawn_"): activate(gone)
        headers={k:etag if v=="SAME" else v for k,v in headers_spec.items()}
        c=server.conn()
        try:
            value=request(c,method,route,headers); cases[name]={"status":value[0],"body":value[1].decode(errors="replace"),"etag":value[2].get("etag")}
        except Exception as e:
            time.sleep(.05)
            cases[name]={"error":str(e),"nginx_returncode":server.proc.poll(),"nginx_log":(server.dir/"error.log").read_text()}
        finally: c.close()
    finally:
        server.close()
    print(name,cases[name],flush=True)
result={"commit":commit,"configuration":"isolated prototype: generation-bound custom ETag assigned in njs before native internal redirect; one fresh nginx process per case; native etag and if_modified_since off; not product code","cases":cases}
(work/"validator-native-result.json").write_text(json.dumps(result,indent=2)+"\n")
