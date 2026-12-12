# SPDX-License-Identifier: MPL-2.0
"""Ordinary actual-product TLS journey, only for the disposable shell fixture."""
import http.client
import http.cookiejar
import json
import os
import pathlib
import ssl
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from html.parser import HTMLParser

assert os.environ.get("ACHRIX_TEST_POSTGRES") == "1"
mode = sys.argv[1]
root = pathlib.Path(os.environ["TLS_FIXTURE_DIR"])
a = os.environ["MANAGEMENT_URL"] + "/"
b = os.environ["MANAGEMENT_URL"] + "/team"
control = os.environ["CONTROL_URL"]
public = os.environ["PUBLIC_URL"]
jar = http.cookiejar.MozillaCookieJar(root / ("shared.cookies" if mode.startswith("shared-") else "client.cookies"))
if mode in ("after", "shared-after", "upgrade-b-before", "upgrade-b-after", "publication-crash", "publication-crash-resume", "publication-concurrency", "transport-budgets"):
    jar.load(ignore_discard=True)
client = urllib.request.build_opener(
    urllib.request.ProxyHandler({}),
    urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=root / "cert.pem")),
    urllib.request.HTTPCookieProcessor(jar),
)


def response_status(url, data=None, token=None, content_type=None, workspace=None):
    headers = {"Accept": "text/html, application/xhtml+xml"}
    if token is not None:
        headers["X-CSRF-TOKEN"] = token
    if workspace is not None:
        headers.update({"X-AChrix-Workspace-Actor":workspace["actor_key"],"X-AChrix-Workspace-Site":workspace["site"]})
    payload = None
    if data is not None:
        payload = data if isinstance(data, bytes) else json.dumps(data).encode()
        headers["Content-Type"] = content_type or "application/json"
    request = urllib.request.Request(url, data=payload, headers=headers)
    try:
        with client.open(request, timeout=15) as response:
            status, body, headers = response.status, response.read().decode(), response.headers
    except urllib.error.HTTPError as response:
        status, body, headers = response.code, response.read().decode(), response.headers
    return status, body, headers


def call(url, expected=200, data=None, token=None, content_type=None, workspace=None):
    status, body, headers = response_status(url, data, token, content_type, workspace)
    assert status == expected, f"Unexpected HTTP status {status}, expected {expected} at {url}"
    return body, headers


class ManagementDocument(HTMLParser):
    def __init__(self, html):
        super().__init__()
        self.page = None
        self.collect = False
        self.parts = []
        self.assets = []
        self.feed(html)

    def handle_starttag(self, tag, attributes):
        attrs = dict(attributes)
        if tag == "script" and attrs.get("type") == "application/json" and attrs.get("data-page") == "app":
            self.collect = True
        if tag == "script" and attrs.get("type") == "module":
            self.assets.append(attrs["src"])
        if tag == "link" and attrs.get("rel") == "stylesheet":
            self.assets.append(attrs["href"])

    def handle_data(self, data):
        if self.collect:
            self.parts.append(data)

    def handle_endtag(self, tag):
        if self.collect and tag == "script":
            self.collect = False
            self.page = json.loads("".join(self.parts))


def management(address, data=None, token=None):
    html, headers = call(address, data=data, token=token)
    doc = ManagementDocument(html)
    assert doc.page and doc.page["component"] == "Management"
    assert "no-store" in headers.get("Cache-Control", "")
    return doc


def signed_in(base, grants):
    doc = management(base)
    props = doc.page["props"]
    assert props["address"] == base
    assert props["actor"]["id"] == "1"
    assert props["actor"]["login"] == "owner"
    assert props["actor"]["grants"] == grants
    return doc


def editorial_actions(props):
    token,workspace=props["csrf"],props["editorial_context"]
    def action(name, payload=None, **params):
        url = a + "?" + urllib.parse.urlencode({"action":name, **params})
        data = None if payload is None else {"draft_json":json.dumps(payload)}
        body, _ = call(url,data=data,token=token if data is not None else None,workspace=workspace)
        return json.loads(body)
    return action


def multipart_upload(fields, png):
    boundary = "achrix-fixture-"+uuid.uuid4().hex
    parts = []
    for key,value in fields.items():
        parts.append((f"--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n").encode())
    parts.append((f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"fixture.png\"\r\nContent-Type: image/png\r\n\r\n").encode())
    parts.extend((png, f"\r\n--{boundary}--\r\n".encode()))
    return b"".join(parts), "multipart/form-data; boundary="+boundary


def upload_media(props, fields, png):
    payload, kind = multipart_upload(fields, png)
    body,_=call(a+"?action=media-upload",200,payload,props["csrf"],kind,props["editorial_context"])
    return json.loads(body)


def reject_budget(action, payload, kind, props):
    token,workspace=props["csrf"],props["editorial_context"]
    # Independently observe the native response to the same complete
    # payload through the owned loopback listener.
    url=a+"?action="+action
    address=urllib.parse.urlsplit(url)
    request=urllib.request.Request(url)
    jar.add_cookie_header(request)
    connection=http.client.HTTPConnection("127.0.0.1",int(os.environ["SERVER_PORT"]),timeout=15)
    try:
        connection.putrequest("POST",address.path+"?"+address.query,skip_host=True)
        connection.putheader("Host",address.netloc)
        connection.putheader("X-Forwarded-Host",address.netloc)
        connection.putheader("X-Forwarded-Proto","https")
        connection.putheader("X-Forwarded-For","127.0.0.1")
        connection.putheader("Content-Type",kind)
        connection.putheader("Content-Length",str(len(payload)))
        connection.putheader("X-CSRF-TOKEN",token)
        connection.putheader("X-AChrix-Workspace-Actor",workspace["actor_key"])
        connection.putheader("X-AChrix-Workspace-Site",workspace["site"])
        if request.has_header("Cookie"):
            connection.putheader("Cookie",request.get_header("Cookie"))
        connection.endheaders(payload)
        response=connection.getresponse()
        assert response.status==413, f"Native {action}: expected 413, got {response.status}"
        response.read()
    finally:
        connection.close()
    # Separately send the complete legitimate payload through the real
    # reverse proxy. Keep a failure visible even if native enforcement is
    # correct, and continue to verify the expanded budget and browser.
    print(f"Budget rejection {action}: native=413",flush=True)
    try:
        status,_,_=response_status(url,payload,token,kind,workspace)
    except urllib.error.URLError as error:
        if not isinstance(error.reason, ConnectionResetError):
            raise
        status="connection-reset"
    print(f"Budget rejection {action}: HTTPS={status}",flush=True)
    assert status in (413,502,"connection-reset"), f"Unexpected HTTPS budget response: {status}"
    if status!=413:
        with (root/"budget-proxy-failure").open("a") as f:
            f.write(f"{action}: HTTPS {status}, native 413\n")
        # Never print request headers or arbitrary upstream log messages.
        for line in (root/"proxy.log").read_text().splitlines():
            try:
                event=json.loads(line)
            except ValueError:
                continue
            if event.get("status")==502:
                msg=str(event.get("msg",""))
                reason=next((r for r in ("connection reset by peer","broken pipe","unexpected EOF","EOF") if r in msg),"unclassified")
                print("Proxy rejection diagnostic:",reason,flush=True)



def prepare_publication(route, title, document=None):
    props = management(a + "?view=posts&new=1").page["props"]
    assert props["actor"]["id"] == "1"
    content = props["new_content_id"]
    action = editorial_actions(props)
    draft = {"operation_id":str(uuid.uuid4()),"content_id":content,
        "expected_head":None,"kind":"post","schema_version":props["schema_version"],
        "title":title,"description":"Disposable HTTPS fixture",
        "route":route,"language":"en","direction":"ltr",
        "document":document or {"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":title}]}]}}
    saved=action("content-save",draft)
    assert saved["status"]=="saved"
    revision=saved["receipt"]["revision_id"]
    assert action("content-save",draft)["receipt"]==saved["receipt"]
    body,headers=call(a+"?"+urllib.parse.urlencode({"action":"content-preview","content":content,"revision":revision}))
    assert title in body and "noindex" in headers["X-Robots-Tag"]
    review=action("publication-review")
    assert review["serving_configured"] and review["pointer_matches"]
    selected=action("publication-select",{"content_id":content,"revision_id":revision,
        "expected_intent":review["intent_version"],"expected_generation":review["active_generation"]})
    review=action("publication-review")
    assert review["intent_version"]==selected["intent_version"]
    operation={"operation_id":str(uuid.uuid4()),"expected_intent":review["intent_version"],"expected_generation":review["active_generation"],"expected_dependencies":review["dependency_digest"]}
    return action, operation, draft, revision


scopes = [
    (a, "/", "synthetic-local-a-password", {"administrator": True, "content_read": True, "draft_edit": True, "theme_author": True}),
    (b, "/team", "synthetic-local-b-password", {"administrator": False, "content_read": True, "draft_edit": False, "theme_author": False}),
    (control, "/control", "synthetic-control-password", {"administrator": True, "content_read": True, "draft_edit": True, "theme_author": True}),
]
if os.environ.get("ACHRIX_TEST_PRIOR_BUILD")=="1":
    for _,_,_,grants in scopes: grants.pop("theme_author",None)
if mode == "before":
    for base, path, password, grants in scopes:
        guest = management(base)
        props = guest.page["props"]
        assert props["screen"] == "login"
        assert props["address"] == base
        assert len(guest.assets) >= 2
        for asset in guest.assets:
            parsed = urllib.parse.urlsplit(asset)
            assert parsed.path == path
            _, headers = call(asset)
            assert headers.get("Content-Type","").startswith(("text/css","text/javascript","application/javascript"))
            assert not headers.get_all("Set-Cookie")
        credentials = {"login":"owner","password":password,"namespace":"local"}
        call(props["navigation"]["sign_in"],403,credentials)
        response = management(props["navigation"]["sign_in"],credentials,props["csrf"])
        assert response.page["props"]["actor"]["login"] == "owner"
        signed_in(base,grants)
    assert call(public + "/asset.txt")[0].strip() == "asset A"
    assert call(public + "/news/asset.txt")[0].strip() == "asset B"
    assert call(a + "asset.txt")[0].strip() == "public fixture"
    sessions = [c for c in jar if c.name.startswith("achrix_session_")]
    assert len(sessions) == 3 and all(c.secure and c.has_nonstandard_attr("HttpOnly") for c in sessions)
    assert sorted(c.path for c in sessions) == ["/", "/control", "/team"]
    jar.save(ignore_discard=True)
    print("PASS: actual product executable, trusted test CA, native CSRF, binding-relative generated assets, three independent scoped logins and separate static roots")
elif mode == "after":
    samples = []
    for base, _, _, grants in scopes:
        for _ in range(10):
            started = time.perf_counter()
            signed_in(base,grants)
            samples.append((time.perf_counter() - started) * 1000)
    props = management(b).page["props"]
    logged_out = management(props["navigation"]["sign_out"],{},props["csrf"])
    assert logged_out.page["props"]["screen"] == "login"
    assert management(b).page["props"]["screen"] == "login"
    signed_in(a,scopes[0][3])
    signed_in(control,scopes[2][3])
    print(f"PASS: actual product process restart retained three sessions and independent logout; {len(samples)} sequential HTTPS reads, median {statistics.median(samples):.1f} ms, max {max(samples):.1f} ms")
elif mode == "shared-before":
    props = management(b).page["props"]
    assert props["screen"] == "login"
    response = management(props["navigation"]["sign_in"],
        {"login":"owner-shared","password":"synthetic-new-password","namespace":"shared"},props["csrf"])
    actor = response.page["props"]["actor"]
    assert actor["login"] == "owner-shared"
    (root/"shared-actor.json").write_text(json.dumps(actor))
    jar.save(ignore_discard=True)
elif mode == "shared-after":
    actor = management(b).page["props"]["actor"]
    retained=json.loads((root/"shared-actor.json").read_text())
    retained["grants"]["theme_author"]=retained["grants"]["administrator"]
    assert actor == retained
    print("PASS: independently retained shared session and exact account/grants")
elif mode == "upgrade-b-before":
    import hashlib,struct,zlib
    props=management(a+"?view=posts").page["props"]
    media,source=str(uuid.uuid4()),str(uuid.uuid4())
    def chunk(kind,data): return struct.pack(">I",len(data))+kind+data+struct.pack(">I",zlib.crc32(kind+data))
    png=b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">IIBBBBB",2,1,8,6,0,0,0))+chunk(b"IDAT",zlib.compress(b"\x00\xff\x00\x00\xff\x00\xff\x00\xff"))+chunk(b"IEND",b"")
    uploaded=upload_media(props,{"media_id":media,"source_id":source},png)
    assert uploaded["width"]==2
    document={"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Retained upgrade content"}]},{"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"Retained picture"}}]}
    # Retain actual prior-product content and publication, not SQL-synthesized rows.
    action,operation,draft,revision=prepare_publication("/retained-upgrade","Retained upgrade content",document)
    assert operation["expected_generation"] is None
    applied=action("publication-apply",operation)
    assert applied["state"]=="confirmed"
    tree=pathlib.Path(os.environ["FIXTURE_DIR"])/"publication-a"
    pointer=(tree/"current").resolve()
    digest=hashlib.sha256(b"/retained-upgrade").hexdigest()
    path=pointer/digest[:2]/digest[2:4]/(digest+".html")
    assert path.is_file()
    private=pathlib.Path(os.environ["FIXTURE_DIR"])/"a"
    media_files={str(p.relative_to(private)):hashlib.sha256(p.read_bytes()).hexdigest() for p in private.rglob("*") if p.is_file() and not p.is_symlink()}
    (root/"upgrade-retained.json").write_text(json.dumps({"media_files":media_files,"draft":draft,"revision":revision,"applied":applied,"pointer":str(pointer),"digest":hashlib.sha256(path.read_bytes()).hexdigest()}))
    jar.save(ignore_discard=True)
    print("PASS: prior executable saved, previewed and published retained content")
elif mode == "upgrade-b-after":
    import hashlib
    retained=json.loads((root/"upgrade-retained.json").read_text())
    tree=pathlib.Path(os.environ["FIXTURE_DIR"])/"publication-a"
    digest=hashlib.sha256(b"/retained-upgrade").hexdigest()
    path=lambda pointer: pointer/digest[:2]/digest[2:4]/(digest+".html")
    pointer=(tree/"current").resolve()
    assert str(pointer)==retained["pointer"]
    assert hashlib.sha256(path(pointer).read_bytes()).hexdigest()==retained["digest"]
    private=pathlib.Path(os.environ["FIXTURE_DIR"])/"a"
    assert all(hashlib.sha256((private/name).read_bytes()).hexdigest()==value for name,value in retained["media_files"].items())
    draft=retained["draft"]
    body,headers=call(a+"?"+urllib.parse.urlencode({"action":"content-preview","content":draft["content_id"],"revision":retained["revision"]}))
    assert draft["title"] in body and "noindex" in headers["X-Robots-Tag"]
    props=management(a+"?view=themes").page["props"]
    assert props["theme_view"]["builtin"] and props["editorial_context"]["can_theme"]
    action=editorial_actions(props)
    review=action("publication-review")
    assert review["active_generation"]==retained["applied"]["generation"]
    assert review["renderer_pending"] and review["active_theme"] is None
    operation={"operation_id":str(uuid.uuid4()),"expected_intent":review["intent_version"],"expected_generation":review["active_generation"],"expected_dependencies":review["dependency_digest"]}
    applied=action("publication-apply",operation)
    assert applied["state"]=="confirmed"
    assert draft["title"] in path((tree/"current").resolve()).read_text()
    print("PASS: retained session, exact old revision and immutable prior public bytes; reviewed new-renderer publication succeeds")
elif mode == "publication-crash":
    from publication_crash import interrupt
    phase = os.environ["ACHRIX_TEST_CRASH_PHASE"]
    action, operation, _, _ = prepare_publication("/crash-"+phase, "Process death "+phase)
    interrupt(root, phase, action, operation)
elif mode == "publication-crash-resume":
    from publication_crash import resume
    props = management(a).page["props"]
    assert props["actor"]["id"] == "1"
    resume(root, editorial_actions(props))
elif mode == "publication-concurrency":
    from publication_concurrency import run
    props = management(a).page["props"]
    run(editorial_actions(props), prepare_publication, lambda fields,png: upload_media(props,fields,png))
elif mode == "transport-budgets":
    from publication_concurrency import transport_budgets
    props = management(a).page["props"]
    token=props["csrf"]
    def reject_upload(fields,png):
        payload,kind=multipart_upload(fields,png)
        reject_budget("media-upload",payload,kind,props)
    transport_budgets(lambda fields,png: upload_media(props,fields,png),
        lambda payload: call(a+"?action=content-save",200,{"draft_json":json.dumps(payload)},token,workspace=props["editorial_context"])[0],
        reject_upload,
        lambda payload: reject_budget("content-save",json.dumps({"draft_json":json.dumps(payload)}).encode(),"application/json",props))
elif mode == "catalog-outage":
    from concurrent.futures import ThreadPoolExecutor

    def observe(entry):
        label, address = entry
        try:
            with client.open(address, timeout=12) as response:
                return label, response.status, response.read().decode()
        except urllib.error.HTTPError as response:
            return label, response.code, response.read().decode()
        except (TimeoutError, urllib.error.URLError):
            return label, "unavailable", ""

    with ThreadPoolExecutor(max_workers=5) as pool:
        rows = dict((label, (status, body)) for label, status, body in pool.map(observe, [
            ("management", a), ("control", control), ("native-health", a + "up"),
            ("native-static", a + "asset.txt"), ("separate-public", public + "/asset.txt"),
        ]))
    for label, (status, _) in rows.items():
        print(f"Catalog outage {label}: {status}")
    assert rows["management"][0] != 200 and rows["control"][0] != 200
    assert rows["separate-public"] == (200, "asset A\n")
    assert all('data-page="app"' not in rows[label][1] for label in ("management", "control"))
    print("PASS: catalog outage does not guess management ownership; independent synthetic public origin remains available")
elif mode == "catalog-restored":
    # Current native pool must recover without reinstalling or changing
    # catalog bindings. This is fixture timing, not a product deadline.
    for attempt in range(5):
        try:
            assert management(a).page["props"]["screen"] == "login"
            assert management(control).page["props"]["screen"] == "login"
            break
        except (AssertionError, TimeoutError, urllib.error.URLError):
            if attempt == 4:
                raise
            time.sleep(1)
    assert call(a + "asset.txt")[0].strip() == "public fixture"
    print("PASS: native management and static serving recover after Control catalog restoration")
else:
    raise SystemExit("Unknown fixture mode")
