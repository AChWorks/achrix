# SPDX-License-Identifier: MPL-2.0
"""Real HTTP interleavings and configurable transport qualification.

All table/checkpoint control is confined to the generated disposable cluster.
No product pause endpoints, fixture-only application flags or production
mutations are involved.
"""
import hashlib
import json
import os
import random
import struct
import time
import uuid
import zlib
from concurrent.futures import ThreadPoolExecutor
from publication_crash import (
    active_generation, close, create_pause, drop_pause, lock_wait, observation,
    pointer, prefix, publication, send, session, sql, wait_for,
)


def identity():
    return str(uuid.uuid4())


def png(width, height, pixels):
    def chunk(name, data):
        return struct.pack(">I", len(data))+name+data+struct.pack(">I", zlib.crc32(name+data))
    stride=width*3
    assert len(pixels)==stride*height
    rows=b"".join(b"\x00"+pixels[i:i+stride] for i in range(0,len(pixels),stride))
    return (b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">IIBBBBB",width,height,8,2,0,0,0))
            +chunk(b"IDAT",zlib.compress(rows))+chunk(b"IEND",b""))


def artifact(route, suffix):
    digest=hashlib.sha256(route.encode()).hexdigest()
    return publication/"current"/digest[:2]/digest[2:4]/(digest+"."+suffix)


def selected(action, content, revision):
    review=action("publication-review")
    assert review["pointer_matches"]
    result=action("publication-select",{"content_id":content,"revision_id":revision,
        "expected_intent":review["intent_version"],"expected_generation":review["active_generation"]})
    review=action("publication-review")
    assert review["intent_version"]==result["intent_version"]
    return {"operation_id":identity(),"expected_intent":review["intent_version"],
            "expected_generation":review["active_generation"],"expected_dependencies":review["dependency_digest"]}


def during_route_read(action, operation, change):
    """Observe a real Apply blocked in planning, outside the site write gate."""
    holder=session("achrix-plan-holder")
    future=None
    with ThreadPoolExecutor(max_workers=1) as pool:
        try:
            # A table AccessExclusiveLock also blocks pg_get_expr in the
            # native runtime admission (all site operations), not just
            # the actual planning read. Lock the route-owner index through
            # a transactional REINDEX instead. Its table ShareLock permits
            # admission and unrelated domain writes. Closing the fixture
            # session rolls back REINDEX without changing the fixture index.
            send(holder,"BEGIN; REINDEX INDEX publication_route_owner;")
            wait_for(lambda:sql("""SELECT EXISTS(SELECT 1 FROM pg_locks
                WHERE relation='publication_route_owner'::regclass AND granted AND mode='AccessExclusiveLock')""")=="t","fixture owns route index")
            future=pool.submit(action,"publication-apply",operation)
            def route_wait():
                return sql("""SELECT EXISTS(SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid=l.pid
                    WHERE a.datname=current_database() AND l.relation='publication_route_owner'::regclass
                    AND NOT l.granted AND l.mode='AccessShareLock')""")=="t"
            try:
                wait_for(route_wait,"actual Apply waits during route planning")
            except AssertionError:
                if future.done():
                    future.result()
                print("Disposable route lock observations:",sql("""SELECT a.state, a.wait_event_type, a.wait_event,
                    l.mode,l.granted,a.query LIKE '%publication_routes r%',a.query LIKE '%r.owner_key%'
                    FROM pg_locks l JOIN pg_stat_activity a ON a.pid=l.pid
                    WHERE a.datname=current_database() AND l.relation IN
                        ('publication_routes'::regclass,'publication_route_owner'::regclass)"""))
                raise
            assert observation(operation["operation_id"]) is None
            result=change()
        finally:
            close(holder)
        return future.result(timeout=15),result


def wait_for_optimization(ids):
    # A fallback is ready before the independent encoder finishes. Keep the
    # next fixture from inheriting unrelated work, including after a restart.
    sources=",".join(f"'{uuid.UUID(source)}'" for source in ids)
    start=time.monotonic()
    while True:
        result=sql(f"""SELECT count(*), count(optimization_request),
            count(*) FILTER (WHERE optimization_failed OR optimized_for IS NULL)
            FROM media_sources WHERE id IN ({sources})""")
        total,pending,failed_or_unfinished=map(int,result.split("|"))
        assert total==len(ids)
        if not pending:
            assert not failed_or_unfinished
            return time.monotonic()-start
        assert time.monotonic()-start<180, "Responsive encoding did not complete"
        time.sleep(.25)


def concurrent_media_reuse(upload):
    """Independent identities, same verified bytes, concurrent admissions."""
    from threading import Barrier
    private=publication.parent/"a"/"media"
    staging=private/"staging"
    prior=set(staging.iterdir()) if staging.exists() else set()
    pixels=random.Random(164).randbytes(512*384*3)
    data=png(512,384,pixels)
    fields=[{"media_id":identity(),"source_id":identity()} for _ in range(2)]
    barrier=Barrier(2)
    def submit(field):
        barrier.wait(timeout=10)
        return upload(field,data)
    start=time.perf_counter()
    with ThreadPoolExecutor(max_workers=2) as pool:
        futures=[pool.submit(submit,field) for field in fields]
        results=[future.result(timeout=30) for future in futures]
    for field,result in zip(fields,results):
        assert result["media_id"]==field["media_id"] and result["source_id"]==field["source_id"]
        assert (result["width"],result["height"])==(512,384)
    ids=[field["source_id"] for field in fields]
    originals=[next((private/"originals"/source).iterdir()) for source in ids]
    prepared=[]
    for source in ids:
        digest=sql(f"SELECT digest FROM media_representations WHERE source_id='{source}' AND profile='clean-image-v1'")
        prepared.append(private/"representations"/source/"clean-image-v1"/(digest+".png"))
    for file in originals:
        assert file.read_bytes()==data
    assert originals[0].samefile(originals[1])
    assert prepared[0].samefile(prepared[1])
    for field,result in zip(fields,results):
        replay=upload(field,data)
        for key in result.keys()-{"outputs","optimizing"}:
            assert replay[key]==result[key]
    wait_for_optimization(ids)
    wait_for(lambda:set(staging.iterdir())<=prior,"responsive staging released")
    print("PASS: actual overlapping independent Media upload and exact retries reuse original and prepared inodes, retain both identities and release staging; bytes=%d elapsed_ms=%d"%(len(data),(time.perf_counter()-start)*1000))


def run(action, prepare, upload):
    concurrent_media_reuse(upload)
    media, first, second, third=identity(),identity(),identity(),identity()
    def put(source, color, head=None):
        fields={"media_id":media,"source_id":source}
        if head: fields["expected_head"]=head
        data=png(1,1,bytes(color))
        result=upload(fields,data)
        assert result["media_id"]==media and result["source_id"]==source
        assert (result["width"],result["height"])==(1,1)
        return result
    def doc(source,title):
        return {"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":title}]},
            {"type":"mediaReference","attrs":{"mediaId":media,"sourceRevision":source,"alt":"Exact synthetic source"}}]}
    put(first,(10,20,30))
    route="/concurrent-media-source"
    action, operation, draft, revision=prepare(route,"Concurrent original",doc(first,"Concurrent original"))
    before=pointer()
    previous=active_generation()
    assert previous==operation["expected_generation"]
    content=draft["content_id"]
    def save_next(source, parent, parent_revision, title, color):
        put(source,color,parent)
        update={**draft,"operation_id":identity(),"expected_head":parent_revision,"title":title,"document":doc(source,title)}
        saved=action("content-save",update)
        assert saved["status"]=="saved"
        return saved["receipt"]["revision_id"]
    def unselected():
        new=save_next(second,first,revision,"Concurrent unselected head",(40,50,60))
        assert pointer()==before and active_generation()==previous
        # Full Review also reads the locked route index. Observe the
        # authoritative intent directly while blocked; the user mutations
        # themselves still traverse the actual authenticated HTTP boundary.
        assert sql("SELECT intent_version::text FROM publication_state")==operation["expected_intent"]
        return new
    applied, newer=during_route_read(action,operation,unselected)
    assert applied["state"]=="confirmed" and action("publication-apply",operation)==applied
    html=artifact(route,"html").read_text()
    assert "Concurrent original" in html and first in html and second not in html
    import re
    from urllib.parse import urlsplit
    media_path=urlsplit(re.search(r'src="([^"]+)"',html).group(1)).path
    old_image=artifact(media_path,"png")
    assert old_image.is_file()
    assert sql(f"SELECT head_revision::text FROM editorial_content WHERE id='{content}'::uuid")==newer
    assert sql(f"SELECT active_revision::text FROM publication_content WHERE content_id='{content}'::uuid")==revision
    assert sql(f"SELECT head_revision::text FROM media_assets WHERE id='{media}'::uuid")==second
    print("PASS: actual concurrent unselected draft and new Media head do not rewrite selected immutable document/source")

    pending=selected(action,content,newer)
    before=pointer()
    previous=active_generation()
    def supersede():
        newest=save_next(third,second,newer,"Concurrent selected head",(70,80,90))
        result=action("publication-select",{"content_id":content,"revision_id":newest,
            "expected_intent":pending["expected_intent"],"expected_generation":pending["expected_generation"]})
        next_op={"operation_id":identity(),"expected_intent":result["intent_version"],
            "expected_generation":pending["expected_generation"],"expected_dependencies":pending["expected_dependencies"]}
        assert pointer()==before and active_generation()==previous
        return next_op,newest
    rejected,(next_op,newest)=during_route_read(action,pending,supersede)
    assert rejected["state"]=="not_started" and rejected["generation"] is None
    assert rejected==action("publication-apply",pending)
    assert pointer()==before and active_generation()==previous
    assert old_image.is_file() and first in artifact(route,"html").read_text()
    review=action("publication-review")
    assert review["pending_count"]==1 and review["pointer_matches"]
    assert (review["intent_version"],review["active_generation"],review["dependency_digest"])==(
        next_op["expected_intent"],next_op["expected_generation"],next_op["expected_dependencies"])
    applied=action("publication-apply",next_op)
    assert applied["state"]=="confirmed" and applied==action("publication-apply",next_op)
    html=artifact(route,"html").read_text()
    assert "Concurrent selected head" in html and third in html and second not in html and first not in html
    assert artifact(media_path,"record").read_bytes()==b"gone\n"+media_path.encode()
    assert sql(f"SELECT active_revision::text FROM publication_content WHERE content_id='{content}'::uuid")==newest
    assert action("publication-review")["pending_count"]==0
    print("PASS: real overlapping intent/source change while Apply plans produces exact not_started; newer intent publishes explicitly and retires old Media")

    # Pause the actual persist transaction after filesystem staging and
    # before prepared INSERT commits. Change the independently owned
    # Control inventory while the site gate is held.
    action, operation, draft, revision=prepare("/concurrent-catalog","Concurrent catalog")
    before=pointer()
    previous=active_generation()
    op=operation["operation_id"]
    sibling=str(uuid.UUID(os.environ["SITE_B"]))
    assert sql(f"SELECT public_base_path FROM sites WHERE id='{sibling}'::uuid","control")=="/news"
    create_pause(op,"stage")
    holder=None
    with ThreadPoolExecutor(max_workers=1) as pool:
        try:
            holder=session("achrix-catalog-holder")
            send(holder,"SELECT pg_advisory_lock(163,164);")
            wait_for(lambda:lock_wait(164,True),"fixture catalog checkpoint held")
            future=pool.submit(action,"publication-apply",operation)
            wait_for(lambda:lock_wait(164,False),"actual Apply reached durable persist checkpoint")
            assert pointer()==before and active_generation()==previous and observation(op) is None
            sql(f"BEGIN; SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE; UPDATE sites SET public_base_path='/news-rebound' WHERE id='{sibling}'::uuid; COMMIT;","control")
            assert sql(f"SELECT public_base_path FROM sites WHERE id='{sibling}'::uuid","control")=="/news-rebound"
            close(holder)
            holder=None
            result=future.result(timeout=15)
            assert result["state"]=="stale"
            assert observation(op)[0]=="stale"
            assert pointer()==before and active_generation()==previous
            assert not artifact("/concurrent-catalog","html").exists()
        finally:
            close(holder)
            sql(f"BEGIN; SELECT singleton FROM achrix_ownership WHERE singleton FOR UPDATE; UPDATE sites SET public_base_path='/news' WHERE id='{sibling}'::uuid; COMMIT;","control")
            drop_pause()
    assert action("publication-apply",operation)==result
    retry=selected(action,draft["content_id"],revision)
    assert action("publication-apply",retry)["state"]=="confirmed"
    assert "Concurrent catalog" in artifact("/concurrent-catalog","html").read_text()
    print("PASS: real overlapping Control inventory commit between stage and activation stales prepared output; exact retry and reviewed reapply")


def transport_budgets(upload, save, reject_upload, reject_save):
    """Same legitimate inputs across two explicitly configured fixture budgets."""
    phase=os.environ["ACHRIX_TEST_BUDGET_PHASE"]
    assert phase in ("small","expanded")
    def fixed(label):
        return str(uuid.uuid5(uuid.NAMESPACE_URL,prefix+":budget:"+label))
    def image(label,width,height):
        return ({"media_id":fixed(label+":asset"),"source_id":fixed(label+":source")},
                png(width,height,random.Random(163).randbytes(width*height*3)))
    def draft(label, text):
        return {"operation_id":fixed(label+":operation"),"content_id":fixed(label+":content"),
                "expected_head":None,"kind":"page","schema_version":1,"title":"Budget fixture "+label,
                "description":"","route":"/budget-"+label,"language":"en","direction":"ltr",
                "document":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":text}]}]}}
    fields,large=image("large",768,768)
    payload=draft("large","Valid mixed document متن فارسی "*6000)
    assert 1024*1024<len(large)<4*1024*1024
    assert len(json.dumps(payload).encode())>64*1024
    start=time.perf_counter()
    if phase=="small":
        small,data=image("small",64,64)
        ready=upload(small,data)
        assert ready["width"]==64 and ready["height"]==64
        assert json.loads(save(draft("small","valid small draft")))["status"]=="saved"
        # Repeat the same exact legitimate inputs; an intermittent proxy
        # transport failure must not be treated as successful admission.
        for _ in range(3):
            reject_upload(fields,large)
            reject_save(payload)
            assert sql(f"SELECT count(*) FROM media_sources WHERE id='{fields['source_id']}'::uuid")=="0"
            assert sql(f"SELECT count(*) FROM editorial_receipts WHERE operation_id='{payload['operation_id']}'::uuid")=="0"
        print("PASS: smaller native budgets reject larger inputs with 413 and leave no retained mutation; HTTPS rejection observed separately")
        wait_for_optimization([small["source_id"]])
    else:
        ready=upload(fields,large)
        assert ready["width"]==768 and ready["height"]==768 and ready["byte_count"]==len(large)
        assert json.loads(save(payload))["status"]=="saved"
        original=list((publication.parent/"a"/"media"/"originals"/fields["source_id"]).iterdir())
        assert len(original)==1 and original[0].read_bytes()==large
        print(f"PASS: expanded native budgets accept identical earlier-rejected original and draft; image bytes={len(large)} document JSON bytes={len(json.dumps(payload).encode())} elapsed_ms={(time.perf_counter()-start)*1000:.0f}")
        elapsed=wait_for_optimization([fields["source_id"]])
        print(f"PASS: expanded-budget image optimized before the next browser journey; wait_s={elapsed:.2f}")
