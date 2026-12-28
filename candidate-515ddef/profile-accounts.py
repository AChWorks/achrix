#!/usr/bin/env python3
"""Bounded native release-profile management baseline; owned disposable PG only."""
import base64, collections, errno, hashlib, importlib.util, json, os, pathlib, pty, re, secrets, select, shutil, socket, statistics, struct, subprocess, sys, tempfile, termios, time, uuid, zlib, fcntl
from urllib.parse import urlsplit

root=pathlib.Path(os.environ["AI_SERVER_AGENT_SCRATCH"]).resolve()
repo=pathlib.Path(sys.argv[1]).resolve()
artifact=pathlib.Path(sys.argv[2]).resolve()
app=artifact/"achrix"
sys.dont_write_bytecode=True
spec=importlib.util.spec_from_file_location("host_fixture",repo/"scripts/check-host-lifecycle.py")
http=importlib.util.module_from_spec(spec)
spec.loader.exec_module(http)
os.umask(0o077)
w=root/"site-fixture"
w.mkdir()
pg=root/"pgdata"
assert not pg.exists()
build=json.loads(subprocess.check_output([app,"--build-info"]))
assert build["profile"]=="release"
ids={x:f"10000000-0000-4000-8000-{i:012d}" for i,x in enumerate(("control","a","b","c"),1)}
pools={x:str(uuid.uuid4()) for x in ("shared","dedicated","media")}
password=secrets.token_urlsafe(24)
port=http.free_port()
socktemp=tempfile.TemporaryDirectory(prefix="achrix180-")
sock=pathlib.Path(socktemp.name)
os.environ.update(PGHOST=str(sock),PGPORT=str(port),PGUSER="aiworker",PGDATABASE="postgres")
dbs=("bench_control","bench_shared","bench_dedicated")
host="https://manage-a.example.test"
paths={"a":"/a","b":"/b","c":"/c","control":"/control"}

def run(args,**kw): return subprocess.run(list(map(str,args)),check=True,text=True,**kw)
def sql(q,db="postgres"):
    return subprocess.check_output(["psql","-X","-At","-v","ON_ERROR_STOP=1","-d",db,"-c",q],text=True).strip()
def dsn(role,db):
    return f"postgres://{role}:{password}@127.0.0.1:{port}/{db}"
def bootstrap(scope):
    # Normal native protected CLI via an actual PTY. No password in argv/log.
    prompts=[(b"Administrator username",b"owner"),(b"Administrator password",password.encode()),
             (b"Confirm password",password.encode()),(b"Initialize this administrator?",b"y")]
    pid,fd=pty.fork()
    if pid==0:
        os.environ.setdefault("TERM","xterm-256color")
        os.execv(app,[str(app),"achrix:bootstrap-admin",scope])
    index=0; buf=b""; transcript=b""
    try:
        fcntl.ioctl(fd,termios.TIOCSWINSZ,struct.pack("HHHH",30,120,0,0))
        deadline=time.monotonic()+40
        while time.monotonic()<deadline:
            if select.select([fd],[],[],.15)[0]:
                try: part=os.read(fd,16384)
                except OSError as exc:
                    if exc.errno!=errno.EIO: raise
                    part=b""
                transcript+=part; buf+=part
                if index<len(prompts) and prompts[index][0] in buf:
                    time.sleep(.12)
                    os.write(fd,prompts[index][1]+b"\r")
                    index+=1; buf=b""
            child,status=os.waitpid(pid,os.WNOHANG)
            if child:
                pid=None
                assert os.waitstatus_to_exitcode(status)==0 and index==len(prompts),transcript[-1500:].decode(errors="replace").replace(password,"[fixture password]")
                assert b"Initial administrator created" in transcript
                return
        raise RuntimeError("Native bootstrap prompt did not complete: "+str(index))
    finally:
        os.close(fd)
        if pid:
            try: os.kill(pid,15); os.waitpid(pid,0)
            except (ProcessLookupError,ChildProcessError): pass

def page(path,jar):
    p=http.page(hport,path,jar)
    assert p["component"]=="Management"
    return p
def login(label, username="owner", namespace="local"):
    path=paths[label]; jar={}
    p=page(path,jar)
    assert p["props"]["screen"]=="login"
    action=urlsplit(p["props"]["navigation"]["sign_in"])
    status,_=http.http_page(hport,action.path+"?"+action.query,jar,"POST",json.dumps({"login":username,"password":password,"namespace":namespace}),
        {"Content-Type":"application/json","X-CSRF-TOKEN":p["props"]["csrf"],"X-Inertia":"true","X-Inertia-Version":p["version"],"Origin":host,"Referer":host+path})
    assert status in (302,303),status
    assert page(path,jar)["props"]["actor"]["login"]==username
    return jar
def action(label,name,body,kind):
    path=paths[label]; jar=jars[label]; props=page(path+"?view=posts",jar)["props"]; ctx=props["editorial_context"]
    headers={"Accept":"application/json","Content-Type":kind,"X-CSRF-TOKEN":props["csrf"],"X-AChrix-Workspace-Actor":ctx["actor_key"],"X-AChrix-Workspace-Site":ctx["site"],"Origin":host,"Referer":host+path}
    status,res=http.http_page(hport,path+"?action="+name,jar,"POST",body,headers)
    assert status==200,(name,status)
    return json.loads(res)
def seed(label):
    # Real product upload, not direct SQL seeding.
    def chunk(kind,data): return struct.pack(">I",len(data))+kind+data+struct.pack(">I",zlib.crc32(kind+data)&0xffffffff)
    png=b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">IIBBBBB",1,1,8,6,0,0,0))+chunk(b"IDAT",zlib.compress(b"\0\x03\x1d\x51\xff"))+chunk(b"IEND",b"")
    media,source=str(uuid.uuid4()),str(uuid.uuid4())
    boundary="bench"+uuid.uuid4().hex
    body=b"".join(f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k,v in (("media_id",media),("source_id",source)))
    body+=f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="profile.png"\r\nContent-Type: image/png\r\n\r\n'.encode()+png+f"\r\n--{boundary}--\r\n".encode()
    uploaded=action(label,"media-upload",body,"multipart/form-data; boundary="+boundary)
    assert uploaded["width"]==1
    draft={"operation_id":str(uuid.uuid4()),"content_id":str(uuid.uuid4()),"expected_head":None,"kind":"post","schema_version":1,"title":"Representative profile","description":"Synthetic draft","route":"/profile","language":"en","direction":"ltr","document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Representative draft"}]}]}}
    saved=action(label,"content-save",json.dumps({"draft_json":json.dumps(draft)}),"application/json")
    assert saved["status"]=="saved"
    return (media,source,hashlib.sha256(png).hexdigest())

def stats():
    rows=json.loads(sql("""SELECT coalesce(json_agg(json_build_array(d.datname,s.userid::text,s.queryid::text,s.calls,s.total_exec_time,s.rows,s.shared_blks_hit,s.shared_blks_read,s.query)),'[]'::json)
      FROM pg_stat_statements s JOIN pg_database d ON d.oid=s.dbid WHERE d.datname IN ('bench_control','bench_shared','bench_dedicated') AND s.toplevel"""))
    return {(r[0],r[1],r[2]):r[3:] for r in rows}
def category(q):
    v=" ".join(q.lower().split())
    if "with role_check as" in v and "grants_valid" in v: return "runtime_role_rls_profile"
    if "select migration, batch from public.migrations" in v: return "migration_history"
    if "with selected as" in v and "data_pool_id" in v: return "current_data_placement"
    if "achrix_lock_site(" in v: return "physical_enrollment_fence"
    if "nullif(current_setting(" in v: return "tenant_context"
    if "select set_config(" in v: return "tenant_context"
    if "pg_get_userbyid(datdba)" in v or "current_schema()" in v: return "control_owner_role"
    if "information_schema.tables" in v or "pg_catalog.pg_tables" in v: return "relation_presence"
    if "from public.achrix_ownership" in v: return "control_ownership"
    if "where false" in v: return "control_schema_probe"
    if v.startswith(("begin","commit","rollback","savepoint","release savepoint")): return "transaction"
    if "interactive_sessions" in v or "interactive_session_defaults" in v: return "sessions"
    if "from accounts" in v or "from credentials" in v or "join credentials" in v: return "accounts_credentials"
    if "publication_" in v: return "publication"
    if "theme_" in v: return "themes"
    if "media_" in v: return "media"
    if "editorial_" in v: return "editorial"
    if "public.sites" in v or "from sites" in v: return "catalog"
    return "other"
def diff(before,after):
    out=collections.defaultdict(lambda:[0,0.,0,0,0])
    for key,v in after.items():
        prev=before.get(key,[0,0.,0,0,0])
        n=[v[i]-prev[i] for i in range(5)]
        if n[0]<=0: continue
        for label in (key[0]+"/all",key[0]+"/"+category(v[5])):
            for i,x in enumerate(n): out[label][i]+=x
    return {k:{"calls":v[0],"exec_ms":round(v[1],3),"rows":v[2],"hits":v[3],"reads":v[4]} for k,v in sorted(out.items())}
def proc():
    p=pathlib.Path("/proc")/str(server.pid)
    fields=(p/"stat").read_text().rsplit(")",1)[1].split()
    status=dict(l.split(":",1) for l in (p/"status").read_text().splitlines() if ":" in l)
    smaps=dict(l.split(":",1) for l in (p/"smaps_rollup").read_text().splitlines() if ":" in l)
    return {"cpu_ticks":int(fields[11])+int(fields[12]),"rss_kib":int(status["VmRSS"].split()[0]),"pss_kib":int(smaps["Pss"].split()[0])}
def connections():
    return json.loads(sql("""SELECT coalesce(json_object_agg(datname,n),'{}'::json) FROM (SELECT datname,count(*) n FROM pg_stat_activity WHERE datname IN ('bench_control','bench_shared','bench_dedicated') AND backend_type='client backend' GROUP BY datname) t"""))
def measure(label,call,n=15):
    for _ in range(3):call()
    before=stats(); start=proc(); times=[]
    for _ in range(n):
        t=time.perf_counter(); call(); times.append((time.perf_counter()-t)*1000)
    end=proc(); after=stats()
    delta=diff(before,after)
    result={"n":n,"median_ms":round(statistics.median(times),3),"p95_ms":round(sorted(times)[int(.95*(n-1))],3),"app_cpu_ms_per_request":round((end["cpu_ticks"]-start["cpu_ticks"])*1000/os.sysconf("SC_CLK_TCK")/n,3),"rss_kib":end["rss_kib"],"pss_kib":end["pss_kib"],"connections":connections(),"sql":delta}
    total=sum(v["calls"] for k,v in delta.items() if k.endswith("/all"))
    print(f"PROFILE {label}: requests={n} median={result['median_ms']} ms, calls/request={total/n:.1f}, PSS={end['pss_kib']} KiB",flush=True)
    return result

server=None
try:
    init=["initdb","-D",pg,"--username=aiworker","--auth-local=trust","--auth-host=scram-sha-256","--no-locale","--encoding=UTF8"]
    if "PG_SHARE" in os.environ:init+=["-L",os.environ["PG_SHARE"]]
    run(init,stdout=subprocess.DEVNULL)
    run(["pg_ctl","-D",pg,"-l",root/"postgres.log","-o",f"-h 127.0.0.1 -p {port} -k {sock} -c shared_preload_libraries=pg_stat_statements -c pg_stat_statements.track=top","-w","start"],stdout=subprocess.DEVNULL)
    sql("CREATE EXTENSION pg_stat_statements")
    for role in ("bench_control","bench_shared","bench_dedicated","bench_shared_runtime","bench_dedicated_runtime"):
        sql(f"CREATE ROLE {role} LOGIN PASSWORD '{password}' NOSUPERUSER NOBYPASSRLS")
    for db in dbs:
        sql(f"CREATE DATABASE {db} OWNER {db}");sql(f"REVOKE CONNECT ON DATABASE {db} FROM PUBLIC")
        if db!="bench_control":sql(f"GRANT CONNECT ON DATABASE {db} TO {db}_runtime")
    config={"installation_id":ids["control"],"control_database_url":dsn("bench_control","bench_control"),"control_management_url":host+"/control","trusted_proxies":["127.0.0.1"],"trusted_hosts":["127.0.0.1","manage-a.example.test"],"site_data_pools":[],"media_pools":[{"id":pools["media"],"placement":"shared","root":str(w/"media")}],"sites":[]}
    (w/"media").mkdir()
    for kind in ("shared","dedicated"):
        db="bench_"+kind
        config["site_data_pools"].append({"id":pools[kind],"placement":kind,"database_url":dsn(db,db),"runtime_database_url":dsn(db+"_runtime",db)})
    for label in ("a","b","c"):
        (w/label).mkdir(); (w/("publication-"+label)).mkdir()
        s={"id":ids[label],"data_pool_id":pools["shared" if label!="c" else "dedicated"],"private_root":str(w/label),"publication_root":str(w/("publication-"+label))}
        if label!="c":s["media_pool_id"]=pools["media"]
        config["sites"].append(s)
    for name in ("public","resources"):shutil.copytree(artifact/name,w/name)
    topo=w/"topology.json";topo.write_text(json.dumps(config))
    os.environ.update(APP_ENV="local",APP_DEBUG="false",APP_NAME="AChrix",APP_BASE_PATH=str(w),APP_KEY="base64:"+base64.b64encode(secrets.token_bytes(32)).decode(),ACHRIX_TOPOLOGY_FILE=str(topo))
    for target in ("control","site-pool:"+pools["shared"],"site-pool:"+pools["dedicated"]):
        run([app,"migrate","--force"],env={**os.environ,"ACHRIX_MIGRATION_TARGET":target})
    for label in ("a","b","c"):
        run([app,"achrix:register-site",ids[label],"--public-origin",f"https://{label}.example.test","--management-origin",host,"--management-base-path",paths[label]])
        bootstrap("site:"+ids[label])
    bootstrap("control")
    hport=http.free_port()
    with (root/"server.log").open("wb") as log:
        server=subprocess.Popen([app],env={**os.environ,"SERVER_HOST":"127.0.0.1","SERVER_PORT":str(hport)},stdout=log,stderr=subprocess.STDOUT)
        for i in range(100):
            try:
                if http.http_page(hport,"/up",{},management=False)[0]==200:break
            except OSError:pass
            if server.poll() is not None:raise RuntimeError("native service stopped")
            time.sleep(.15)
        else:raise RuntimeError("native service not ready")
        idle=proc();idle["connections"]=connections()
        jars={label:login(label) for label in ("a","b","c","control")}
        seeded={label:seed(label) for label in ("a","b","c")}
        def view(label,screen):
            p=page(paths[label]+"?view="+screen,jars[label])["props"]
            assert p["actor"]["login"]=="owner" and p["screen"]==screen
        def original(label):
            media,source,sha=seeded[label]
            status,body=http.http_page(hport,paths[label]+f"?action=media-original&media={media}&source={source}",jars[label])
            assert status==200 and hashlib.sha256(body).hexdigest()==sha
        selected=paths["control"]+"?view=accounts&site="+ids["b"]
        def create(key,body):
            jar=jars["control"]
            p=page(selected,jar)
            action=urlsplit(p["props"]["navigation"][key])
            status,_=http.http_page(hport,action.path+"?"+action.query,jar,"POST",json.dumps(body),{"Content-Type":"application/json","X-CSRF-TOKEN":p["props"]["csrf"],"X-Inertia":"true","X-Inertia-Version":p["version"],"Origin":host,"Referer":host+selected})
            assert status in (302,303),(key,status)
            r=page(selected,jar)["props"]["creation_result"]
            assert r["success"],(key,r)
        shared_id=str(uuid.uuid4())
        grants={"administrator":True,"content_read":True,"draft_edit":True,"theme_author":True}
        create("create_shared",{"creation_id":shared_id,"login":"profile-shared-admin","password":password,"password_confirmation":password,**grants})
        create("create_linked",{"creation_id":str(uuid.uuid4()),"shared_id":shared_id,**grants})
        shared=login("b","profile-shared-admin","shared")
        def accounts(path,jar,username):
            p=page(path,jar)["props"]
            assert p["actor"]["login"]==username and p["screen"]=="accounts"
            assert p["accounts"],"missing accounts"
        measurements={}
        for label in ("a","b","c","control"):
            measurements[label+"/accounts"]=measure(label+"/accounts",lambda: accounts(paths[label]+"?view=accounts",jars[label],"owner"),n=30)
        measurements["control/selected-b/accounts"]=measure("control/selected-b/accounts",lambda:accounts(selected,jars["control"],"owner"),n=30)
        measurements["b/shared-admin/accounts"]=measure("b/shared-admin/accounts",lambda:accounts(paths["b"]+"?view=accounts",shared,"profile-shared-admin"),n=30)
        result={"build":build,"fixture":"three populated synthetic sites; A/B shared DB + Media, C dedicated DB + site-private Media; each one original and one draft; shared admin created and linked to B via HTTP; six warm sequential Accounts scenarios, not load or capacity","host":socket.gethostname(),"cpus":os.cpu_count(),"memory_kib":int(next(l for l in pathlib.Path("/proc/meminfo").read_text().splitlines() if l.startswith("MemTotal:")).split()[1]),"postgres":sql("SHOW server_version"),"pg_settings":{k:sql("SHOW "+k) for k in ("shared_buffers","max_connections","pg_stat_statements.track","track_io_timing")},"idle_before_login":idle,"measurements":measurements}
        (root/"profile-result.json").write_text(json.dumps(result,sort_keys=True,indent=2)+"\n")
        print("PASS: bounded native management release-profile baseline",flush=True)
finally:
    if server is not None:
        server.terminate()
        try:server.wait(timeout=15)
        except subprocess.TimeoutExpired:server.kill();server.wait()
    if (pg/"postmaster.pid").exists():run(["pg_ctl","-D",pg,"-m","fast","-w","stop"],stdout=subprocess.DEVNULL)
