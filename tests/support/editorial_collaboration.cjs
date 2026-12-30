// SPDX-License-Identifier: MPL-2.0
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

module.exports=async({call,http,draft,admin,request,argsFor,page,base,selected,button})=>{
  const id=randomUUID()
  const target={content_id:id}
  const original={...draft,...target,operation_id:randomUUID(),route:'/note-'+id,
    title:'Notes '+id,document:{type:'doc',content:[
      {type:'paragraph',content:[{type:'text',text:'كتاب‌هاي فارسی '},
        {type:'text',text:'Key',marks:[{type:'bold'}]},{type:'text',text:'Stone_7%'}]}
    ]}}
  const first=(await call('draft_save',{draft:original})).receipt
  const search=async(transport,search)=>(await transport('content_list',{kind:'post',search})).items.some(item=>item.id===id)
  assert.ok(await search(http,original.title))
  assert.ok(await search(call,original.route))
  const hits=await Promise.all([search(call,'کتاب‌های فارسی'),search(http,'keystone_7%'),search(call,'KeyStoneX7%'),search(http,'bold')])
  const edits=['MCP','HTTP'].map(title=>({...original,title,expected_head:first.revision_id,operation_id:randomUUID(),document:{type:'doc',content:[{type:'paragraph'}]}}))
  const writers=[call,http]
  const results=await Promise.all(writers.map((send,i)=>send('draft_save',{draft:edits[i]})))
  assert.deepEqual(results.map(x=>x.status).sort(),['head_conflict','saved'])
  const winner=results.findIndex(x=>x.status==='saved')
  assert.deepEqual((await writers[winner]('draft_receipt',{operation_id:edits[winner].operation_id})).receipt,results[winner].receipt)
  assert.equal((await writers[winner]('draft_save',{draft:edits[winner]})).status,'replayed')
  assert.equal((await http('content_open',target)).title,edits[winner].title)
  assert.equal((await call('content_history',target)).items.length,2)
  assert.equal(await search(http,'keystone_7%'),false)
  console.log('PASS: concurrent client saves commit once and replay the winning receipt')
  assert.deepEqual(hits,[true,true,false,false])
  const live=await call('content_open',target)
  const panel={...original,title:'Panel',expected_head:live.revision_id,operation_id:randomUUID()}
  const peer={...panel,title:'Delegated'}
  const writes=await Promise.all([admin('content-save',panel),http('draft_save',{draft:peer})])
  assert.deepEqual(writes.map(x=>x.status).sort(),['head_conflict','saved'])
  const receipt=await admin('content-receipt&op='+panel.operation_id)
  assert.deepEqual(receipt,writes[0].receipt??null)
  assert.deepEqual((await http('draft_receipt',{operation_id:panel.operation_id})).receipt,writes[1].receipt??null)
  const head=writes.find(x=>x.status==='saved').receipt.revision_id
  const draftCopy={...panel,title:'',route:'',expected_head:head,operation_id:''}
  const save={id:randomUUID(),snapshot:{draft:draftCopy,route_edited:true}}
  const filter={kind:'post',...target}
  assert.equal((await call('draft_recovery_save',save)).id,save.id)
  assert.equal((await call('draft_recovery_save',save)).id,save.id)
  assert.equal((await call('draft_recoveries',filter)).items[0].id,save.id)
  assert.deepEqual((await http('draft_recoveries',filter)).items,[])
  assert.deepEqual((await admin('recovery-list',filter)).items,[])
  assert.equal((await request('draft_recovery_open',argsFor({id:save.id}))).status,404)
  const next={...save,id:randomUUID(),previous_id:save.id}
  await call('draft_recovery_save',next)
  await call('draft_recovery_discard',{id:save.id})
  assert.deepEqual((await call('draft_recovery_open',{id:next.id})).draft.document,draftCopy.document)
  await call('draft_recovery_discard',{id:next.id})
  assert.equal((await call('content_history',target)).items.length,3)
  assert.deepEqual((await call('draft_recoveries',filter)).items,[])
  const keep={block_id:randomUUID(),revision_id:randomUUID(),source_revision:head,...target,index:0,label:'Excerpt'}
  const block=await http('block_save',keep)
  assert.deepEqual(await http('block_save',keep),block)
  assert.deepEqual((await call('block_list',{block_id:keep.block_id})).items,[block])
  const linked={type:'sharedBlock',attrs:{blockId:block.block_id,revisionId:block.revision_id},content:block.snapshot}
  const patch={...target,index:1,remove:0,insert:[linked],operation_id:randomUUID(),expected_head:head}
  const patched=await call('content_patch',patch)
  assert.equal(patched.status,'saved')
  assert.equal((await call('content_patch',patch)).status,'replayed')
  assert.equal((await http('content_patch',patch)).status,'head_conflict')
  assert.equal((await call('draft_receipt',{operation_id:patch.operation_id})).receipt.action,'block_patch')
  assert.equal((await http('content_list',{kind:'post',block_id:block.block_id})).items[0].id,id)
  const compare={...target,left_revision:head,right_revision:patched.receipt.revision_id}
  assert.deepEqual((await http('content_compare',compare)).changes,[{index:1,left:null,right:linked}])
  assert.equal((await request('content_patch',argsFor({...patch,index:2,remove:1,expected_head:compare.right_revision}))).status,422)
  const forged={...linked,content:[{type:'paragraph'}]}
  assert.equal((await request('content_patch',argsFor({...patch,insert:[forged],expected_head:compare.right_revision}))).status,422)
  const hits2=await call('content_suggest',{query:'KeyStone_7%'})
  assert.ok(hits2.items.some(row=>row.id===id&&row.active_route===null))
  const newBlock=await http('block_save',{...keep,source_revision:live.revision_id,expected_revision:keep.revision_id,revision_id:randomUUID()})
  assert.notDeepEqual(newBlock.snapshot,block.snapshot)
  assert.deepEqual((await call('content_open',target)).document.content[1],linked)
  assert.equal((await call('content_observation',target)).publication.active_revision,null)
  console.log('PASS: writer-scoped snapshots, draft-only linked blocks, compare, patch replay, body search and stale-head rejection')
  const url=base+'?view=posts'+selected+'&content='+id+'&lang=en'
  const go=()=>page.goto(url)
  const title=page.locator('#titleinput')
  const savedCopy=page.getByText('Private recovery copy saved',{exact:true})
  const newTitle='Recovered '+randomUUID()
  await go()
  await title.fill(newTitle)
  await savedCopy.waitFor()
  assert.equal((await http('content_open',target)).revision_id,compare.right_revision)
  const second=await page.context().newPage()
  second.setDefaultTimeout(10000)
  const leave=dialog=>dialog.accept()
  second.on('dialog',leave)
  page.on('dialog',leave)
  try{
    await second.goto(url)
    await second.getByRole('button',{name:'Recover',exact:true}).click()
    await second.getByText('Private recovery copy saved',{exact:true}).waitFor()
    assert.equal(await second.locator('#titleinput').inputValue(),newTitle)
    await title.fill('Parallel '+newTitle)
    await savedCopy.waitFor()
    assert.equal((await admin('recovery-list',filter)).items.length,2)
    await second.close()
    const competitor=await call('draft_save',{draft:{...original,expected_head:compare.right_revision,operation_id:randomUUID(),title:'Newer'}})
    assert.equal(competitor.status,'saved')
    await go()
    await button('Recover').first().click()
    await page.getByText('Changed blocks',{exact:false}).first().waitFor()
    assert.match(await title.inputValue(),/Recovered/)
    assert.equal((await http('content_open',target)).title,'Newer')
    await go()
    for(const row of (await admin('recovery-list',filter)).items)await admin('recovery-discard',{id:row.id})
    await go()
    await page.context().setOffline(true)
    await title.fill('Disconnected')
    await page.getByText(/Recovery copy not confirmed/).waitFor()
    await page.context().setOffline(false)
    await savedCopy.waitFor()
    await button('Save draft').click()
    await page.getByText('Draft revision saved.',{exact:true}).waitFor()
    for(let i=0;i<30&&(await admin('recovery-list',filter)).items.length;i++)await page.waitForTimeout(100)
    assert.deepEqual((await admin('recovery-list',filter)).items,[])
    assert.equal((await http('content_open',target)).title,'Disconnected')
  }finally{
    await page.context().setOffline(false)
    page.off('dialog',leave)
    if(!second.isClosed())await second.close()
  }
  console.log('PASS: concurrent tabs fork safely, recover conflicts, reconnect and clear only the saved copy')
}
