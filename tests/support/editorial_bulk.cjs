// SPDX-License-Identifier: MPL-2.0
// Real transport grants, browser sessions and disposable databases owned by
// connections_browser.cjs. No external service or application test switches.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

module.exports=async({call,http,request,argsFor,draft,source,page,base,selected,button})=>{
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  const make=async(extra={})=>{
    const data={...draft,operation_id:randomUUID(),content_id:randomUUID(),
      route:'/bulk-'+randomUUID(),title:'Bulk '+randomUUID(),...extra}
    const {receipt}=await http('draft_save',{draft:data})
    return {data,content_id:data.content_id,revision_id:receipt.revision_id}
  }
  const item=({content_id,revision_id})=>({content_id,expected_head:revision_id,operation_id:randomUUID()})
  const target=({content_id})=>({content_id})
  const exact=({content_id,revision_id})=>({content_id,revision_id})
  const run=async(client,action,...items)=>(await client('bulk_content',{action,items})).items
  const select=async(row,revision_id)=>{
    const r=await call('publication_review',target(row))
    return request('publication_select',argsFor({...target(row),revision_id,expected_intent:r.intent_version,expected_generation:r.active_generation}))
  }
  const [a,b,c,d,e]=await Promise.all([make(),make(),make(),make(),make()])
  const active=await http('content_open',target(draft))
  const lock={...target(c),lock_id:randomUUID(),acquire:true}
  assert.equal((await call('content_lock',lock)).status,'acquired')
  const edit={...b.data,operation_id:randomUUID(),expected_head:b.revision_id,title:'Newer title'}
  assert.equal((await call('draft_save',{draft:edit})).status,'saved')
  assert.equal((await select(d,d.revision_id)).status,200)
  const time_zone=(await http('schedule_list',{})).time_zone
  const schedule=row=>({...exact(row),operation_id:randomUUID(),time_zone,expected_schedule:null,
    local_time:(new Date().getUTCFullYear()+1)+'-04-15T13:00'})
  const same=schedule(e)
  const [queued,again]=await Promise.all([http('schedule_save',same),http('schedule_save',same)])
  assert.deepEqual(queued,again)
  const trash=item(a)
  const snapshot=await http('content_history',target(a))
  const results=await run(http,'trash',item(active),item(c),item(d),item(e),item(b),{...item(a),content_id:'invalid'},trash)
  assert.deepEqual(results.map(r=>r.status),['active','locked','queued','scheduled','head_conflict','invalid','saved'])
  assert.ok(results.slice(0,-1).every(r=>r.receipt===null))
  assert.equal((await call('content_observation',target(a))).trashed,true)
  assert.equal((await call('content_open',target(a))).trashed,true)
  const lookup={operation_id:trash.operation_id}
  assert.deepEqual((await http('draft_receipt',lookup)).receipt,results.at(-1).receipt)
  assert.equal((await call('draft_receipt',lookup)).receipt,null)
  assert.equal((await run(http,'restore',trash))[0].status,'operation_conflict')
  assert.equal((await run(http,'trash',trash))[0].status,'replayed')
  const query={kind:'post',search:a.data.title}
  assert.ok(!(await http('content_list',query)).items.some(row=>row.id===a.content_id))
  assert.ok((await call('content_list',{...query,status:'trash'})).items.some(row=>row.id===a.content_id&&row.trashed))
  assert.equal((await select(a,a.revision_id)).status,409)
  assert.equal((await request('schedule_save',argsFor(schedule(a)))).status,409)
  const direct={...exact(a),operation_id:randomUUID(),conditions:await call('content_publish_review',exact(a))}
  assert.equal((await call('content_publish',direct)).state,'not_started')
  const write={...a.data,operation_id:randomUUID(),expected_head:a.revision_id}
  assert.equal((await call('draft_save',{draft:write})).status,'trashed')
  // A lock acquired on an item in Trash must still protect its restoration.
  const protect={...target(a),lock_id:randomUUID(),acquire:true}
  await http('content_lock',protect)
  const restore=item(a)
  assert.equal((await run(call,'restore',restore))[0].status,'locked')
  await http('content_lock',{...protect,acquire:false})
  const [restored]=await run(call,'restore',restore)
  assert.equal(restored.status,'saved')
  assert.equal(restored.receipt.action,'restore')
  assert.deepEqual((await call('draft_receipt',{operation_id:restore.operation_id})).receipt,restored.receipt)
  assert.equal((await run(http,'trash',trash))[0].status,'replayed')
  assert.equal((await http('content_observation',target(a))).trashed,false)
  assert.deepEqual(await call('content_history',target(a)),snapshot)
  assert.equal((await run(http,'duplicate',item(c)))[0].status,'locked')
  await call('content_lock',{...lock,acquire:false})
  await call('schedule_cancel',{...target(e),operation_id:randomUUID(),expected_schedule:queued.schedule_id})
  assert.equal((await select(d,null)).status,200)
  assert.deepEqual((await run(http,'trash',item(d),item(e))).map(r=>r.status),['saved','saved'])

  const image={type:'mediaReference',attrs:{mediaId:source.media_id,sourceRevision:source.source_id,alt:'A'}}
  const original=await make({kind:'page',document:{type:'doc',content:[...draft.document.content,image]}})
  const duplicate=item(original)
  const [first,second]=await Promise.all([run(http,'duplicate',duplicate),run(http,'duplicate',duplicate)])
  assert.deepEqual([first[0].status,second[0].status].sort(),['replayed','saved'])
  const copy=first[0].receipt
  assert.deepEqual(copy,second[0].receipt)
  assert.equal(copy.source_content_id,original.content_id)
  assert.equal(copy.source_revision_id,original.revision_id)
  assert.notEqual(copy.content_id,original.content_id)
  const read=await call('content_open',target(copy))
  assert.equal(read.kind,'page')
  assert.equal(read.parent_revision,null)
  assert.equal(read.head_revision,copy.revision_id)
  assert.equal(read.trashed,false)
  assert.deepEqual(read.document,original.data.document)
  assert.notEqual(read.route,original.data.route)
  assert.equal((await call('content_observation',target(copy))).publication.intended_revision,null)
  assert.equal((await call('content_observation',target(copy))).publication.active_revision,null)
  const newer={...original.data,operation_id:randomUUID(),expected_head:original.revision_id,title:'Updated'}
  await call('draft_save',{draft:newer})
  const [replay,stale]=await run(http,'duplicate',duplicate,item(original))
  assert.deepEqual(replay.receipt,copy)
  assert.equal(replay.status,'replayed')
  assert.equal(stale.status,'head_conflict')
  assert.deepEqual((await http('draft_receipt',{operation_id:duplicate.operation_id})).receipt,copy)

  // Exactly one writer wins against a stale expected head. Scheduling uses
  // Control, yet it must be just as exclusive with a concurrent Trash.
  const race=await make()
  const [move,save]=await Promise.all([run(http,'trash',item(race)),call('draft_save',{
    draft:{...race.data,operation_id:randomUUID(),expected_head:race.revision_id,title:'Concurrent'}
  })])
  assert.ok([['saved','trashed'],['head_conflict','saved']].some(([x,y])=>x===move[0].status&&y===save.status))
  const post=await make()
  const [moved,scheduled]=await Promise.all([run(call,'trash',item(post)),request('schedule_save',argsFor(schedule(post)))])
  if(moved[0].status==='saved')assert.equal(scheduled.status,409)
  else{
    assert.equal(moved[0].status,'scheduled')
    assert.equal(scheduled.status,200)
    await http('schedule_cancel',{...target(post),operation_id:randomUUID(),expected_schedule:(await scheduled.json()).schedule_id})
  }

  const one=await make(),two=await make()
  const go=filters=>page.goto(base+'?view=posts'+selected+filters)
  await go('&lang=en')
  const checkbox=row=>page.locator('.admin-content-table tr').filter({hasText:row.data.title}).getByRole('checkbox')
  await checkbox(one).check()
  await checkbox(two).check()
  const session=await page.context().newCDPSession(page)
  let status
  try{
    session.on('Fetch.requestPaused',async event=>{
      status=event.responseStatusCode
      await session.send('Fetch.failRequest',{requestId:event.requestId,errorReason:'Failed'})
    })
    await session.send('Fetch.enable',{patterns:[{urlPattern:'*action=content-bulk*',requestStage:'Response'}]})
    await button('Move to Trash').click()
    await button('Inspect receipt').first().waitFor()
    assert.equal(status,200)
  }finally{await session.detach()}
  const resultsUI=page.getByRole('region',{name:'Results by item'})
  await resultsUI.getByRole('button',{name:'Inspect receipt'}).first().click()
  await resultsUI.getByText('Moved to Trash.',{exact:true}).waitFor()
  await checkbox(one).waitFor({state:'detached'})
  await resultsUI.getByRole('button',{name:'Retry exact request'}).click()
  await resultsUI.getByText('Moved to Trash.',{exact:true}).nth(1).waitFor()
  assert.equal((await call('content_observation',target(two))).trashed,true)
  await page.locator('select[name=status]').selectOption('trash')
  await resultsUI.waitFor({state:'detached'})
  await checkbox(one).check()
  await button('Restore from Trash').click()
  await page.getByText('Restored as a draft.',{exact:true}).waitFor()
  await checkbox(one).waitFor({state:'detached'})
  await go('&status=trash&lang=fa')
  await checkbox(two).check()
  await button('ساخت نسخهٔ کپی').click()
  await page.getByText(/پیش‌نویس جدید ساخته شد/).waitFor()
  await page.getByRole('link',{name:/ویرایش کپی/}).click()
  await page.getByRole('button',{name:/پیوند یکتای خودکار/}).waitFor()
  assert.equal(await page.locator('#editorial-route').inputValue(),'copy-'+new URL(page.url()).searchParams.get('content'))
  await go('&lang=en')
  console.log('PASS: bulk item receipts, mixed outcomes, lock and publication guards, schedule and draft races, EN/FA panel recovery')
}
