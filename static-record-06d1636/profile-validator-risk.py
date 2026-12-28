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
static.write_text(static.read_text().replace("etag off;","etag on;"))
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
server=Server("candidate")
try:
    c=server.conn()
    status,body,headers=request(c,"GET",route)
    assert (status,body)==(200,b"AAAA")
    etag=headers["etag"]
    activate(second)
    new=request(c,"GET",route)
    old_conditional=request(c,"GET",route,{"If-None-Match":etag})
    activate(gone)
    withdrawn=request(c,"GET",route,{"If-None-Match":etag})
    result={"commit":commit,"configuration":"unchanged candidate adapter; temporary isolated etag on (mtime/size native), if_modified_since off","first":{"status":status,"body":body.decode(),"etag":etag},"changed":{"status":new[0],"body":new[1].decode(),"etag":new[2].get("etag")},"conditional_after_change":old_conditional[0],"conditional_after_withdrawal":withdrawn[0]}
    print(json.dumps(result,indent=2),flush=True)
    (work/"validator-result.json").write_text(json.dumps(result,indent=2)+"\n")
    assert new[:2]==(200,b"BBBB")
    assert withdrawn[0]==410
    assert old_conditional[0]==304 and new[2].get("etag")==etag,"native collision not reproduced"
finally:
    server.close()
