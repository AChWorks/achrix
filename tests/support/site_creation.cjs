// SPDX-License-Identifier: MPL-2.0
// Host-prepared destinations in the disposable TLS connections installation.
const assert=require('node:assert/strict')
const sql=require('./connection_sql.cjs')

// Revoke a disposable grant after a mutation reaches the Control gate.
async function revokeWhileWaiting(submit,token){
  const {spawn}=require('node:child_process')
  const {once}=require('node:events')
  const {setTimeout:pause}=require('node:timers/promises')
  const hash=require('node:crypto').createHash('sha256').update(token).digest('hex')
  const grant=sql("SELECT id FROM oauth_connections WHERE token_digest='"+hash+"'")
  assert.match(grant,/^[a-f0-9-]{36}$/)
  const locker=spawn('psql',['-XAtq','-v','ON_ERROR_STOP=1','-d',process.env.FIXTURE_PREFIX+'_kind_control'],{stdio:['pipe','pipe','inherit']})
  const done=once(locker,'exit')
  try{
    locker.stdin.write('BEGIN; SELECT singleton FROM achrix_ownership FOR UPDATE;\n')
    await once(locker.stdout,'data')
    const result=submit()
    for(let i=0;;i++){
      const waiting=sql("SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE '%achrix_ownership%FOR UPDATE%')")
      if(waiting==='t')break
      assert.ok(i<150,'mutation did not reach the reservation gate')
      await pause(30)
    }
    locker.stdin.end("DELETE FROM oauth_connections WHERE id='"+grant+"'; COMMIT;\n")
    assert.equal((await done)[0],0)
    assert.ok([401,403].includes((await result).status))
  }finally{
    if(!locker.stdin.writableEnded)locker.stdin.end('ROLLBACK;\n')
    await done
  }
}

module.exports=async({client,request,site_id,page,connect})=>{
  const call=async(name,args)=>{
    const result=await client.callTool({name,arguments:args})
    assert.ok(!result.isError,name+' '+(result.isError?result.content[0].text:''))
    return result.structuredContent
  }
  const http=async(name,input)=>{
    const result=await request(name,input)
    assert.equal(result.status,200,name)
    return result.json()
  }
  const listing=async()=> (await call('site_create_options',{})).targets
  const targets=await listing()
  assert.equal(targets.length,2)
  const first=targets.find(t=>t.media_placement==='shared')
  const second=targets.find(t=>t.media_placement==='private')
  assert.ok(first&&second)
  const original=()=>sql("SELECT to_jsonb(s)::text FROM sites s WHERE id='"+site_id+"'")
  const before=original()
  const fields={site_id:first.site_id,public_url:'https://new-public.example.test/news/',
    management_url:process.env.MANAGEMENT_URL+'/desk/',preview_url:'https://preview-new.example.test'}
  const review='site_create_review',apply='site_create'
  assert.equal((await request(review,{...fields,site_id:'fa000000-0000-4000-8000-000000000003'})).status,404)
  for(const conflict of [
    {management_url:process.env.CONTROL_URL},
    {management_url:new URL(process.env.CONTROL_URL).origin+'/.well-known'},
    {management_url:process.env.MANAGEMENT_URL+'/.well-known'},
    {management_url:process.env.MANAGEMENT_URL+'/.well-known/oauth-protected-resource'},
    {management_url:process.env.MANAGEMENT_URL+'/.well-known/oauth-authorization-server/team'},
    {management_url:process.env.MANAGEMENT_URL+'/team/api'},
    {preview_url:process.env.PUBLIC_URL},
  ]){
    assert.equal((await request(review,{...fields,...conflict})).status,409)
  }
  // Simulate an ordinary ancestor. A new publication between review and
  // confirmation must not become unreachable through a nested binding.
  const child={...fields,preview_url:null,public_url:process.env.PUBLIC_URL+'/local'}
  sql("UPDATE sites SET preview_origin=NULL WHERE id='"+site_id+"'")
  try{
    for(const path of ['/sitemap.xml','/_achrix/sitemaps','/_achrix/theme','/_achrix/archives','/_achrix/media']){
      assert.equal((await request(review,{...child,management_url:process.env.PUBLIC_URL+path})).status,409,path)
      assert.equal((await request(review,{...child,management_url:child.public_url+path})).status,409,path)
    }
    for(const name of ['theme','archives','media','sitemaps']){
      await http(review,{...child,management_url:process.env.PUBLIC_URL+'/_achrix/'+name+'-demo'})
    }
    const reviewed=await http(review,child)
    sql("INSERT INTO publication_routes(site_id,route,owner_key,status) VALUES ('"+site_id+"','/local/news','fixture:child','active')",true)
    assert.equal((await request(apply,{input:reviewed.input,review_digest:reviewed.review_digest})).status,409)
    assert.equal((await request(review,child)).status,409)
    await http(review,{...child,public_url:process.env.PUBLIC_URL+'/locality'})
  }finally{
    sql("DELETE FROM publication_routes WHERE site_id='"+site_id+"' AND owner_key='fixture:child'",true)
    sql("UPDATE sites SET preview_origin='"+process.env.PREVIEW_URL+"' WHERE id='"+site_id+"'")
  }
  await http(review,{...fields,management_url:process.env.MANAGEMENT_URL+'/.well-known/other'})
  for(const resource of ['api','mcp']){
    const response=await fetch(new URL(process.env.CONTROL_URL).origin+'/.well-known/oauth-protected-resource/control/'+resource)
    assert.equal(response.status,200)
    assert.equal((await response.json()).resource,process.env.CONTROL_URL+'/'+resource)
  }

  const fs=require('node:fs')
  const root=process.env.FIXTURE_DIR
  const pool=root+'/new-media'
  const topology=JSON.parse(fs.readFileSync(process.env.ACHRIX_TOPOLOGY_FILE))
  fs.writeFileSync(pool+'/.achrix-media-pool',JSON.stringify({
    installation:topology.installation_id,pool:first.media_pool_id,instance:require('node:crypto').randomUUID(),
    placement:'shared',reuse_domain:null
  }),{flag:'wx'})
  const path=pool+'/sites/'+first.site_id
  fs.mkdirSync(path,{recursive:true,mode:0o700})
  for(const file of ['existing-file','.achrix-media-owner']){
    fs.writeFileSync(path+'/'+file,second.site_id+'\n',{flag:'wx'})
    assert.equal((await request(review,fields)).status,409)
    assert.equal(fs.readFileSync(path+'/'+file,'utf8'),second.site_id+'\n')
    fs.unlinkSync(path+'/'+file)
  }
  const checked=await call(review,fields)
  assert.equal(checked.input.management_url,process.env.MANAGEMENT_URL+'/desk')
  assert.deepEqual(checked,await http(review,fields))
  const exact={input:checked.input,review_digest:checked.review_digest}
  assert.equal((await request(apply,{...exact,input:{...exact.input,public_url:'https://another.example.test/'}})).status,409)
  assert.equal((await request(apply,{...exact,review_digest:'0'.repeat(64)})).status,409)
  assert.equal(sql('SELECT count(*) FROM sites'),'1')
  assert.equal(sql("SELECT count(*) FROM site_media_placements WHERE site_id='"+first.site_id+"'"),'0')
  const revoke=await connect('api',false,'sites:create')
  await revokeWhileWaiting(()=>request(apply,exact,revoke),revoke)
  assert.equal(sql("SELECT count(*) FROM site_data_pools WHERE id='"+first.data_pool_id+"'"),'0')
  assert.equal(sql("SELECT count(*) FROM site_media_placements WHERE site_id='"+first.site_id+"'"),'0')
  assert.deepEqual(fs.readdirSync(root+'/other-private'),[])
  assert.deepEqual(fs.readdirSync(path),[])
  console.log('PASS: host reservations, discovery, publication ownership, Media and revocation before durable reservation')
  const created=await http(apply,exact)
  assert.deepEqual(created,{site_id:first.site_id,registered:true})
  assert.deepEqual(await call(apply,exact),created)
  assert.deepEqual(await listing(),[second])
  assert.equal((await request(review,fields)).status,409)
  assert.equal((await page.request.get(checked.input.management_url)).status(),200)
  console.log('PASS: live API/MCP site creation, canonical review, nested management, preview isolation, stale refusal and exact replay')

  await page.goto(process.env.CONTROL_URL)
  const button=name=>page.getByRole('button',{name,exact:true})
  await button('Add site').click()
  const dialog=page.locator('dialog[open]')
  const address=dialog.getByLabel('Public address',{exact:true})
  await address.fill('https://second.example.test/blog')
  await dialog.getByLabel('Management address',{exact:true}).fill(process.env.MANAGEMENT_URL+'/desk-two')
  await button('Review site').click()
  const dispatch=url=>url.searchParams.get('action')==='site-create'
  let applied=false
  await page.route(dispatch,async route=>{
    const response=await route.fetch()
    applied=response.ok()
    await route.abort()
  })
  try{
    await button('Register site').click()
    await button('Retry exact request').waitFor()
    assert.ok(applied)
  }finally{await page.unroute(dispatch)}
  await page.reload()
  await button('Resume adding site').click()
  await button('Retry exact request').click()
  await dialog.waitFor({state:'hidden'})
  await page.locator('article[data-site="'+second.site_id+'"]').getByText('https://second.example.test/blog',{exact:true}).waitFor()
  assert.deepEqual(await listing(),[])
  assert.equal(sql('SELECT count(*) FROM sites'),'3')
  // Confirm first publication under the built-in profile using a new,
  // independently narrowed connection. sites:create cannot publish.
  const writer=await connect('api',false,'draft:write media:manage content:publish')
  const publish=async(name,input)=>{
    const response=await request(name,{site_id:second.site_id,input},writer)
    assert.equal(response.status,200,name)
    return response.json()
  }
  const {randomUUID}=require('node:crypto')
  const media_id=randomUUID(),source_id=randomUUID()
  await publish('media_upload',{media_id,source_id,expected_head:null,filename:'image.png',
    base64:await page.evaluate(()=>document.createElement('canvas').toDataURL('image/png').split(',')[1])})
  await publish('media_prepare',{media_id,source_id})
  const draft={content_id:randomUUID(),operation_id:randomUUID(),expected_head:null,kind:'post',schema_version:1,
    title:'First publication',description:'',route:'/hello',language:'en',direction:'ltr',
    document:{type:'doc',attrs:{featuredImage:{mediaId:media_id,sourceRevision:source_id,alt:'Image'}},content:[{type:'paragraph',content:[{type:'text',text:'Hello'}]}]}}
  const saved=await publish('draft_save',{draft})
  const content={content_id:draft.content_id,revision_id:saved.receipt.revision_id}
  const conditions=await publish('content_publish_review',content)
  const live=await publish('content_publish',{...content,conditions,operation_id:randomUUID()})
  assert.equal(live.state,'confirmed')
  assert.equal(new URL(live.public_url).pathname,'/blog/hello')
  const inspector=await connect('api',false,'content:read content:publish')
  for(const [route,expected] of [['/hello','route_already_owned'],['/blog/hello',null]]){
    const copy={...draft,route,content_id:randomUUID(),operation_id:randomUUID()}
    const revision=(await publish('draft_save',{draft:copy})).receipt.revision_id
    const input={content_id:copy.content_id,revision_id:revision,operation_id:randomUUID(),expected_schedule:null,
      time_zone:'UTC',local_time:(new Date().getUTCFullYear()+1)+'-06-01T15:30'}
    const job=await publish('schedule_save',input)
    assert.equal(job.revision_warning,expected)
    assert.equal(job.title,'')
    assert.deepEqual(await publish('schedule_save',input),job)
    const r=await request('schedule_list',{site_id:second.site_id,input:{schedule_id:job.schedule_id}},inspector)
    assert.equal(r.status,200)
    assert.equal((await r.json()).items[0].revision_warning,expected)
    await publish('schedule_cancel',{content_id:copy.content_id,expected_schedule:job.schedule_id,operation_id:randomUUID()})
  }
  console.log('PASS: nested site canonical route collision and free prefixed route, save, list and replay')
  assert.equal(original(),before)
  console.log('PASS: first publication on nested public path with built-in Theme and separate authorization')
  console.log('PASS: Control enrollment on shared DB with private Media, lost committed response, reload, exact retry and unchanged sibling')
  return {source:first.site_id,target:second.site_id,firstPost:content}
}

module.exports.revokeWhileWaiting=revokeWhileWaiting
