// SPDX-License-Identifier: MPL-2.0
// Host-prepared destinations in the disposable TLS connections installation.
const assert=require('node:assert/strict')
const sql=require('./connection_sql.cjs')

module.exports=async({client,request,site_id,page})=>{
  const call=async(name,args)=>{
    const result=await client.callTool({name,arguments:args})
    assert.ok(!result.isError,name+' '+(result.isError?result.content[0].text:''))
    return result.structuredContent
  }
  const http=async(name,input)=>{
    const result=await request(name,input)
    assert.equal(result.status,200,name)
    return result.json()
  }
  const listing=async()=> (await call('site_create_options',{})).targets
  const targets=await listing()
  assert.equal(targets.length,2)
  const first=targets.find(t=>t.media_placement==='shared')
  const second=targets.find(t=>t.media_placement==='private')
  assert.ok(first&&second)
  const original=()=>sql("SELECT to_jsonb(s)::text FROM sites s WHERE id='"+site_id+"'")
  const before=original()
  const fields={site_id:first.site_id,public_url:'https://new-public.example.test/news/',
    management_url:process.env.MANAGEMENT_URL+'/desk/',preview_url:'https://preview-new.example.test'}
  const review='site_create_review',apply='site_create'
  assert.equal((await request(review,{...fields,site_id:'fa000000-0000-4000-8000-000000000003'})).status,404)
  for(const conflict of [
    {management_url:process.env.CONTROL_URL},
    {management_url:process.env.MANAGEMENT_URL+'/team/api'},
    {preview_url:process.env.PUBLIC_URL},
  ]){
    assert.equal((await request(review,{...fields,...conflict})).status,409)
  }
  // Simulate an ordinary ancestor. A new publication between review and
  // confirmation must not become unreachable through a nested binding.
  const child={...fields,preview_url:null,public_url:process.env.PUBLIC_URL+'/local'}
  sql("UPDATE sites SET preview_origin=NULL WHERE id='"+site_id+"'")
  try{
    const reviewed=await http(review,child)
    sql("INSERT INTO publication_routes(site_id,route,owner_key,status) VALUES ('"+site_id+"','/local/news','fixture:child','active')",true)
    assert.equal((await request(apply,{input:reviewed.input,review_digest:reviewed.review_digest})).status,409)
    assert.equal((await request(review,child)).status,409)
    await http(review,{...child,public_url:process.env.PUBLIC_URL+'/locality'})
  }finally{
    sql("DELETE FROM publication_routes WHERE site_id='"+site_id+"' AND owner_key='fixture:child'",true)
    sql("UPDATE sites SET preview_origin='"+process.env.PREVIEW_URL+"' WHERE id='"+site_id+"'")
  }
  const checked=await call(review,fields)
  assert.equal(checked.input.management_url,process.env.MANAGEMENT_URL+'/desk')
  assert.deepEqual(checked,await http(review,fields))
  const exact={input:checked.input,review_digest:checked.review_digest}
  assert.equal((await request(apply,{...exact,input:{...exact.input,public_url:'https://another.example.test/'}})).status,409)
  assert.equal((await request(apply,{...exact,review_digest:'0'.repeat(64)})).status,409)
  assert.equal(sql('SELECT count(*) FROM sites'),'1')
  assert.equal(sql("SELECT count(*) FROM site_media_placements WHERE site_id='"+first.site_id+"'"),'0')
  const created=await http(apply,exact)
  assert.deepEqual(created,{site_id:first.site_id,registered:true})
  assert.deepEqual(await call(apply,exact),created)
  assert.deepEqual(await listing(),[second])
  assert.equal((await request(review,fields)).status,409)
  assert.equal((await page.request.get(checked.input.management_url)).status(),200)
  console.log('PASS: live API/MCP site creation, canonical review, nested management, preview isolation, stale refusal and exact replay')

  await page.goto(process.env.CONTROL_URL)
  const button=name=>page.getByRole('button',{name,exact:true})
  await button('Add site').click()
  const dialog=page.locator('dialog[open]')
  const address=dialog.getByLabel('Public address',{exact:true})
  await address.fill('https://second.example.test/blog')
  await dialog.getByLabel('Management address',{exact:true}).fill(process.env.MANAGEMENT_URL+'/desk-two')
  await button('Review site').click()
  const dispatch=url=>url.searchParams.get('action')==='site-create'
  let applied=false
  await page.route(dispatch,async route=>{
    const response=await route.fetch()
    applied=response.ok()
    await route.abort()
  })
  try{
    await button('Register site').click()
    await button('Retry exact request').waitFor()
    assert.ok(applied)
  }finally{await page.unroute(dispatch)}
  await page.reload()
  await button('Resume adding site').click()
  await button('Retry exact request').click()
  await dialog.waitFor({state:'hidden'})
  await page.locator('article[data-site="'+second.site_id+'"]').getByText('https://second.example.test/blog',{exact:true}).waitFor()
  assert.deepEqual(await listing(),[])
  assert.equal(sql('SELECT count(*) FROM sites'),'3')
  assert.equal(original(),before)
  console.log('PASS: Control enrollment on shared DB with private Media, lost committed response, reload, exact retry and unchanged sibling')
}
