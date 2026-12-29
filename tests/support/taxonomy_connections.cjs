// SPDX-License-Identifier: MPL-2.0
// Uses the real public OAuth client, site/Control binding and SDK from connections_browser.
const {randomUUID:uuid}=require('node:crypto')
const assert=require('node:assert/strict')

module.exports=async function exercise({call,http,request,argsFor,network,draft,source,admin}){
  const suffix=network?'network':'site'
  const make=(kind,name,slug,fields={})=>({kind,name:name+' '+suffix,slug:slug+'-'+suffix,
    operation_id:uuid(),term_id:uuid(),expected_head:null,...fields})
  const parent=make('category','علم','science')
  const [a,b]=await Promise.all([http('taxonomy_save',parent),http('taxonomy_save',parent)])
  assert.deepEqual(a,b)
  const lookup={operation_id:a.operation_id}
  assert.deepEqual((await http('taxonomy_receipt',lookup)).receipt,a)
  assert.equal((await call('taxonomy_receipt',lookup)).receipt,null)
  const reject=async(name,input,status)=>{
    const response=await request(name,argsFor(input))
    assert.equal(response.status,status,name)
  }
  await reject('taxonomy_save',{...parent,name:'conflict'},409)
  await reject('taxonomy_save',make('category','collision','science'),409)
  const child=make('category','هوش مصنوعی','science/ai',{aliases:['AI '+suffix],parent_id:a.term_id,
    image_id:source.media_id,image_revision:source.source_id})
  const sub=await call('taxonomy_save',child)
  assert.deepEqual((await call('taxonomy_receipt',{operation_id:sub.operation_id})).receipt,sub)
  const ref={term_id:sub.term_id}
  const move={operation_id:uuid(),term_id:a.term_id,expected_head:a.revision_id,parent_id:sub.term_id}
  await reject('taxonomy_move',move,422)
  const tag=make('tag','خبر','news')
  const t=await http('taxonomy_save',tag)
  const root=await call('taxonomy_tree',{kind:'category',parent_id:a.term_id})
  assert.equal(root.items[0].term_id,sub.term_id)
  assert.equal((await call('taxonomy_resolve',{search:'هوش‌مصنوعي '+suffix})).items[0].term_id,sub.term_id)
  assert.equal((await http('taxonomy_resolve',{search:'ai '+suffix})).items[0].term_id,sub.term_id)
  assert.equal((await call('taxonomy_open',{term_id:t.term_id})).noindex,true)
  const old=await http('taxonomy_publish_review',{})
  const other=await http('taxonomy_save',make('tag','تحلیل','analysis',{noindex:false}))
  const stale=await http('taxonomy_publish',{operation_id:uuid(),conditions:old.conditions,taxonomy_digest:old.taxonomy_digest})
  assert.equal(stale.state,'not_started')
  const activate=async()=>{
    const review=await call('taxonomy_publish_review',{})
    const op={operation_id:uuid(),conditions:review.conditions,taxonomy_digest:review.taxonomy_digest}
    const result=await http('taxonomy_publish',op)
    assert.equal(result.state,'confirmed')
    assert.deepEqual(await http('taxonomy_publish',op),result)
    assert.deepEqual((await http('taxonomy_publish_receipt',{operation_id:op.operation_id})).receipt,result)
    assert.equal((await call('taxonomy_publish_receipt',{operation_id:op.operation_id})).receipt,null)
  }
  await activate()
  const post={...draft,operation_id:uuid(),content_id:uuid(),route:'/topics-'+suffix,
    terms:[{...ref,is_primary:true},{term_id:t.term_id}]}
  await reject('draft_save',{draft:{...post,terms:[{term_id:t.term_id,is_primary:true}]}},422)
  await reject('draft_save',{draft:{...post,kind:'page'}},422)
  await reject('draft_save',{draft:{...post,terms:[ref,ref]}},422)
  await reject('draft_save',{draft:{...post,terms:[{term_id:uuid()}]}},422)
  const {receipt:saved}=await call('draft_save',{draft:post})
  const content={content_id:saved.content_id,revision_id:saved.revision_id}
  const op={...content,operation_id:uuid(),conditions:await call('content_publish_review',content)}
  assert.equal((await http('content_publish',op)).state,'confirmed')
  const edit={...post,operation_id:uuid(),expected_head:saved.revision_id}
  delete edit.terms
  const retained=await http('draft_save',{draft:edit})
  assert.equal(retained.status,'saved')
  const read=await call('content_open',{content_id:saved.content_id})
  assert.equal(read.terms.length,2)
  assert.equal(read.terms.find(x=>x.is_primary).term_id,sub.term_id)
  assert.equal((await call('taxonomy_open',{term_id:a.term_id})).count,1)
  assert.equal((await call('taxonomy_usages',ref)).items[0].active,true)
  assert.equal((await http('content_list',{kind:'post',...ref})).items[0].id,post.content_id)
  assert.ok((await http('content_list',{kind:'post',term_id:a.term_id})).items.some(x=>x.id===post.content_id))
  const moved=await call('taxonomy_move',{...ref,parent_id:null,expected_head:sub.revision_id,operation_id:uuid()})
  await reject('taxonomy_move',{...ref,parent_id:null,expected_head:sub.revision_id,operation_id:uuid()},409)
  await call('taxonomy_merge',{term_id:t.term_id,expected_head:t.revision_id,replacement_id:other.term_id,operation_id:uuid()})
  await http('taxonomy_delete',{term_id:a.term_id,expected_head:a.revision_id,operation_id:uuid()})
  assert.equal((await call('content_list',{kind:'post',term_id:other.term_id})).items[0].id,post.content_id)
  assert.equal((await http('taxonomy_open',ref)).active_revision,sub.revision_id)
  await activate()
  assert.equal((await http('taxonomy_open',ref)).active_revision,moved.revision_id)
  assert.equal((await call('taxonomy_open',{term_id:other.term_id})).count,1)
  assert.equal((await call('taxonomy_list',{kind:'tag',search:tag.name})).items[0].term_id,other.term_id)
  assert.equal((await admin('publication-review')).settings_pending,true)
  assert.equal((await call('content_open',{content_id:post.content_id})).head_revision,retained.receipt.revision_id)
  console.log('PASS: taxonomy on '+suffix+' via API and MCP, concurrent receipt, normalized resolution, ancestry, image, filters, stale review, moves, merge, retirement and live counts')
}
