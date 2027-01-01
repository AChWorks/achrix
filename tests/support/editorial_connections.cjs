// SPDX-License-Identifier: MPL-2.0
// Site and Control, via the real OpenAPI contract and MCP SDK.
const {randomUUID}=require('node:crypto')
const assert=require('node:assert/strict')

function checkSchema(root,input,network){
  const resolve=node=>node.$ref?node.$ref.split('/').slice(1).reduce((value,key)=>value[key],root):node
  // A host may discard references when exposing arguments to its model.
  const save=network?input.properties.input:input
  const fields=save.properties.draft.properties
  assert.equal(fields.schema_version.const,1)
  assert.equal(fields.document.properties.type.const,'doc')
  const doc=fields.document.properties
  assert.deepEqual([...doc.attrs.properties.featuredImage.required].sort(),['alt','mediaId','sourceRevision'])
  const nodes=resolve(doc.content.items).oneOf
  const properties=type=>nodes.find(n=>n.properties.type.const===type).properties
  assert.ok(properties('doc').content.items.properties.type.enum.includes('mediaReference'))
  assert.ok(resolve(properties('doc').attrs).properties.seo)
  for(const block of ['table','codeBlock','gallery','tableOfContents','button','sharedBlock']){
    assert.ok(properties('doc').content.items.properties.type.enum.includes(block),block)
  }
  for(const [name,children] of Object.entries({table:['tableRow'],tableRow:['tableHeader','tableCell'],
    tableCell:['paragraph'],tableHeader:['paragraph'],codeBlock:['text'],gallery:['mediaReference']})){
    assert.deepEqual(properties(name).content.items.properties.type.enum,children)
  }
  assert.equal(properties('codeBlock').content.items.properties.marks.maxItems,0)
  assert.ok(resolve(properties('mediaReference').attrs).properties.caption)
  assert.deepEqual([...resolve(properties('button').attrs).required].sort(),['href','label'])
  assert.deepEqual(properties('heading').content.items.properties.type.enum,['text','hardBreak'])
  assert.equal(resolve(properties('heading').attrs).properties.level.maximum,6)
  assert.deepEqual(properties('bulletList').content.items.properties.type.enum,['listItem'])
  assert.equal(properties('listItem').content.allOf[0].prefixItems[0].properties.type.const,'paragraph')
  assert.deepEqual([...resolve(properties('mediaReference').attrs).required].sort(),['alt','mediaId','sourceRevision'])
  assert.deepEqual(resolve(properties('text').marks.items).oneOf.map(m=>m.properties.type.const).sort(),['bold','italic','link'])
  assert.ok(resolve(properties('blockquote').content.items).oneOf)
}

module.exports=async function exercise({spec,tools,client,call,http,request,argsFor,network,draft,source,publish,applied}){
  checkSchema(spec,spec.paths['/draft_save'].post.requestBody.content['application/json'].schema,network)
  const schema=tools.find(t=>t.name==='draft_save').inputSchema
  checkSchema(schema,schema,network)
  const recovery=tools.find(t=>t.name==='draft_recovery_save').inputSchema
  const draftSchema=(network?recovery.properties.input:recovery).properties.snapshot.properties.draft
  assert.ok(draftSchema.properties.document.properties.attrs.properties.seo.properties.socialImage)
  const sample=recovery.examples[0]
  assert.ok((network?sample.input:sample).snapshot.draft.document.attrs.featuredImage.alt)
  const image={mediaId:source.media_id,sourceRevision:source.source_id,caption:'private-value'}
  for(const [name,document,field] of [
    ['draft_save',{type:'doc',content:[{type:'heading',attrs:{level:-1}}]},'content[0].attrs.level'],
    ['draft_recovery_save',{type:'doc',content:[{type:'heading',attrs:{level:256}}]},'content[0].attrs.level'],
    ['draft_save',{...draft.document,attrs:{featuredImage:image}},'attrs.featuredImage.alt'],
    ['draft_recovery_save',{...draft.document,attrs:{seo:{socialImage:image}}},'attrs.seo.socialImage.alt'],
    ['draft_save',{type:'doc',content:[{type:'gallery',content:[{type:'mediaReference',attrs:{...image,alt:1}}]}]},'content[0].content[0].attrs.alt']
  ]){
    const body={draft:{...draft,operation_id:randomUUID(),content_id:randomUUID(),document}}
    const working=name==='draft_recovery_save'
    const payload=argsFor(working?{id:randomUUID(),snapshot:{...body,route_edited:false}}:body)
    const response=await request(name,payload)
    assert.equal(response.status,422)
    const result=await response.json()
    assert.equal(result.error,'unsupported_document_structure')
    assert.equal(result.field,(network?'input.':'')+(working?'snapshot.':'')+'draft.document.'+field)
    assert.ok(result.hint.includes(result.field))
    assert.match(result.hint,field.endsWith(".level")?/for example 1\./:/"alt":"/)
    assert.doesNotMatch(result.hint,/private-value/)
    const rejection=await client.callTool({name,arguments:payload})
    assert.equal(rejection.isError,true)
    assert.equal(rejection.content[0].text,result.error+': '+result.hint)
  }
  const invalid={draft:{...draft,content_id:randomUUID(),operation_id:randomUUID(),document:{
    type:'doc',content:[{type:'paragraph',content:[{type:'text',text:'private-value',
      marks:[{type:'link',attrs:{href:'javascript:private-value'}}]}]}]}}}
  const response=await request('draft_save',argsFor(invalid))
  assert.equal(response.status,422)
  const {error,hint}=await response.json()
  assert.equal(error,'invalid_document_link')
  assert.match(hint,/link\.attrs\.href/)
  const rejection=await client.callTool({name:'draft_save',arguments:argsFor(invalid)})
  assert.equal(rejection.isError,true)
  assert.equal(rejection.content[0].text,error+': '+hint)
  assert.ok(!hint.includes('private-value'))
  const malformed={draft:{...invalid.draft,document:{type:'doc',content:[{type:'heading',attrs:{level:7}}]}}}
  const badHeading=await request('draft_save',argsFor(malformed))
  assert.equal(badHeading.status,422)
  assert.match((await badHeading.json()).hint,/heading\.attrs\.level/)

  assert.equal(applied.public_url,process.env.PUBLIC_URL+draft.route)
  assert.deepEqual(await call('content_publish',publish),applied)
  const page={...draft,kind:'page',content_id:randomUUID(),operation_id:randomUUID(),route:'/guide-'+randomUUID()+'/آزمون',
    document:{type:'doc',attrs:{seo:{title:'Card <title>',description:'A & B',noindex:true,canonical:'https://reader.example/guide',
        socialImage:{mediaId:source.media_id,sourceRevision:source.source_id,alt:'Card image'}}},content:[{type:'heading',attrs:{level:2},content:[{type:'text',text:'عنوان'}]},
      {type:'bulletList',content:[{type:'listItem',content:[{type:'paragraph'}]}]},
      {type:'tableOfContents'},
      {type:'table',content:[{type:'tableRow',content:[{type:'tableCell',content:[{type:'paragraph',content:[{type:'text',text:'Cell'}]}]}]}]},
      {type:'codeBlock',content:[{type:'text',text:'<code>&'}]},
      {type:'button',attrs:{href:'next',label:'Next'}},
      {type:'gallery',content:[{type:'mediaReference',attrs:{mediaId:source.media_id,sourceRevision:source.source_id,alt:'pixel',caption:'تصویر'}}]}]}}
  const saved=(await http('draft_save',{draft:page})).receipt
  const target={content_id:saved.content_id,revision_id:saved.revision_id}
  const reopened=await call('content_open',{content_id:saved.content_id,revision:saved.revision_id})
  assert.deepEqual(reopened.document.attrs.seo,page.document.attrs.seo)
  const preview=await call('content_preview',target)
  assert.ok(preview.html.includes('<title>Card &lt;title&gt;</title>'))
  assert.ok(preview.html.includes('https://reader.example/guide'))
  for(const fragment of ['<td><p>Cell</p></td>','<code>&lt;code&gt;&amp;</code>','<figcaption>تصویر</figcaption>',
    'class="achrix-gallery"','class="achrix-button"','href="#achrix-heading-1"']) assert.ok(preview.html.includes(fragment),fragment)
  const op={...target,conditions:await http('content_publish_review',target),operation_id:randomUUID()}
  const confirmed=await http('content_publish',op)
  assert.equal(confirmed.state,'confirmed')
  const diagnosis=await call('publication_diagnostics',{})
  assert.ok(diagnosis.pages_checked>0)
  assert.deepEqual(diagnosis,await http('publication_diagnostics',{}))
  assert.equal(diagnosis.record_missing,false)
  assert.equal(diagnosis.missing_paths,null)
  assert.equal(confirmed.public_url,new URL(page.route,process.env.PUBLIC_URL).href)
  const newer={...page,expected_head:saved.revision_id,operation_id:randomUUID(),route:'/elsewhere-'+randomUUID()}
  assert.equal((await call('draft_save',{draft:newer})).status,'saved')
  const stale=await http('content_publish',{...op,operation_id:randomUUID()})
  assert.equal(stale.state,'not_started')
  assert.equal(stale.public_url,null)
  assert.deepEqual(await http('content_publish',op),confirmed)
  assert.deepEqual((await http('content_publish_receipt',{operation_id:op.operation_id})).receipt,confirmed)
  console.log('PASS: recursive draft schema, safe actionable errors and exact post/page activation URLs')
}
