// SPDX-License-Identifier: MPL-2.0
// The clock and database belong exclusively to check-postgres.sh.
const {randomUUID,createHash}=require('node:crypto')
const {execFileSync}=require('node:child_process')
const assert=require('node:assert/strict')
const {setTimeout:pause}=require('node:timers/promises')

function sql(query,site=false){
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  assert.match(process.env.FIXTURE_PREFIX,/^achrixt_[0-9a-f]{12}$/)
  return execFileSync('psql',['-XAtq','-v','ON_ERROR_STOP=1','-d',process.env.FIXTURE_PREFIX+(site?'_kind_site':'_kind_control'),'-c',query],{encoding:'utf8'}).trim()
}
// Caddy serves synthetic OAuth callbacks in this fixture. Verify the
// activated tree itself, using the route returned in the public receipt.
function live(result){
  const url=new URL(result.public_url)
  assert.equal(url.origin,process.env.PUBLIC_URL)
  assert.match(url.pathname,/^\/queue-/)
  const hash=createHash('sha256').update(url.pathname).digest('hex')
  const path=require('node:path').join(process.env.FIXTURE_DIR,'kind-public','current',hash.slice(0,2),hash.slice(2,4),hash+'.html')
  assert.match(require('node:fs').readFileSync(path,'utf8'),/نمونه/)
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

module.exports=async({call,http,request,argsFor,network,draft,admin})=>{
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
  const make=async(kind='post')=>{
    const copy={...draft,kind,operation_id:randomUUID(),content_id:randomUUID(),route:'/queue-'+randomUUID()}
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
  assert.equal(first.publish_at,year+'-04-15T09:30:00Z')
  assert.deepEqual(await http('schedule_save',data),first)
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
  const run=await call('schedule_save',await make())
  const now=await http('schedule_save',await make())
  const immediate=action(now)
  const posted=await http('schedule_publish_now',immediate)
  assert.equal(posted.state,'confirmed')
  assert.deepEqual(await http('schedule_publish_now',immediate),posted)
  live(posted)
  await http('schedule_timezone',zone('Asia/Tehran',original))
  assert.equal((await read(run)).publish_at,run.publish_at)
  await Promise.all([due(run.schedule_id),due(stale.schedule_id,'attention')])
  assert.equal((await read(stale)).error,'schedule_conflict')
  assert.equal((await call('schedule_cancel',action(stale))).state,'cancelled')
  const published=await read(run)
  live(published)
  // Interrupt after publication confirmation, before recording the queue outcome.
  assert.match(run.schedule_id,/^[a-f0-9-]{36}$/)
  sql("UPDATE scheduled_posts SET state='processing',next_check=now(),public_url=NULL WHERE id='"+run.schedule_id+"'")
  await due(run.schedule_id)
  assert.equal((await read(run)).public_url,published.public_url)
  const moved=await call('schedule_save',{...await make(),time_zone:original})
  assert.match(moved.schedule_id,/^[a-f0-9-]{36}$/)
  sql("UPDATE scheduled_posts SET data_epoch=data_epoch-1 WHERE id='"+moved.schedule_id+"'")
  await due(moved.schedule_id,'attention')
  assert.equal((await read(moved)).public_url,null)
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

module.exports.legacy=async({connect,request,argsFor})=>{
  const grant=await connect('api',false,'content:publish',true,client=>{
    assert.match(client,/^fixture-[a-f0-9-]{36}$/)
    // A pending pre-migration code has the default consent marker.
    assert.equal(sql("UPDATE oauth_connections SET renewable=DEFAULT WHERE client_id='"+client+"' AND token_digest IS NULL AND code_digest IS NOT NULL RETURNING 1"),'1')
  })
  assert.equal(grant.refresh_token,undefined)
  const probe=(name,body)=>request(name,argsFor(body),grant.access_token)
  assert.equal((await probe('content_publish_receipt',{operation_id:randomUUID()})).status,200)
  assert.equal((await probe('schedule_zones',{})).status,403)
  assert.equal((await probe('schedule_timezone',{operation_id:randomUUID(),expected_zone:'UTC',time_zone:'Asia/Tehran'})).status,403)
  console.log('PASS: legacy publication code and bearer retain direct access without scheduling')
}
