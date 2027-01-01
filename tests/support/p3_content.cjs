// SPDX-License-Identifier: MPL-2.0
// Run only from connections_browser.cjs against its disposable HTTPS fixture.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

module.exports=async({call,http,request,argsFor,draft,source,admin,sql,revision})=>{
  const target={content_id:randomUUID()}
  const copy={...draft,...target,operation_id:randomUUID(),route:'/batch-'+randomUUID(),
    document:{type:'doc',content:[...draft.document.content,
      {type:'mediaReference',attrs:{mediaId:source.media_id,sourceRevision:source.source_id,alt:'pixel'}}]}}
  const first=(await call('draft_save',{draft:copy})).receipt
  const exact={...target,revision_id:first.revision_id}
  const edit={...copy,expected_head:first.revision_id,operation_id:randomUUID(),document:{type:'doc',content:[{type:'paragraph'}]}}
  const second=(await http('draft_save',{draft:edit})).receipt
  const page=await call('content_history',{...target,size:1})
  assert.equal(page.items[0].id,second.revision_id)
  assert.equal(page.next,second.revision_id)
  const older=await http('content_history',{...target,size:1,after:page.next})
  assert.equal(older.items[0].id,first.revision_id)
  assert.equal(older.next,null)
  const preview=await call('content_preview',exact)
  assert.deepEqual(preview,await http('content_preview',exact))
  assert.match(preview.html,/نمونه/)
  assert.equal(preview.checks.h1_count,1)
  assert.equal(preview.checks.images_without_alt,0)
  const header=preview.html.split('</header>')[0].replaceAll('&#x2f;','/')
  for (const attr of ['href','action']) assert.ok(header.includes(attr+'="'+process.env.PUBLIC_URL+'/"'))
  const [url]=Object.keys(preview.images)
  assert.ok(preview.html.includes(url))
  assert.deepEqual(preview.images[url],source)
  const image=await http('revision_image',{...exact,...preview.images[url]})
  assert.equal(image.mime,'image/png')
  assert.ok(image.base64)
  assert.equal((await request('revision_image',argsFor({...target,revision_id:second.revision_id,...source}))).status,404)
  const defaults=await call('draft_defaults',{})
  assert.deepEqual(defaults,await http('draft_defaults',{}))
  assert.equal(defaults.schema_version,draft.schema_version)
  assert.equal(defaults.document.type,'doc')
  assert.deepEqual(await call('page_templates',{}),await http('page_templates',{}))

  const lock={...target,lock_id:randomUUID(),acquire:true}
  assert.equal((await call('content_lock',lock)).status,'acquired')
  assert.equal((await call('content_lock',lock)).status,'unchanged')
  assert.equal((await http('content_observation',target)).edit_lock.id,lock.lock_id)
  const restore={...exact,operation_id:randomUUID(),expected_head:second.revision_id}
  assert.equal((await http('content_restore',restore)).status,'locked')
  assert.equal((await http('content_lock',{...lock,acquire:false})).status,'released')
  const next={...lock,lock_id:randomUUID()}
  assert.equal((await http('content_lock',next)).status,'acquired')
  assert.equal((await call('content_lock',{...lock,acquire:false})).status,'conflict')
  assert.equal((await http('content_lock',{...next,acquire:false})).status,'released')
  const restored=await http('content_restore',restore)
  assert.equal(restored.status,'saved')
  assert.equal((await http('content_restore',restore)).status,'replayed')
  assert.equal((await call('content_restore',restore)).status,'head_conflict')
  assert.deepEqual((await call('content_open',target)).document,copy.document)
  assert.equal((await call('content_observation',target)).publication.active_revision,null)

  const sibling={...draft,kind:'page',content_id:randomUUID(),operation_id:randomUUID(),route:'/batch-page-'+randomUUID()+'/آزمون'}
  const savedPage=(await http('draft_save',{draft:sibling})).receipt
  const pageChoice={content_id:sibling.content_id,revision_id:savedPage.revision_id}
  const view=await http('public_settings_view',{})
  const logo={mediaId:source.media_id,sourceRevision:source.source_id}
  const navigation=[{name:'مجله',placement:'header',links:[{label:'خانه',href:'/',children:[
    {label:'نمونه',href:draft.route,children:[]},
    {label:'صفحه',href:'.'+sibling.route+'?x=1#heading',children:[]},
    {label:'مطلب',href:copy.route,children:[]}]}]},{name:'پایین',placement:'footer',links:[]}]
  const settings={revision_id:randomUUID(),expected_head:view.head_revision,
    settings:{...view.settings,language:defaults.language==='fa'?'en':'fa',direction:defaults.direction==='rtl'?'ltr':'rtl',title:'Batch '+randomUUID(),logo,favicon:logo,navigation}}
  const mismatch={...settings,revision_id:randomUUID(),settings:{...settings.settings,logo:{...logo,mediaId:randomUUID()}}}
  assert.equal((await request('public_settings_save',argsFor(mismatch))).status,404)
  assert.equal((await call('public_settings_save',settings)).status,'saved')
  assert.equal((await call('public_settings_save',settings)).status,'replayed')
  const saved=(await http('public_settings_view',{revision_id:settings.revision_id})).settings
  assert.equal(saved.title,settings.settings.title)
  assert.deepEqual(saved.navigation,navigation)
  assert.deepEqual(saved.logo,logo)
  assert.deepEqual(saved.favicon,logo)
  const review=()=>call('publication_review',target)
  const preconditions=r=>({expected_intent:r.intent_version,expected_generation:r.active_generation})
  const batch=r=>({...preconditions(r),expected_dependencies:r.dependency_digest,operation_id:randomUUID()})
  const before=await review()
  for(const op of ['public_settings_select','theme_select','publication_select']){
    const missing={...preconditions(before),...(op==='publication_select'?target:{})}
    assert.equal((await request(op,argsFor(missing))).status,400,op+' must require an explicit choice')
  }
  const stale=batch(before)
  const choice={...target,revision_id:restored.receipt.revision_id,...preconditions(before)}
  const invalidAdditional=extra=>request('publication_select',argsFor({...choice,additional:[extra]}))
  assert.equal((await invalidAdditional({content_id:sibling.content_id})).status,400)
  assert.equal((await invalidAdditional({...target,revision_id:null})).status,422)
  // This nonexistent UUID sorts after the valid first item. The transaction
  // must undo the earlier selection and preserve the observed intent.
  assert.equal((await invalidAdditional({content_id:'ffffffff-ffff-ffff-ffff-ffffffffffff',revision_id:null})).status,404)
  assert.deepEqual(await review(),before)
  const selected=await http('publication_select',{...choice,additional:[pageChoice]})
  assert.equal(BigInt(selected.intent_version),BigInt(before.intent_version)+1n)
  assert.equal(selected.intent_version,(await review()).intent_version)
  assert.equal((await request('publication_select',argsFor(choice))).status,409)
  assert.equal((await call('publication_apply',stale)).state,'not_started')
  await call('public_settings_select',{revision_id:settings.revision_id,...preconditions(await review())})
  await http('theme_select',{revision_id:revision,...preconditions(await review())})
  const current=await review()
  const check=(review,href)=>review.menu_checks.find(m=>m.href===href)?.status
  const limited=await call('publication_review',{size:1})
  assert.ok(limited.pending.next)
  for(const href of [copy.route,'.'+sibling.route+'?x=1#heading']){
    assert.equal(check(limited,href),'pending')
  }
  assert.equal(current.focused_content.intended_revision,restored.receipt.revision_id)
  assert.equal(current.intended_settings,settings.revision_id)
  assert.deepEqual(await http('draft_defaults',{}),defaults)
  assert.equal(current.intended_theme,revision)
  assert.deepEqual(await http('publication_review',{}),await admin('publication-review'))
  const selectedPreview=await call('theme_preview',{collection_path:'/',allow_external:false})
  assert.equal(selectedPreview.mode,'selected_collections')
  assert.equal(selectedPreview.checks.h1_count,1)
  const pendingResult=await fetch(selectedPreview.url)
  assert.equal(pendingResult.status,200)
  assert.match(pendingResult.headers.get('cache-control'),/no-store/)
  assert.ok((await pendingResult.text()).includes(copy.route))
  const apply=batch(current)
  assert.equal((await request('publication_apply',argsFor({...apply,direct:exact}))).status,400)

  // Interrupt acknowledgement after selection, then recover using only the
  // exact operation returned to this client, never another channel's receipt.
  sql(`CREATE FUNCTION fixture_stop_batch() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN RAISE EXCEPTION 'fixture acknowledgement interrupted'; END $$;
    CREATE TRIGGER fixture_stop_batch BEFORE UPDATE OF active_generation ON publication_state
    FOR EACH ROW EXECUTE FUNCTION fixture_stop_batch()`)
  try{
    assert.equal((await request('publication_apply',argsFor(apply))).status,500)
  }finally{
    sql('DROP TRIGGER fixture_stop_batch ON publication_state; DROP FUNCTION fixture_stop_batch()')
  }
  const lookup={operation_id:apply.operation_id}
  const prepared=(await http('publication_receipt',lookup)).receipt
  assert.equal(prepared.state,'prepared')
  assert.deepEqual(prepared.batch_items,[])
  assert.equal((await call('publication_receipt',lookup)).receipt,null)
  assert.equal((await http('content_publish_receipt',lookup)).receipt,null)
  assert.equal((await review()).resume_operation,null)
  const {resume_operation}=await http('publication_review',{})
  assert.deepEqual(resume_operation,apply)
  const recovered=await http('publication_apply',resume_operation)
  assert.equal(recovered.state,'confirmed')
  assert.equal((await fetch(selectedPreview.url)).status,410)
  assert.equal(recovered.public_url,null)
  for(const [input,id] of [[copy,restored.receipt.revision_id],[sibling,pageChoice.revision_id]]){
    const item=recovered.batch_items.find(row=>row.content_id===input.content_id)
    assert.deepEqual(item,{content_id:input.content_id,revision_id:id,public_url:new URL(input.route,process.env.PUBLIC_URL).href})
  }
  assert.equal(recovered.generation,prepared.generation)
  for(const read of [http,call]){
    assert.deepEqual(await read('draft_defaults',{}),{...defaults,language:settings.settings.language,direction:settings.settings.direction})
  }
  assert.deepEqual((await http('publication_receipt',lookup)).receipt,recovered)
  const active=await review()
  assert.equal(active.active_settings,settings.revision_id)
  assert.equal(active.active_theme,revision)
  assert.equal(active.focused_content.active_revision,restored.receipt.revision_id)
  assert.equal(active.pending_count,0)
  assert.equal(check(active,copy.route),'published')
  await call('publication_select',{...target,revision_id:null,additional:[{content_id:sibling.content_id,revision_id:null}],...preconditions(active)})
  const withdrawal=await review()
  assert.equal(withdrawal.focused_content.intended_revision,null)
  assert.equal(check(withdrawal,copy.route),'withdrawing')
  const removed=await call('publication_apply',batch(withdrawal))
  assert.equal(removed.state,'confirmed')
  assert.equal(removed.batch_items.length,2)
  assert.ok(removed.batch_items.every(item=>item.revision_id===null&&item.public_url===null))
  assert.equal(check(await review(),copy.route),'missing')
  assert.equal((await admin('content-observation&content='+target.content_id)).publication.active_revision,null)
  assert.deepEqual((await review()).previous_settings.logo,logo)
  assert.deepEqual(await http('publication_apply',apply),recovered)
  assert.equal((await call('content_observation',target)).publication.active_revision,null)
  console.log('PASS: exact history, private images, edit locks, restore, batch review, recovery and withdrawal')
}
