// SPDX-License-Identifier: MPL-2.0
// The clock and database belong exclusively to check-postgres.sh.
const {randomUUID,createHash}=require('node:crypto')
const {execFileSync}=require('node:child_process')
const assert=require('node:assert/strict')
const {setTimeout:pause}=require('node:timers/promises')

function sql(query){
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  assert.match(process.env.FIXTURE_PREFIX,/^achrixt_[0-9a-f]{12}$/)
  return execFileSync('psql',['-XAtq','-v','ON_ERROR_STOP=1','-d',process.env.FIXTURE_PREFIX+'_kind_control','-c',query],{encoding:'utf8'}).trim()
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
  const posted=await call('schedule_publish_now',immediate)
  assert.equal(posted.state,'confirmed')
  assert.deepEqual(await call('schedule_publish_now',immediate),posted)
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
  const pending=await make()
  pending.time_zone=original
  const revoked=await http('schedule_save',pending)
  if(network){
    const restart=await make()
    await admin('schedule/schedule_save',{...restart,time_zone:original})
  }
  console.log('PASS: schedule API/MCP, zones, DST gap, conflicts, superseded revision, due activation, idempotency and recovery')
  return async()=>due(revoked.schedule_id,'attention')
}
