// SPDX-License-Identifier: MPL-2.0
// The clock and database belong exclusively to check-postgres.sh.
const {randomUUID,createHash}=require('node:crypto')
const sql=require('./connection_sql.cjs')
const {panel}=require('./daily_connections.cjs')
const assert=require('node:assert/strict')
const {setTimeout:pause}=require('node:timers/promises')

// Caddy serves synthetic OAuth callbacks in this fixture. Verify the
// activated tree itself, using the route returned in the public receipt.
function live(result){
  const url=new URL(result.public_url)
  assert.equal(url.origin,process.env.PUBLIC_URL)
  assert.match(url.pathname,/^\/queue-/)
  const hash=createHash('sha256').update(url.pathname).digest('hex')
  const path=require('node:path').join(process.env.FIXTURE_DIR,'kind-public','current',hash.slice(0,2),hash.slice(2,4),hash+'.html')
  const html=require('node:fs').readFileSync(path,'utf8')
  assert.match(html,/نمونه/)
  return html
}
async function due(id,state='confirmed'){
  assert.match(id,/^[a-f0-9-]{36}$/)
  sql("UPDATE scheduled_posts SET next_check=now()-interval '1 minute',scheduled_at=now()-interval '1 minute' WHERE id='"+id+"'")
  for(let i=0;i<40;i++){
    const got=sql("SELECT state FROM scheduled_posts WHERE id='"+id+"'")
    if(got===state)return
    if(!['processing','scheduled'].includes(got))assert.fail('Expected '+state+', got '+got)
    await pause(500)
  }
  assert.fail('Schedule did not reach '+state)
}

module.exports=async({call,http,request,argsFor,network,draft,admin,site_id,page,base,selected,client,client_id,connect,mcpClient})=>{
  const localDay=(instant,timeZone)=>new Intl.DateTimeFormat('sv-SE',{timeZone}).format(new Date(instant))
  const daily=async check=>{
    const response=await request('site_daily',{})
    assert.equal(response.status,200)
    const result=await client.callTool({name:'site_daily',arguments:{}})
    assert.ok(!result.isError)
    for(const data of [await response.json(),result.structuredContent]){
      assert.equal(data.next,null)
      assert.equal(data.items.length,1)
      const item=data.items[0],info=item.observation
      assert.equal(item.site_id,site_id)
      assert.equal(info.site_id,site_id)
      assert.equal(info.local_day,localDay(info.observed_at,info.publication_zone))
      assert.ok(Date.parse(info.next_day_at)>Date.parse(info.observed_at))
      assert.equal(localDay(Date.parse(info.next_day_at)-1,info.publication_zone),info.local_day)
      assert.notEqual(localDay(info.next_day_at,info.publication_zone),info.local_day)
      assert.equal(item.statuses.includes('posted'),info.posted_today)
      assert.equal(item.statuses.includes('scheduled'),item.scheduled_today)
      assert.equal(item.statuses.includes('missing'),!info.posted_today&&!item.scheduled_today)
      check(item,info)
    }
  }
  const observe=async()=>{
    const response=await request('site_observation',{site_id})
    assert.equal(response.status,200)
    const info=await response.json()
    assert.equal(info.local_day,localDay(info.observed_at,info.publication_zone))
    assert.ok(Date.parse(info.next_day_at)>Date.parse(info.observed_at))
    const mcp=await client.callTool({name:'site_observation',arguments:{site_id}})
    assert.ok(!mcp.isError)
    for(const key of ['last_post_at','last_post_on','next_scheduled_at','next_schedule','attention','publication_zone']){
      assert.deepEqual(mcp.structuredContent[key],info[key],key)
    }
    return info
  }
  const zone=(expected_zone,time_zone)=>({operation_id:randomUUID(),expected_zone,time_zone})
  const original=(await http('schedule_list',{})).time_zone
  assert.ok((await call('schedule_zones',{})).zones.includes('Asia/Tehran'))
  const fail=async(name,input,status)=>{
    const res=await request(name,argsFor(input))
    assert.equal(res.status,status,name)
    return res.json()
  }
  await fail('schedule_timezone',zone(original,'Unknown/Unknown'),422)
  await http('schedule_timezone',zone(original,'America/New_York'))
  const year=new Date().getUTCFullYear()+1
  const make=async(kind='post',route='/queue-'+randomUUID())=>{
    const copy={...draft,kind,operation_id:randomUUID(),content_id:randomUUID(),route}
    const {revision_id}= (await call('draft_save',{draft:copy})).receipt
    return {content_id:copy.content_id,revision_id,operation_id:randomUUID(),expected_schedule:null,local_time:year+'-04-15T13:00',time_zone:'Asia/Tehran'}
  }
  const data=await make()
  const gap=8+(7-new Date(Date.UTC(year,2,8)).getUTCDay())%7
  for(const local_time of [year+'-03-'+String(gap).padStart(2,'0')+'T02:10','2020-03-10T02:30',year+'-02-30T02:30']){
    const error=await fail('schedule_save',{...data,time_zone:'America/New_York',local_time},422)
    assert.equal(error.error,'invalid_schedule_time')
  }
  await fail('schedule_save',data,409)
  await call('schedule_timezone',zone('America/New_York','Asia/Tehran'))
  await fail('schedule_save',await make('page'),409)
  const first=await http('schedule_save',data)
  assert.equal(first.revision_warning,null)
  assert.ok(!Object.hasOwn(first,'delegated_authority'))
  assert.equal(first.connection_warning,'renewal_needed')
  if(network){
    const info=await observe()
    assert.equal(info.next_scheduled_at,first.publish_at)
    assert.equal(info.publication_zone,'Asia/Tehran')
    assert.deepEqual(info.next_schedule,{content_id:first.content_id,schedule_id:first.schedule_id,
      revision_warning:null,connection_warning:'renewal_needed'})
    const redacted=data=>{
      const item=data.items[0]
      assert.equal(item.observation.next_scheduled_at,first.publish_at)
      assert.equal(item.observation.next_schedule,null)
      assert.equal(item.first_warning,null)
      assert.equal(item.warning_count,null)
      assert.ok(!item.statuses.includes('warning'))
      const raw=JSON.stringify(data)
      for(const value of [first.content_id,first.schedule_id,first.revision_id,first.connection_warning]){
        assert.ok(!raw.includes(value))
      }
    }
    const revoke=async token=>{
      const revoked=await fetch(base+'/oauth/revoke',{method:'POST',body:new URLSearchParams({client_id,token})})
      assert.equal(revoked.status,200)
    }
    const readOnly=await connect('mcp',false,'inventory:read')
    const restricted=await mcpClient(readOnly)
    try{
      await restricted.listTools()
      const result=await restricted.callTool({name:'site_daily',arguments:{}})
      assert.ok(!result.isError)
      redacted(result.structuredContent)
    }finally{await restricted.close();await revoke(readOnly)}
    for(const scope of ['inventory:read','content:read inventory:read','content:publish inventory:read']){
      const token=await connect('api',false,scope)
      try{
        const res=await request('site_observation',{site_id,details:true},token)
        assert.equal(res.status,200)
        const limited=await res.json()
        const summary=await request('site_daily',{},token)
        assert.equal(summary.status,200)
        redacted(await summary.json())
        assert.equal(limited.next_scheduled_at,first.publish_at)
        assert.equal(limited.next_schedule,null)
        for(const id of [first.content_id,first.schedule_id,first.revision_id]){
          assert.ok(!JSON.stringify(limited).includes(id))
        }
      }finally{
        await revoke(token)
        assert.equal((await request('site_daily',{},token)).status,401)
      }
    }
    const reviewer=await connect('api',false,'content:read content:publish inventory:read')
    try{
      const response=await request('site_daily',{},reviewer)
      assert.equal(response.status,200)
      const [item]=(await response.json()).items
      assert.deepEqual(item.first_warning,{...info.next_schedule,publish_at:first.publish_at})
      assert.equal(item.warning_count,1)
    }finally{await revoke(reviewer)}
    await page.goto(base+'?view=overview&lang=en'+selected)
  }
  assert.equal(first.publish_at,year+'-04-15T09:30:00Z')
  assert.deepEqual(await http('schedule_save',data),first)
  for(const read of [call,http]){
    const row=(await read('site_overview',{})).post_schedules[data.content_id]
    assert.equal(row.revision_id,data.revision_id)
    assert.equal(row.publish_at,first.publish_at)
    assert.equal(row.state,'scheduled')
  }
  await fail('schedule_save',{...data,local_time:year+'-04-15T12:40'},409)
  await fail('schedule_save',{...data,operation_id:randomUUID()},409)
  const replacement=await call('schedule_save',{...data,expected_schedule:first.schedule_id,operation_id:randomUUID()})
  const action=s=>({content_id:s.content_id,expected_schedule:s.schedule_id,operation_id:randomUUID()})
  const read=async s=>(await call('schedule_list',{schedule_id:s.schedule_id})).items[0]
  assert.equal((await read(first)).state,'cancelled')
  await fail('schedule_cancel',action(first),409)
  const cancel=action(replacement)
  assert.equal((await http('schedule_cancel',cancel)).state,'cancelled')
  assert.equal((await http('schedule_cancel',cancel)).state,'cancelled')
  const stale=await http('schedule_save',await make())
  await call('draft_save',{draft:{...draft,route:'/changed-'+randomUUID(),operation_id:randomUUID(),content_id:stale.content_id,expected_head:stale.revision_id}})
  assert.equal((await read(stale)).revision_warning,'revision_changed')
  if(network){
    const info=await observe()
    assert.equal(info.next_schedule.schedule_id,stale.schedule_id)
    assert.equal(info.next_schedule.revision_warning,'revision_changed')
    assert.equal(info.next_schedule.connection_warning,'renewal_needed')
    assert.equal(info.attention,0)
    for(const [lang,width] of [['fa',390],['en',1366]]){
      await page.setViewportSize({width,height:820})
      await page.goto(base+'?view=sites&lang='+lang)
      const row=page.locator('article[data-site="'+site_id+'"]')
      await row.getByText(lang==='fa'?'پیش‌نویس تغییر کرده':'Draft changed',{exact:true}).waitFor()
      await row.getByText(lang==='fa'?'اتصال نیاز به تمدید دارد':'Connection needs renewal',{exact:true}).waitFor()
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1))
      const link=row.locator('a[href*="schedules='+stale.schedule_id+'"]')
      const target=new URL(await link.getAttribute('href'),base)
      assert.equal(target.searchParams.get('site'),site_id)
      assert.equal(target.searchParams.get('content'),stale.content_id)
      await link.click()
      const dialog=page.locator('dialog[open]')
      await dialog.getByText(lang==='fa'?/پیش از انتشار، اتصال باید تمدید شود/:/connection needs renewal/).first().waitFor()
      assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1))
      await page.keyboard.press('Escape')
      // A stale link must not silently act on a different job.
      target.searchParams.set('schedules',first.schedule_id)
      await page.goto(target.href)
      const reopened=page.locator('dialog[open]')
      await reopened.getByRole('alert').waitFor()
      assert.ok(await reopened.locator('input[type=datetime-local]').isDisabled())
      await page.keyboard.press('Escape')
    }
    await page.goto(base+'?view=overview&lang=en'+selected)
    // At 18:00 in the chosen zone the clean session job is 6–18 hours
    // away. The later delegated job has two warnings on just one Post.
    const clock=new Date()
    const today=clock.getUTCHours()<12?'UTC':'Etc/GMT+12'
    let currentZone=today
    await http('schedule_timezone',zone('Asia/Tehran',today))
    try{
      const clean=await admin('schedule/schedule_save',{...await make(),time_zone:today,local_time:clock.toISOString().slice(0,10)+'T18:00'})
      const jobs=[clean]
      try{
        // Put the first warning beyond the 25-row schedule_list page.
        for(let i=0;i<24;i++){
          jobs.push(await admin('schedule/schedule_save',{...await make(),time_zone:today,
            local_time:clock.toISOString().slice(0,10)+'T19:00'}))
        }
        const earliest=await observe()
        assert.deepEqual(earliest.next_schedule,{content_id:clean.content_id,schedule_id:clean.schedule_id,
          revision_warning:null,connection_warning:null})
        await daily((item,observation)=>{
          assert.equal(observation.publication_zone,today)
          assert.deepEqual(observation.next_schedule,earliest.next_schedule)
          assert.equal(item.scheduled_today,true)
          assert.ok(item.statuses.includes('warning'))
          assert.equal(item.warning_count,1)
          assert.deepEqual(item.first_warning,{...info.next_schedule,publish_at:stale.publish_at})
        })
        for(const [lang,width] of [['fa',390],['en',1366]]){
          await page.setViewportSize({width,height:820})
          await panel(page,lang)
          const filter=page.locator('select[name=daily-status]')
          const row=page.locator('article[data-site="'+site_id+'"]')
          await filter.selectOption('scheduled')
          await row.locator('a[href*="schedules='+clean.schedule_id+'"]').waitFor()
          await filter.selectOption('warning')
          const warning=row.locator('a[data-warning="'+stale.schedule_id+'"]')
          const url=new URL(await warning.getAttribute('href'),base)
          assert.equal(url.searchParams.get('site'),site_id)
          assert.equal(url.searchParams.get('content'),stale.content_id)
          assert.equal(url.searchParams.get('schedules'),stale.schedule_id)
          assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1))
          await warning.click()
          await page.locator('dialog[open]').getByText(lang==='fa'?/پیش از انتشار، اتصال باید تمدید شود/:/connection needs renewal/).first().waitFor()
          await page.keyboard.press('Escape')
        }
        // The same instant usually lands tomorrow on the opposite
        // side of midnight. Use the server sample if the day just changed.
        const other=today==='UTC'?'Etc/GMT+12':'UTC'
        await http('schedule_timezone',zone(today,other))
        currentZone=other
        await daily((item,observation)=>{
          assert.equal(observation.publication_zone,other)
          assert.equal(observation.next_scheduled_at,clean.publish_at)
          assert.equal(item.scheduled_today,localDay(clean.publish_at,other)===observation.local_day)
        })
      }finally{for(const job of jobs)await http('schedule_cancel',action(job))}
    }finally{await http('schedule_timezone',zone(currentZone,'Asia/Tehran'))}
    await page.goto(base+'?view=overview&lang=en'+selected)
    console.log('PASS: scoped schedule warnings, queued warning after 25 clean jobs and exact site/post navigation, FA and EN')
  }
  const run=await call('schedule_save',await make())
  const now=await http('schedule_save',await make())
  const immediate=action(now)
  const posted=await http('schedule_publish_now',immediate)
  assert.equal(posted.state,'confirmed')
  assert.deepEqual(await http('schedule_publish_now',immediate),posted)
  live(posted)
  const blockedInput=await make('post',new URL(posted.public_url).pathname)
  const blocked=await call('schedule_save',blockedInput)
  assert.equal(blocked.state,'scheduled')
  assert.equal(blocked.revision_warning,'route_already_owned')
  assert.equal(blocked.connection_warning,'renewal_needed')
  assert.deepEqual(await call('schedule_save',blockedInput),blocked)
  assert.equal((await http('schedule_list',{schedule_id:blocked.schedule_id})).items[0].revision_warning,'route_already_owned')
  await due(blocked.schedule_id,'attention')
  const filtered=await call('schedule_list',{attention_only:true})
  assert.deepEqual(filtered,await http('schedule_list',{attention_only:true}))
  assert.ok(filtered.items.every(s=>s.state==='attention'))
  assert.equal(filtered.items.find(s=>s.schedule_id===blocked.schedule_id).error,'route_already_owned')
  if(network){
    await page.setViewportSize({width:390,height:844})
    await daily((item,info)=>{
      assert.equal(info.attention,1)
      assert.ok(item.statuses.includes('error'))
      assert.ok(item.statuses.includes('warning'))
      assert.equal(item.warning_count,2)
      assert.equal(item.scheduled_today,false)
    })
    await panel(page,'fa')
    await page.locator('select[name=daily-status]').selectOption('error')
    const link=page.locator('article[data-site="'+site_id+'"] a[href*="schedules=attention"]')
    await link.waitFor()
    assert.equal(new URL(await link.getAttribute('href'),base).searchParams.get('site'),site_id)
    await link.click()
    const dialog=page.locator('dialog[open]')
    await dialog.getByText(/این نشانی قبلاً استفاده شده/).first().waitFor()
    assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1))
    await dialog.getByRole('button',{name:'نمایش همهٔ زمان‌بندی‌ها'}).click()
    await dialog.getByText(/پیش از انتشار، اتصال باید تمدید شود/).first().waitFor()
    await page.keyboard.press('Escape')
    await page.goto(base+'?view=overview&lang=en'+selected)
    await page.setViewportSize({width:1280,height:720})
  }
  await http('schedule_cancel',action(blocked))
  console.log('PASS: scheduled route warning, expiry, live revision, failure, attention filter and recovery')
  // Publish in a zone on the other side of midnight from UTC. Pending
  // schedules retain their deadline. The first live day uses the site zone.
  const east='Pacific/Kiritimati',west='Etc/GMT+12'
  const started=new Date()
  const localZone=started.getUTCHours()>=11?east:west
  await http('schedule_timezone',zone('Asia/Tehran',localZone))
  assert.equal((await read(run)).publish_at,run.publish_at)
  await Promise.all([due(run.schedule_id),due(stale.schedule_id,'attention')])
  assert.equal((await read(stale)).error,'schedule_conflict')
  assert.equal((await call('schedule_cancel',action(stale))).state,'cancelled')
  const published=await read(run)
  const stamp=html=>html.match(/<time datetime="([^"]+)">([^<]+)<\/time>/)
  const [,instant,day]=stamp(live(published))
  assert.equal(day,localDay(instant,localZone))
  if(started.toISOString().slice(0,10)===instant.slice(0,10))assert.notEqual(day,instant.slice(0,10))
  const route=new URL(published.public_url).pathname
  assert.match(run.content_id,/^[a-f0-9-]{36}$/)
  const row=()=>sql("SELECT first_published_on,listing->>'published_on',listing->>'published_at' FROM publication_content WHERE content_id='"+run.content_id+"'",true)
  assert.equal(row(),[day,day,instant].join('|'))
  if(network){
    const fresh=await observe()
    assert.equal(fresh.last_post_at,instant)
    assert.equal(fresh.last_post_on,day)
    assert.equal(fresh.posted_today,day===localDay(new Date(fresh.observed_at),localZone))
    await daily((item,info)=>{
      assert.equal(info.publication_zone,localZone)
      assert.equal(info.last_post_at,instant)
      assert.equal(info.last_post_on,day)
      assert.equal(info.posted_today,day===info.local_day)
      assert.equal(item.warning_count,0)
      assert.ok(!item.statuses.includes('error'))
    })
    const pageDraft=await make('page')
    const target={content_id:pageDraft.content_id,revision_id:pageDraft.revision_id}
    const result=await call('content_publish',{...target,conditions:await http('content_publish_review',target),operation_id:randomUUID()})
    assert.equal(result.state,'confirmed')
    const changed=await observe()
    assert.notEqual(changed.last_publication,fresh.last_publication)
    assert.equal(changed.last_post_at,instant)
    assert.equal(changed.last_post_on,day)
  }
  await call('schedule_timezone',zone(localZone,original))
  const update=await http('draft_save',{draft:{...draft,content_id:run.content_id,expected_head:run.revision_id,route,
    title:'تاریخ انتشار',operation_id:randomUUID()}})
  const target={content_id:run.content_id,revision_id:update.receipt.revision_id}
  const edited=await call('content_publish',{...target,conditions:await http('content_publish_review',target),operation_id:randomUUID()})
  assert.equal(edited.state,'confirmed')
  assert.deepEqual(stamp(live(edited)).slice(1),[instant,day])
  if(network){
    const changed=await observe()
    assert.equal(changed.last_post_at,instant)
    assert.equal(changed.last_post_on,day)
    assert.equal(changed.posted_today,localDay(new Date(instant),original)===localDay(new Date(changed.observed_at),original))
    await daily((item,info)=>{
      assert.equal(info.publication_zone,original)
      assert.equal(info.last_post_at,instant)
      assert.equal(info.last_post_on,day)
      assert.equal(info.posted_today,localDay(instant,original)===info.local_day)
      assert.equal(item.scheduled_today,false)
    })
  }
  assert.equal(row(),[day,day,instant].join('|'))
  console.log('PASS: scheduled local publication day and exact UTC instant survive zone change and explicit update')
  // Interrupt after publication confirmation, before recording the queue outcome.
  assert.match(run.schedule_id,/^[a-f0-9-]{36}$/)
  sql("UPDATE scheduled_posts SET state='processing',next_check=now(),public_url=NULL WHERE id='"+run.schedule_id+"'")
  await due(run.schedule_id)
  assert.equal((await read(run)).public_url,published.public_url)
  const moved=await call('schedule_save',{...await make(),time_zone:original})
  assert.match(moved.schedule_id,/^[a-f0-9-]{36}$/)
  sql("UPDATE scheduled_posts SET data_epoch=data_epoch-1 WHERE id='"+moved.schedule_id+"'")
  await due(moved.schedule_id,'attention')
  const relocated=await read(moved)
  assert.equal(relocated.public_url,null)
  assert.equal(relocated.error,'site_placement_changed')
  for(const lang of ['fa','en']){
    await page.goto(base+'?view=posts&schedules=attention&lang='+lang+selected)
    const dialog=page.locator('dialog[open]')
    await dialog.getByText(lang==='fa'?/محل ذخیره‌سازی سایت تغییر کرده/:/Site storage changed/).first().waitFor()
    await page.keyboard.press('Escape')
  }
  await call('schedule_cancel',action(moved))
  const pending=await make()
  pending.time_zone=original
  const revoked=await http('schedule_save',pending)
  if(network){
    const restart=await make()
    await admin('schedule/schedule_save',{...restart,time_zone:original})
  }
  console.log('PASS: schedule API/MCP, zones, DST gap, conflicts, superseded revision, due activation, idempotency and recovery')
  // Fail after the site journal is prepared, before acknowledging activation.
  const interrupted=await http('schedule_save',{...await make(),time_zone:original})
  const fs=require('node:fs')
  assert.match(process.env.FIXTURE_DIR,/^\/[^\n]+\/tmp\.[a-zA-Z0-9]+$/)
  const pointer=process.env.FIXTURE_DIR+'/kind-public/current'
  const prior=fs.readlinkSync(pointer)
  sql("CREATE FUNCTION stop_schedule_ack() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture schedule interrupted'; END $$; CREATE TRIGGER stop_schedule_ack BEFORE UPDATE OF active_generation ON publication_state FOR EACH ROW EXECUTE FUNCTION stop_schedule_ack()",true)
  try{
    const attempt=await http('schedule_publish_now',action(interrupted))
    assert.equal(attempt.state,'processing')
  }finally{
    sql('DROP TRIGGER stop_schedule_ack ON publication_state; DROP FUNCTION stop_schedule_ack()',true)
  }
  assert.notEqual(fs.readlinkSync(pointer),prior)
  assert.equal(sql("SELECT count(*) FROM publication_operations WHERE state='prepared'",true),'1')
  if(!network){
    // Reproduce a pre-switch crash with the exact previous fixture pointer.
    fs.symlinkSync(prior,pointer+'.prior')
    fs.renameSync(pointer+'.prior',pointer)
  }
  return async()=>{
    assert.match(posted.schedule_id,/^[a-f0-9-]{36}$/)
    sql("UPDATE scheduled_posts SET state='processing',next_check=now()+interval '1 minute',public_url=NULL WHERE id='"+posted.schedule_id+"'")
    // Model the exact stale placement snapshot seen by the worker after
    // a completed pool transfer. Keep real runtime fences on the live fixture.
    if(!network){
      assert.match(interrupted.schedule_id,/^[a-f0-9-]{36}$/)
      sql("UPDATE scheduled_posts SET data_epoch=data_epoch-1 WHERE id IN ('"+posted.schedule_id+"','"+interrupted.schedule_id+"')")
    }
    const before=await admin('schedule/schedule_list',{schedule_id:revoked.schedule_id})
    assert.equal(before.items[0].connection_warning,'authority_unavailable')
    await Promise.all([due(revoked.schedule_id,'attention'),due(posted.schedule_id),due(interrupted.schedule_id,network?'confirmed':'attention')])
    const status=async s=>(await admin('schedule/schedule_list',{schedule_id:s.schedule_id})).items[0]
    assert.equal((await status(posted)).public_url,posted.public_url)
    assert.equal((await status(revoked)).error,'authority_unavailable')
    if(network)live(await status(interrupted))
    else assert.equal(fs.readlinkSync(pointer),prior)
    assert.equal(sql("SELECT count(*) FROM publication_operations WHERE state='prepared'",true),'0')
    const sibling=await admin('schedule/schedule_publish_now',action(revoked))
    assert.equal(sibling.state,'confirmed')
    live(sibling)
    console.log('PASS: disconnected recovery, exact confirmed receipt, '+(network?'post-switch confirmation':'pre-switch retirement')+' and subsequent publication')
  }
}
