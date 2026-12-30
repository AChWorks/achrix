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
  await go('posts')
  await list()
  await changeZone(zone)
  await click('Close')
  await go('posts&new=1')
  await page.locator('#titleinput').fill(title)
  await page.getByRole('textbox',{name:'Content',exact:true}).fill('نوشتهٔ زمان‌بندی‌شده')
  await button('Schedule').click()
  await time.fill('2001-02-03T14:15')
  const draft=await submit('content-save',()=>click('Save draft and schedule'))
  await dialog.getByRole('alert').filter({hasText:'Choose a future date'}).waitFor()
  const {revision_id,content_id}=draft.receipt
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
  await go('posts')
  await button('Calendar').click()
  await page.locator('input[type=month]').fill(firstTime.slice(0,7))
  await page.locator('a').filter({hasText:title}).filter({has:page.locator('time')}).first().waitFor()
  assert.ok((await api('list',{month:firstTime.slice(0,7)})).items.some(r=>r.schedule_id===first.schedule_id))
  assert.ok(!(await api('list',{month:firstTime.slice(0,4)+'-03'})).items.some(r=>r.schedule_id===first.schedule_id))
  await button('Calendar').click()
  await list()
  await row.getByRole('button',{name:'Reschedule'}).click()
  assert.equal(await time.inputValue(),firstTime)
  await time.fill(firstTime.slice(0,-5)+'16:00')
  const second=await submit('schedule/schedule_save',()=>click('Reschedule'))
  assert.notEqual(second.schedule_id,first.schedule_id)
  assert.equal(second.revision_id,revision_id)
  await click('Scheduled posts')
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
  await changeZone(originalZone)
  await click('Close')

  await go('posts&content='+content_id)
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
    lost=await send('Schedule post')
    await dialog.getByRole('button',{name:'Retry exact request'}).waitFor()
    assert.equal(ack,200)
  }finally{await session.detach()}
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
  assert.equal(now.revision_id,revision_id)
  assert.match(now.public_url,/^https?:\/\//)
  assert.equal(await dialog.getByRole('link',{name:now.public_url}).getAttribute('href'),now.public_url)
  await click('Close')
  assert.deepEqual((await api('list',{content_id})).items,[])
  await go('posts&content='+content_id)
  await page.getByLabel('Summary',{exact:true}).fill('Updated directly')
  const update=await submit('publication-apply',()=>button('Update').click())
  assert.equal(update.public_url,now.public_url)
  await page.getByRole('link',{name:update.public_url,exact:true}).waitFor()
  console.log('PASS: '+(network?'Control':'Direct')+' panel time zones, exact scheduling, stale changes, retry, cancel, publish now, public URLs and Persian list')
}
