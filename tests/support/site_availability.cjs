// SPDX-License-Identifier: MPL-2.0
// Runs only inside the disposable TLS fixture after the first publication.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')
const fs=require('node:fs')
const sql=require('./connection_sql.cjs')

module.exports=async({target,source,site_id,client,request:send,page,connect,mcpClient})=>{
  const scope='sites:availability',list='site_availability_list',review='site_availability_review',apply='site_availability_apply'
  const author=await connect('api',false,'content:read content:publish draft:write publication:manage')
  const request=(name,input,grant=author)=>send(name,input,grant)
  const http=async(name,input,token)=>{
    const response=await request(name,input,token)
    assert.equal(response.status,200,name+' '+response.status)
    return response.json()
  }
  const direct=(name,input={})=>http(name,{site_id:target,input})
  const token=await connect('api',false,scope)
  const mcp=await mcpClient(await connect('mcp',false,scope))
  const call=async(name,input)=>{
    const result=await mcp.callTool({name,arguments:input})
    assert.ok(!result.isError,name+' '+(result.isError?result.content?.[0]?.text:''))
    return result.structuredContent
  }
  const state=async()=> (await call(list,{})).sites.find(s=>s.site_id===target)
  const change=(plan)=>({site_id:plan.site.site_id,enabled:plan.enabled,review_digest:plan.review_digest,confirm:true})
  const start={site_id:target,enabled:true},stop={site_id:target,enabled:false}
  const root=process.env.FIXTURE_DIR+'/new-public'
  const selected=()=>fs.readlinkSync(root+'/current')
  const stopped=()=>fs.existsSync(root+'/.achrix-disabled')
  const original=selected()
  const aligned=process.env.ACHRIX_TEST_HTTPS_PROXY==='nginx-aligned'
  const publicGet=(path='',method='GET')=>fetch(process.env.PUBLIC_URL+'/blog/'+path,{method,redirect:'manual'})
  const sibling=()=>sql("SELECT to_jsonb(s)::text FROM sites s WHERE id='"+source+"'")
  const before=sibling()
  const management=process.env.MANAGEMENT_URL+'/desk-two'
  const button=(scope,name)=>scope.getByRole('button',{name,exact:true})
  const row=page.locator('article[data-site="'+target+'"]')
  const dialog=page.locator('dialog[open]')
  const read=async(enabled)=>http(review,{site_id:target,enabled},token)
  try{
    assert.deepEqual(await call(list,{}),await http(list,{},token))
    assert.ok((await client.callTool({name:list,arguments:{}})).isError)
    assert.equal((await request('site_create_options',{},token)).status,403)
    assert.equal((await request(review,start,token)).status,409)
    assert.equal((await request(review,{site_id:randomUUID(),enabled:false},token)).status,404)
    const address=await state()
    assert.equal(address.management_url,management)
    assert.equal((await fetch(management)).status,200)
    const schedule=async()=>{
      const draft={content_id:randomUUID(),operation_id:randomUUID(),expected_head:null,kind:'post',schema_version:1,
        title:'Scheduled while active',description:'',route:'/hold-'+randomUUID(),language:'en',direction:'ltr',
        document:{type:'doc',content:[{type:'paragraph',content:[{type:'text',text:'Review after return'}]}]}}
      const {revision_id}=(await direct('draft_save',{draft})).receipt
      const year=new Date().getUTCFullYear()+1
      return direct('schedule_save',{operation_id:randomUUID(),content_id:draft.content_id,revision_id,
        expected_schedule:null,time_zone:'UTC',local_time:year+'-05-15T11:00'})
    }
    const stale=change(await read(false))
    const missed=await schedule(),future=await schedule()
    assert.equal((await request(apply,stale,token)).status,409)
    const get=async item=>(await direct('schedule_list',{schedule_id:item.schedule_id})).items[0]
    const futureBefore=await get(future)
    assert.equal(futureBefore.state,'scheduled')
    const settings=await direct('public_settings_view')
    const first=await read(false)
    assert.deepEqual(first,await call(review,stop))
    assert.equal(first.scheduled_posts,2)
    const disable=change(first)
    assert.equal((await request(apply,{...disable,confirm:false},token)).status,422)
    assert.equal((await request(apply,{...disable,site_id:source},token)).status,409)
    assert.equal((await request(apply,{...disable,enabled:true},token)).status,409)
    assert.equal((await request(apply,{...disable,review_digest:'wrong'},token)).status,409)
    const revoked=await connect('api',false,scope)
    await require('./site_creation.cjs').revokeWhileWaiting(()=>request(apply,disable,revoked),revoked)
    const lock=require('node:path').dirname(process.env.ACHRIX_TOPOLOGY_FILE)+'/.achrix-site-'+target+'.lock'
    assert.ok(fs.existsSync(lock))
    async function withReader(verify){
      const holder=require('node:child_process').spawn('flock',['-s',lock,'sh','-c','echo ready && cat'])
      const once=require('node:events').once
      const done=once(holder,'exit')
      try{
        await once(holder.stdout,'data')
        await verify()
      }finally{holder.stdin.end();await done}
    }
    await withReader(async()=>{
      assert.equal((await request(apply,disable,token)).status,503)
      await http('public_settings_view',{site_id:source,input:{}})
    })
    assert.deepEqual(await state(),address)
    assert.ok(!stopped())
    let home
    if(aligned){
      const response=await publicGet()
      assert.equal(response.status,200)
      home=await response.text()
      assert.match(home,/First publication/)
    }
    console.log('PASS: Control-only consent, explicit review, unknown site and changed target refusal')
    // Fail the final acknowledgement transaction after the real file effect.
    sql("CREATE FUNCTION interrupt_change() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF OLD.availability_pending IS NOT NULL AND NEW.availability_pending IS NULL THEN RAISE EXCEPTION 'fixture interruption'; END IF; RETURN NEW; END $$; CREATE TRIGGER interrupt_change BEFORE UPDATE ON sites FOR EACH ROW EXECUTE FUNCTION interrupt_change()")
    try{
      const res=await request(apply,disable,token)
      assert.ok(res.status>=500,'expected interrupted confirmation, got '+res.status)
      assert.equal((await state()).pending_enabled,false)
      assert.ok(stopped())
      assert.equal((await request(review,start,token)).status,409)
    }finally{sql("DROP TRIGGER interrupt_change ON sites; DROP FUNCTION interrupt_change()")}
    await page.goto(process.env.CONTROL_URL)
    await button(row,'Finish disabling').waitFor()
    assert.deepEqual(await call(apply,disable),{...stop,replayed:false})
    assert.deepEqual(await http(apply,disable,token),{...stop,replayed:true})
    assert.equal((await state()).enabled,false)
    assert.equal((await fetch(management)).status,404)
    assert.equal((await fetch(management+'/api/openapi.json')).status,404)
    assert.equal((await fetch(management+'/mcp',{method:'POST'})).status,404)
    assert.equal((await http('sites_list',{})).sites.some(s=>s.site_id===target),false)
    const forbidden=await request('content_list',{site_id:target,input:{kind:'post'}})
    assert.ok([403,404].includes(forbidden.status))
    assert.equal((await http('sites_list',{})).sites.some(s=>s.site_id===site_id),true)
    await http('public_settings_view',{site_id:source,input:{}})
    if(aligned){
      for(const path of ['','hello','?q=First','?feed=rss','missing','sitemap.xml']){
        assert.equal((await publicGet(path)).status,503,path)
      }
      assert.equal((await publicGet('','HEAD')).status,503)
      assert.equal((await fetch(process.env.PUBLIC_URL+'/')).status,200)
      console.log('PASS: real Nginx static home, page, search, RSS, missing, sitemap and HEAD paused while sibling serves')
    }
    assert.equal(selected(),original)
    assert.equal(sibling(),before)
    console.log('PASS: interrupted disable, retry across HTTP and MCP, disabled management, grants and independent sibling')
    sql("UPDATE scheduled_posts SET scheduled_at=now()-interval '1 minute' WHERE id='"+missed.schedule_id+"'")
    assert.equal(sql("SELECT count(*) FROM scheduled_posts WHERE site_id='"+target+"' AND next_check='infinity'"),'2')
    fs.renameSync(root+'/current',root+'/held')
    try{assert.equal((await request(review,start,token)).status,409)}
    finally{fs.renameSync(root+'/held',root+'/current')}
    await page.reload()
    await button(row,'Reactivate site').click()
    await button(dialog,'Reactivate site').waitFor()
    const intercept=url=>url.searchParams.get('action')==='site-availability-apply'
    let committed,originalRequest
    await page.route(intercept,async route=>{
      originalRequest=route.request().postDataJSON().draft_json
      const result=await route.fetch()
      committed=await result.json()
      await route.abort()
    })
    try{
      await button(dialog,'Reactivate site').click()
      await button(dialog,'Retry exact request').waitFor()
      assert.deepEqual(committed,{...start,replayed:false})
    }finally{await page.unroute(intercept)}
    const retried=page.waitForResponse(r=>intercept(new URL(r.url())))
    await button(dialog,'Retry exact request').click()
    const reply=await retried
    assert.equal(reply.request().postDataJSON().draft_json,originalRequest)
    assert.equal((await reply.json()).replayed,true)
    await button(row,'Disable site').waitFor()
    await withReader(async()=>assert.equal((await request(apply,disable,token)).status,409))
    assert.equal((await request(apply,disable,token)).status,409)
    assert.equal((await fetch(management)).status,200)
    assert.deepEqual(await state(),address)
    assert.ok(!stopped())
    assert.equal(selected(),original)
    if(aligned)assert.equal(await (await publicGet()).text(),home)
    assert.deepEqual(await direct('public_settings_view'),settings)
    assert.equal((await get(missed)).state,'attention')
    assert.equal((await get(missed)).error,'site_disabled')
    assert.deepEqual(await get(future),futureBefore)
    for(const s of [missed,future])await direct('schedule_cancel',{content_id:s.content_id,expected_schedule:s.schedule_id,operation_id:randomUUID()})
    assert.equal(sibling(),before)
    console.log('PASS: panel reactivation, lost response, identical replay, stale disable refusal, same generation, overdue review and future schedule')
    // Exercise both sides of a real interrupted activation under a still
    // valid author grant. Resume may reconcile but must not switch current.
    for(const switched of [false,true]){
      const pending=await schedule()
      const action={content_id:pending.content_id,expected_schedule:pending.schedule_id,operation_id:randomUUID()}
      const prior=selected()
      sql("CREATE FUNCTION interrupt_ack() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture interrupted'; END $$; CREATE TRIGGER interrupt_ack BEFORE UPDATE OF active_generation ON publication_state FOR EACH ROW EXECUTE FUNCTION interrupt_ack()",'shared')
      try{
        assert.equal((await direct('schedule_publish_now',action)).state,'processing')
      }finally{sql('DROP TRIGGER interrupt_ack ON publication_state; DROP FUNCTION interrupt_ack()','shared')}
      assert.notEqual(selected(),prior)
      if(!switched){
        fs.symlinkSync(prior,root+'/prior')
        fs.renameSync(root+'/prior',root+'/current')
      }
      const retained=selected()
      for(const enabled of [false,true])await http(apply,change(await read(enabled)),token)
      let result=await get(pending)
      for(let i=0;i<40&&result.state==='processing';i++){
        await require('node:timers/promises').setTimeout(500)
        result=await get(pending)
      }
      assert.equal(result.state,switched?'confirmed':'attention')
      assert.equal(result.error,switched?null:'site_disabled')
      assert.equal(selected(),retained)
      if(!switched)await direct('schedule_cancel',{...action,operation_id:randomUUID()})
      console.log('PASS: interrupted publication '+(switched?'confirmed after switch':'held with original pause reason before switch'))
    }
  }finally{await mcp.close()}
}
