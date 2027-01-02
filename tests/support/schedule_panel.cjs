// SPDX-License-Identifier: MPL-2.0
// Run inside the disposable HTTPS fixture with the signed-in administrator.
const {randomUUID}=require('node:crypto')
const assert=require('node:assert/strict')

module.exports=async function panel({page,base,selected,network,button,admin}){
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  assert.match(base,/^https:\/\/(localhost|127\.0\.0\.1):\d+\/(team|control)$/)
  const go=view=>page.goto(base+'?view='+view+selected)
  const title='Post schedule '+randomUUID().slice(0,8)
  const dialog=page.locator('dialog[open]')
  const click=name=>dialog.getByRole('button',{name,exact:true}).click()
  const time=dialog.locator('input[type=datetime-local]')
  const row=dialog.locator('section').filter({hasText:title})
  const list=()=>button('Scheduled posts').click()
  const api=(op,input)=>admin('schedule/schedule_'+op,input)
  const actionIs=name=>url=>url.searchParams.get('action')===name
  const submit=async(action,trigger,status=200)=>{
    const [response]=await Promise.all([
      page.waitForResponse(r=>actionIs(action)(new URL(r.url()))),trigger()
    ])
    assert.equal(response.status(),status,action)
    return response.json()
  }
  const originalZone=(await api('list',{})).time_zone
  const zone=originalZone==='Asia/Tehran'?'Asia/Tokyo':'Asia/Tehran'
  const changeZone=async value=>{
    await click('Change time zone')
    await dialog.getByRole('combobox',{name:'Site time zone'}).selectOption(value)
    await click('Save')
    await dialog.getByText('Site time zone saved.',{exact:true}).waitFor()
  }
  await go('pages&new=1')
  await page.locator('#titleinput').waitFor()
  assert.equal(await button('Schedule').count(),0)
  const liveSettings=(await admin('publication-review')).previous_settings
  const checkDefaults=async()=>{
    assert.equal(await page.getByLabel('Content language',{exact:true}).inputValue(),liveSettings.language)
    assert.equal(await page.getByLabel('Text direction',{exact:true}).inputValue(),liveSettings.direction)
  }
  await checkDefaults()
  await go('posts')
  await list()
  await changeZone(zone)
  await click('Close')
  await go('posts&new=1')
  await page.locator('#titleinput').fill(title)
  await checkDefaults()
  const editor=page.getByRole('textbox',{name:'Content',exact:true})
  await editor.fill('نوشتهٔ زمان‌بندی‌شده')
  await require('./typography.cjs')(page,'.editorial-document p',true)
  await button('Schedule').click()
  await time.fill('2001-02-03T14:15')
  const draft=await submit('content-save',()=>click('Save draft and schedule'))
  await dialog.getByRole('alert').filter({hasText:'Choose a future date'}).waitFor()
  await dialog.getByText('Draft saved. The schedule was not changed.',{exact:true}).waitFor()
  const {revision_id,content_id}=draft.receipt
  await page.waitForURL(url=>url.searchParams.get('content')===content_id&&!url.searchParams.has('new'))
  assert.equal(await time.inputValue(),'2001-02-03T14:15')
  const firstTime=(new Date().getUTCFullYear()+1)+'-02-03T14:15'
  await time.fill(firstTime)
  const first=await submit('schedule/schedule_save',()=>click('Schedule post'))
  assert.equal(first.content_id,content_id)
  assert.equal(first.revision_id,revision_id)
  assert.equal(first.time_zone,zone)
  assert.equal(first.local_time,firstTime)
  const utc=zone==='Asia/Tehran'?'10:45':'05:15'
  assert.equal(new Date(first.publish_at).toISOString(),firstTime.split('T')[0]+'T'+utc+':00.000Z')
  await dialog.getByText(new RegExp(utc+' UTC')).waitFor()
  await click('Close')
  await page.reload()
  assert.equal(await page.locator('#titleinput').inputValue(),title)
  await go('overview')
  const recent=page.locator('.admin-recent-table tr').filter({hasText:title})
  await recent.getByText('Scheduled',{exact:true}).waitFor()
  const overviewTime=await recent.locator('time[datetime]').filter({hasText:zone}).innerText()
  await go('posts&search='+encodeURIComponent(title)+'&status=draft')
  const scheduledRow=page.locator('.admin-content-table tr').filter({hasText:title})
  await scheduledRow.getByText('Scheduled',{exact:true}).waitFor()
  assert.equal(await scheduledRow.getByText(zone,{exact:false}).innerText(),overviewTime)
  await scheduledRow.getByRole('checkbox').check()
  await page.getByText(/Cancel the schedule before moving/).waitFor()
  await scheduledRow.getByRole('checkbox').uncheck()
  await scheduledRow.getByRole('link',{name:title,exact:true}).click()
  await page.getByRole('link',{name:'Back to content',exact:true}).click()
  await scheduledRow.getByText('Scheduled',{exact:true}).waitFor()
  assert.equal(await page.locator('input[name=search]').inputValue(),title)
  assert.equal(await page.locator('select[name=status]').inputValue(),'draft')
  await button('Calendar').click()
  await page.locator('input[type=month]').fill(firstTime.slice(0,7))
  const entry=page.locator('a').filter({hasText:title}).filter({has:page.locator('time')}).first()
  await entry.waitFor()
  assert.equal(new URL(await entry.getAttribute('href')).searchParams.get('search'),title)
  assert.ok((await api('list',{month:firstTime.slice(0,7)})).items.some(r=>r.schedule_id===first.schedule_id))
  assert.ok(!(await api('list',{month:firstTime.slice(0,4)+'-03'})).items.some(r=>r.schedule_id===first.schedule_id))
  await button('Calendar').click()
  await list()
  assert.equal(new URL(await row.getByRole('link',{name:title,exact:true}).getAttribute('href')).searchParams.get('status'),'draft')
  const calendarRow=async()=>{
    const result=await admin('schedule/calendar',{month:firstTime.slice(0,7)})
    return result.items.find(item=>item.schedule_id===first.schedule_id)
  }
  assert.equal((await calendarRow()).calendar_time,firstTime)
  await changeZone('UTC')
  const projected=await calendarRow()
  assert.equal(projected.calendar_time,firstTime.slice(0,11)+utc)
  assert.equal(projected.publish_at,first.publish_at)
  const original=(await api('list',{schedule_id:first.schedule_id})).items[0]
  assert.equal(original.local_time,firstTime)
  assert.ok(!Object.hasOwn(original,'calendar_time'))
  await row.getByText(new RegExp(utc+' · UTC')).waitFor()
  await row.getByText(/Originally scheduled for/).waitFor()
  await changeZone(zone)
  await row.getByRole('button',{name:'Reschedule'}).click()
  assert.equal(await time.inputValue(),firstTime)
  await time.fill(firstTime.slice(0,-5)+'16:00')
  const second=await submit('schedule/schedule_save',()=>click('Reschedule'))
  assert.notEqual(second.schedule_id,first.schedule_id)
  assert.equal(second.revision_id,revision_id)
  await click('Scheduled posts')
  await row.getByText(/16:00/).first().waitFor()
  // A calendar is site-wide even when no post matches the current filter.
  await click('Close')
  await go('posts&search='+randomUUID())
  await button('Calendar').click()
  await page.locator('input[type=month]').fill(firstTime.slice(0,7))
  await entry.waitFor()
  await list()
  await row.getByText(/16:00/).first().waitFor()
  // Another client changes the exact schedule the panel is displaying.
  const latest=await api('save',{content_id,revision_id,operation_id:randomUUID(),expected_schedule:second.schedule_id,
    time_zone:zone,local_time:firstTime})
  await submit('schedule/schedule_cancel',()=>row.getByRole('button',{name:'Cancel schedule'}).click(),409)
  await dialog.getByRole('alert').waitFor()
  await click('Refresh schedule')
  const cancel=await submit('schedule/schedule_cancel',()=>row.getByRole('button',{name:'Cancel schedule'}).click())
  assert.equal(cancel.schedule_id,latest.schedule_id)
  assert.equal(cancel.state,'cancelled')
  await click('Scheduled posts')
  const calendar=page.locator('section').filter({has:page.locator('input[type=month]')}).last()
  await calendar.getByText('No posts scheduled this month.',{exact:true}).waitFor()
  await changeZone(originalZone)
  await click('Close')
  await calendar.getByText(originalZone,{exact:true}).waitFor()
  await page.getByText('No posts scheduled this month.',{exact:true}).waitFor()
  assert.equal(await entry.count(),0)
  await go('overview')
  await recent.waitFor()
  assert.equal(await recent.getByText('Scheduled',{exact:true}).count(),0)

  await go('posts&content='+content_id)
  await page.getByLabel('Summary',{exact:true}).fill('Saved before lost response')
  await button('Schedule').click()
  await time.fill(firstTime)
  // Lose the response after the server has committed. Retry the identical
  // operation against the real receipt, including the original precondition.
  const save=actionIs('schedule/schedule_save')
  const send=async label=>{
    const [request]=await Promise.all([
      page.waitForRequest(r=>save(new URL(r.url()))),click(label)
    ])
    return JSON.parse(request.postDataJSON().draft_json)
  }
  const session=await page.context().newCDPSession(page)
  let lost,ack
  try{
    session.on('Fetch.requestPaused',async event=>{
      ack=event.responseStatusCode
      await session.send('Fetch.failRequest',{requestId:event.requestId,errorReason:'Failed'})
    })
    await session.send('Fetch.enable',{patterns:[{urlPattern:'*action=*schedule_save*',requestStage:'Response'}]})
    lost=await send('Save draft and schedule')
    await dialog.getByRole('button',{name:'Retry exact request'}).waitFor()
    assert.equal(ack,200)
  }finally{await session.detach()}
  const deny=route=>route.fulfill({status:403,body:''})
  for(const blocked of [save,actionIs('workspace-session')]){
    await page.route(blocked,deny)
    try{
      const rejected=page.waitForResponse(r=>blocked(new URL(r.url()))&&r.status()===403)
      if(blocked===save)assert.deepEqual(await send('Retry exact request'),lost)
      else await click('Retry exact request')
      await rejected
      await dialog.getByRole('alert').filter({hasText:'permission'}).waitFor()
      await dialog.getByText(/result could not be confirmed/).waitFor()
      assert.equal(await dialog.getByText(/schedule was not changed/).count(),0)
    }finally{await page.unroute(blocked,deny)}
  }
  assert.deepEqual(await send('Retry exact request'),lost)
  await dialog.getByText('Scheduled',{exact:true}).waitFor()
  const pending=(await api('list',{content_id})).items
  assert.equal(pending.length,1)
  assert.equal(pending[0].revision_id,lost.revision_id)
  assert.equal(pending[0].time_zone,originalZone)
  await click('Close')
  await go('posts&lang=fa')
  await button('نوشته‌های زمان‌بندی‌شده').click()
  await row.getByRole('button',{name:'تغییر زمان انتشار'}).waitFor()
  assert.equal(await dialog.evaluate(el=>getComputedStyle(el).direction),'rtl')
  await page.keyboard.press('Escape')
  await go('posts&lang=en')
  await list()
  const now=await submit('schedule/schedule_publish_now',()=>row.getByRole('button',{name:'Publish now'}).click())
  assert.equal(now.state,'confirmed')
  assert.equal(now.revision_id,lost.revision_id)
  assert.match(now.public_url,/^https?:\/\//)
  assert.equal(await dialog.getByRole('link',{name:now.public_url}).getAttribute('href'),now.public_url)
  await click('Close')
  assert.deepEqual((await api('list',{content_id})).items,[])
  await go('posts&content='+content_id)
  await page.getByLabel('Summary',{exact:true}).fill('Updated directly')
  const update=await submit('publication-apply',()=>button('Update').click())
  assert.equal(update.public_url,now.public_url)
  await page.getByRole('link',{name:update.public_url,exact:true}).waitFor()
  // Exercise the same save entry via a second content kind and an owned route.
  await go('pages&new=1')
  const originalViewport=page.viewportSize()
  await page.setViewportSize({width:390,height:844})
  const heading='راهنمای خواننده'
  await page.locator('#titleinput').fill(heading)
  await page.getByRole('textbox',{name:'Content',exact:true}).fill('نمونه')
  assert.equal(await button('Save draft').isEnabled(),false)
  await page.locator('.admin-editor-details > summary').click()
  await page.getByRole('button',{name:/Enter a permalink/}).click()
  const path=page.locator('#editorial-route')
  assert.ok(await path.evaluate(el=>document.activeElement===el))
  await path.fill(new URL(now.public_url).pathname.split('/').pop())
  const sent=page.waitForRequest(r=>actionIs('publication-apply')(new URL(r.url())))
  const conflict=await submit('publication-apply',()=>button('Publish').click())
  assert.equal(conflict.state,'not_started')
  assert.equal(conflict.rejection,'route_already_owned')
  const rejectedPlan=JSON.parse((await sent).postDataJSON().draft_json)
  assert.deepEqual(await admin('publication-apply',rejectedPlan),conflict)
  await page.getByRole('alert').filter({hasText:'a public address is already reserved'}).waitFor()
  const canonical=page.url()
  assert.ok(new URL(canonical).searchParams.get('content'))
  assert.ok(!new URL(canonical).searchParams.has('new'))
  // Publication can also be opened with the unsettled direct operation.
  await go('publication')
  await page.evaluate(exact=>{
    const data=document.querySelector('script[type="application/json"]')?.textContent||document.querySelector('#app').dataset.page
    const ctx=JSON.parse(data).props.editorial_context
    sessionStorage.setItem(JSON.stringify(['achrix.publication',ctx.site,ctx.actor_key]),JSON.stringify(exact))
  },rejectedPlan)
  await page.reload()
  await button('Retry exact request').click()
  const warning=page.getByText(/a public address is already reserved/).first()
  await warning.waitFor()
  const previous=await admin('publication-review')
  const select=async(rev,review)=>admin('publication-select',{
    content_id:rejectedPlan.direct.content_id,revision_id:rev,
    expected_intent:review.intent_version,expected_generation:review.active_generation
  })
  await select(rejectedPlan.direct.revision_id,previous)
  await go('publication')
  await page.locator('.admin-publication-status .admin-primary').click()
  const refused=await submit('publication-apply',()=>dialog.locator('.admin-primary').click(),409)
  assert.equal(refused.message,'publication_route_already_owned')
  await warning.waitFor()
  const unchanged=await admin('publication-review')
  assert.equal(unchanged.active_generation,previous.active_generation)
  // Lose the batch refusal after the server processed it. Only an
  // acknowledged receipt can settle an earlier unknown outcome.
  await page.reload()
  await page.locator('.admin-publication-status .admin-primary').click()
  const apply=actionIs('publication-apply')
  let batch,refusal
  const lose=async route=>{
    batch=route.request().postDataJSON().draft_json
    refusal=(await route.fetch()).status()
    await route.abort()
  }
  await page.route(apply,lose)
  const retry=button('Retry exact request')
  try{
    await dialog.locator('.admin-primary').click()
    await page.getByText(/Publication state is unresolved/).first().waitFor()
    assert.equal(refusal,409)
    assert.ok(await retry.isEnabled())
  }finally{await page.unroute(apply,lose)}
  const replay=async status=>{
    const sent=page.waitForRequest(r=>apply(new URL(r.url())))
    const reply=await submit('publication-apply',()=>retry.click(),status)
    assert.equal((await sent).postDataJSON().draft_json,batch)
    return reply
  }
  for(const status of [403,409]){
    const reject=route=>route.fulfill({status,json:{message:'unrelated'}})
    await page.route(apply,reject)
    try{await replay(status)}finally{await page.unroute(apply,reject)}
    await page.getByText(/Publication state is unresolved/).first().waitFor()
    assert.equal(await warning.count(),0)
  }
  assert.equal((await replay(409)).message,'publication_route_already_owned')
  await page.getByText(/original publication result is still unconfirmed/).waitFor()
  await warning.waitFor()
  assert.equal((await admin('publication-review')).active_generation,previous.active_generation)
  await select(null,unchanged)
  assert.equal((await replay(200)).state,'not_started')
  await retry.waitFor({state:'detached'})
  await page.goto(canonical)
  await path.fill('راهنما')
  await page.locator('#titleinput').evaluate(el=>{window.savedTitleInput=el})
  for(const lang of ['fa','en']){
    await page.locator('#interface-language').selectOption(lang)
    await page.waitForFunction(value=>document.documentElement.lang===value,lang)
    assert.ok(await page.locator('#titleinput').evaluate(el=>window.savedTitleInput===el))
    assert.equal(await path.inputValue(),'راهنما')
  }
  await submit('content-save',()=>button('Save draft').click())
  await page.getByText('Draft revision saved.',{exact:true}).waitFor()
  await page.reload()
  assert.equal(await path.inputValue(),'راهنما')
  assert.equal(await page.locator('#titleinput').inputValue(),heading)
  if(originalViewport)await page.setViewportSize(originalViewport)
  console.log('PASS: '+(network?'Control':'Direct')+' panel time zones, exact scheduling, stale changes, retry, cancel, publish now, public URLs and Persian list')
}
