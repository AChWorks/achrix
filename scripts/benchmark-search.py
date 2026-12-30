# SPDX-License-Identifier: MPL-2.0
"""Loopback synthetic AChrix search smoke benchmark; temporary files and process."""
import argparse
import hashlib
import html
import http.client
import json
import math
import os
import re
import socket
import statistics
import subprocess
import tempfile
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import quote, unquote, urlencode

cache = Path(__file__).resolve().parents[1]
nginx = os.environ["ACHRIX_TEST_NGINX"]
module = os.environ["ACHRIX_TEST_NJS_MODULE"]
parser = argparse.ArgumentParser()
parser.add_argument("--profile", type=Path, default=cache / "profiles/nginx")
parser.add_argument("--sizes", nargs="+", type=int, default=[50, 500, 5000])
parser.add_argument("--repeats", type=int, default=20)
parser.add_argument(
    "--concurrent",
    type=int,
    default=0,
    help="also time a home request during this many common searches",
)
parser.add_argument(
    "--rounds", type=int, default=1, help="bilingual paragraph pairs per article"
)
args = parser.parse_args()
EN = "Blue Lanterns"
FA = "کتاب‌های آبی"
FA_QUERY = "كتاب هاي آبي"
eng = "At the edge of the village, workers restored the irrigation channels that carry water from the spring into the gardens. The first group compared this year’s rainfall with measurements from earlier seasons. Every Friday the volunteers clean the paths and record the number of trees that are beginning to flower. These notes will help the next group decide when to plant young trees and how much space to leave between them."
fas = "در کوچه‌ای آرام، مردم برای نگهداری از باغستان محله برنامه‌ای نوشتند. هر هفته یکی از خانواده‌ها وضعیت آب را بررسی می‌کند و تغییرات رشد درختان را در دفتر مشترک یادداشت می‌کند. قرار است در پایان تابستان با کمک دانش‌آموزان مدرسه گزارش کوتاهی از مشاهدات چند ماه گذشته آماده شود. نتیجهٔ این کار به گروه‌های محلی کمک می‌کند تا برای فصل بعد درختان مناسب‌تری انتخاب کنند و زمان آبیاری را تغییر دهند."


def fold(value):
    return (
        re.sub(r"[\s\u200c\u200d]", "", value.lower())
        .replace("ي", "ی")
        .replace("ى", "ی")
        .replace("ك", "ک")
    )


def sha(data):
    return hashlib.sha256(data).hexdigest()


def setup(root, n):
    gen = root / "objects-v3" / str(uuid.uuid4())
    gen.mkdir(parents=True)

    def add(route, body, ext="txt"):
        h = sha(route.encode())
        f = gen / h[:2] / h[2:4] / h
        f.parent.mkdir(parents=True, exist_ok=True)
        f.with_suffix(".record").write_text(ext + "\n" + route)
        f.with_suffix("." + ext).write_bytes(body)

    def as_json(x):
        return json.dumps(x, ensure_ascii=False, separators=(",", ":")).encode()

    add(
        "/",
        ("<html><title>Garden news</title><p>" + eng + "</p></html>").encode(),
        "html",
    )
    shards = {}
    routes = []
    total = 0
    for i in range(n):
        prefix = f"{(i*73)%256:02x}"
        ident = str(uuid.UUID(prefix + sha(f"synthetic-{i}".encode())[2:32], version=4))
        title = ("Seasonal journal" if i % 2 else "گزارش محلی") + " " + str(i)
        route = "/page/" + str(i).zfill(6)
        paragraphs = [eng, fas] * args.rounds
        if i < 8:
            phrase = EN if i < 4 else FA
            if i % 4 == 0:
                title = phrase
            if i % 4 == 1:
                title += " " + phrase
            if i % 4 == 2:
                route = "/read/" + quote(phrase)
            if i % 4 == 3:
                paragraphs.append(phrase)
        paragraphs.append("Entry " + str(i))
        row = dict(
            route=route,
            modified="2026-06-01T12:00:00Z",
            indexable=True,
            images=[],
            title=title,
            description=(eng if i % 2 else fas)[:108],
            fields=[
                fold(title),
                fold(unquote(route)),
                "\n".join(map(fold, paragraphs)),
            ],
        )
        routes.append(route)
        shards.setdefault(prefix, {})[ident] = row
    config = dict(
        version=1,
        language="fa",
        direction="rtl",
        title="باغ محله",
        home="/",
        record_missing=False,
        not_found_title="",
        not_found_message="",
        shards=sorted(shards),
    )
    add("//achrix/discovery", as_json(config))
    for prefix, rows in shards.items():
        data = as_json(dict(sorted(rows.items())))
        total += len(data)
        add("//achrix/search/" + prefix, data)
    tmp = root / "next"
    tmp.symlink_to(gen.relative_to(root))
    tmp.replace(root / "current")
    print(
        f"n={n} shards={len(shards)} JSON={total} bytes mean={total//n} bytes, body={len(eng+fas)*args.rounds} chars before folding",
        flush=True,
    )
    return routes


def query(q, page=None, form=False):
    d = dict(q=q)
    if page:
        d["page"] = page
    return "/?" + (urlencode(d) if form else urlencode(d, quote_via=quote))


def run():
    with tempfile.TemporaryDirectory(prefix="search-") as tmp:
        w = Path(tmp)
        root = w / "public"
        root.mkdir()
        for name in ["publication.js", "static-location.conf"]:
            data = (args.profile / name).read_bytes()
            (w / name).write_bytes(data)
            print(name, sha(data))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        (w / "nginx.conf").write_text(
            f"""load_module "{module}";
daemon off; master_process off; pid "{w}/nginx.pid"; error_log "{w}/error.log" warn;
events {{ worker_connections 128; }}
http {{access_log off; client_body_temp_path "{w}/body"; proxy_temp_path "{w}/body";
fastcgi_temp_path "{w}/body"; uwsgi_temp_path "{w}/body"; scgi_temp_path "{w}/body";
js_import achrix from "{w}/publication.js";
server {{listen 127.0.0.1:{port}; gzip_static on;gzip_vary on;
location / {{set $achrix_publication_root "{root}";add_header Cache-Control no-cache always;
add_header X-Content-Type-Options nosniff always;js_content achrix.serve;}}
include "{w}/static-location.conf";}}}}"""
        )
        p = subprocess.Popen([nginx, "-p", tmp, "-c", str(w / "nginx.conf")])
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
        errors = set()

        def require(state, detail):
            if not state and detail not in errors:
                errors.add(detail)
                print("ERROR:", detail, flush=True)

        def get(path, client=conn):
            start = time.perf_counter_ns()
            client.request("GET", path, headers={"Accept-Encoding": "identity"})
            response = client.getresponse()
            data = response.read()
            ms = (time.perf_counter_ns() - start) / 1e6
            require(response.status == 200, f"{path} status={response.status}")
            if path != "/":
                require(
                    response.getheader("X-Robots-Tag") == "noindex", "missing noindex"
                )
            return ms, data.decode("utf-8")

        def common():
            client = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
            try:
                elapsed, body = get(query("gardens"), client)
                require("<article" in body, "concurrent search")
                return round(elapsed, 1)
            finally:
                client.close()

        try:
            for _ in range(100):
                if p.poll() != None:
                    raise RuntimeError("nginx exited")
                try:
                    conn.connect()
                    break
                except OSError:
                    time.sleep(0.02)
            for n in args.sizes:
                routes = setup(root, n)
                ordered = sorted(routes)
                cases = {
                    "home": ("/", []),
                    "en_rank": (query("bLUe Lanterns"), routes[:4]),
                    "fa_rank": (query(FA_QUERY), routes[4:8]),
                    "absent": (query("observatory"), []),
                    "en_all": (query("gardens"), ordered[:20]),
                    "fa_p2": (query("باغستان", 2), ordered[20:40]),
                }
                times = {k: [] for k in cases}

                def verify(k, path, expected):
                    latency, body = get(path)
                    actual = [
                        html.unescape(u)
                        for u in re.findall(r'<h2><a href="([^"]+)"', body)
                    ]
                    require(
                        expected == actual,
                        f"{n} {k} wanted {expected[:5]} got {actual[:5]} ({len(actual)} rows)",
                    )
                    if k == "absent":
                        require("نتیجه‌ای پیدا نشد" in body, "absent message")
                    if k == "home":
                        require("Garden news" in body, "home")
                    if k == "fa_p2":
                        require(
                            'rel="next"' in body and 'rel="prev"' in body, "navigation"
                        )
                    return latency

                for i in range(args.repeats + 1):
                    for k, (path, expected) in cases.items():
                        times[k].append(verify(k, path, expected))
                for k, s in times.items():
                    first, rest = s[0], s[1:]
                    print(
                        f"{k:<10} first {first:8.3f} median {statistics.median(rest):8.3f} p95 {sorted(rest)[math.ceil(len(rest)*.95)-1]:8.3f} ms",
                        flush=True,
                    )
                verify("en_form", query("bLUe Lanterns", form=True), routes[:4])
                verify("fa_form", query(FA_QUERY, form=True), routes[4:8])
                last = (n + 19) // 20
                verify("last", query("gardens", last), ordered[(last - 1) * 20 :])
                if args.concurrent:
                    with ThreadPoolExecutor(max_workers=args.concurrent) as pool:
                        for _ in range(3):
                            pending = [
                                pool.submit(common) for _ in range(args.concurrent)
                            ]
                            time.sleep(0.030)
                            home = verify("home", "/", [])
                            print(
                                f"home {home:.1f} ms during searches {[task.result() for task in pending]} ms"
                            )
                print(
                    "rss:",
                    [
                        l
                        for l in Path(f"/proc/{p.pid}/status").read_text().splitlines()
                        if l.startswith(("VmRSS", "VmHWM"))
                    ],
                    flush=True,
                )
        finally:
            conn.close()
            p.terminate()
            p.wait(timeout=5)
            log = (w / "error.log").read_text()
            if log:
                print(log[:500])
        print(f"{len(errors)} distinct errors")
        if errors:
            raise SystemExit(1)


if __name__ == "__main__":
    run()
