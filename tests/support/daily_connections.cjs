// SPDX-License-Identifier: MPL-2.0
// Three real sites in the disposable TLS fixture. The two new sites
// share a database, but only the second has a published Post.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')
const fs=require('node:fs')

async function panel(page,lang,group_id){
  await page.goto(process.env.CONTROL_URL+'?view=sites&lang='+lang)
  if(group_id)await page.locator('select[name=site-group]').selectOption(group_id)
  const [response]=await Promise.all([
    page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='site-daily'),
    page.locator('button[data-daily]').click()
  ])
  assert.equal(response.status(),200)
  assert.equal(response.request().method(),'GET')
  assert.ok(await response.request().headerValue('X-AChrix-Workspace-Actor'))
  if(group_id)assert.equal(new URL(response.url()).searchParams.get('group_id'),group_id)
  await page.locator('[data-daily-summary]').waitFor()
  return response.json()
}

module.exports=async({site_id,source,target,firstPost,page,connect,mcpClient,request})=>{
  const token=await connect('api',false,'publication:manage inventory:read inventory:manage')
  const client=await mcpClient(await connect('mcp',false,'inventory:read'))
  const http=async(name,input)=>{
    const result=await request(name,input,token)
    assert.equal(result.status,200,name)
    return result.json()
  }
  const members=[source,target].sort()
  const id=randomUUID(),group={id,name:'Daily '+id,site_ids:members}
  const selected={group_id:id}
  const ids=result=>result.items.map(row=>row.site_id)
  const item=(result,site)=>result.items.find(row=>row.site_id===site)
  const daily=async(input,expected)=>{
    const result=await client.callTool({name:'site_daily',arguments:input})
    assert.ok(!result.isError)
    const data=await http('site_daily',input)
    for(const response of [data,result.structuredContent]){
      assert.deepEqual(ids(response),expected)
      assert.equal(response.next,null)
      for(const row of response.items){
        assert.equal(row.observation.site_id,row.site_id)
        assert.equal(row.public_url,item(data,row.site_id).public_url)
        assert.equal(row.observation.publication_state,item(data,row.site_id).observation.publication_state)
      }
    }
    return data
  }
  try{
    await client.listTools()
    await http('site_group_save',{id,expected:null,group})
    try{
      const all=[site_id,...members].sort()
      await daily({},all)
      await daily({after:all[0]},all.slice(1))
      await daily({...selected,after:members[0]},members.slice(1))
      const baseline=await daily(selected,members)
      assert.deepEqual(item(baseline,source).statuses,['missing'])
      const live=item(baseline,target)
      assert.equal(live.observation.publication_state,'confirmed')
      assert.ok(live.observation.last_post_at)
      assert.equal(live.statuses.includes('posted'),live.observation.posted_today)
      // Temporarily detach just this fixture's public pointer. Unknown
      // publication must not turn into a missing Post or hide the sibling.
      const pointer=process.env.FIXTURE_DIR+'/new-public/current'
      const held=pointer+'.daily-'+id
      fs.renameSync(pointer,held)
      try{
        for(const result of [await daily(selected,members),await panel(page,'en',id)]){
          assert.deepEqual(ids(result),members)
          const failed=item(result,target)
          assert.ok(failed.statuses.includes('unknown'))
          assert.ok(!failed.statuses.includes('missing'))
          assert.deepEqual(item(result,source).statuses,['missing'])
        }
        const filter=page.locator('select[name=daily-status]')
        for(const [status,expected] of [['unknown',target],['missing',source]]){
          await filter.selectOption(status)
          await page.locator('article[data-site="'+expected+'"]').waitFor()
          assert.equal(await page.locator('article[data-site]').count(),1)
        }
      }finally{fs.renameSync(held,pointer)}

      const publication=(name,input)=>http(name,{site_id:target,input})
      const review=()=>publication('publication_review',{})
      const expected=r=>({expected_intent:r.intent_version,expected_generation:r.active_generation})
      const apply=async revision_id=>{
        await publication('publication_select',{...firstPost,revision_id,...expected(await review())})
        const plan=await review()
        assert.equal(plan.pending_count,1)
        const result=await publication('publication_apply',{...expected(plan),expected_dependencies:plan.dependency_digest,operation_id:randomUUID()})
        assert.equal(result.state,'confirmed')
      }
      await apply(null)
      try{
        const withdrawn=item(await daily(selected,members),target)
        assert.equal(withdrawn.observation.last_post_at,null)
        assert.deepEqual(withdrawn.statuses,['missing'])
      }finally{await apply(firstPost.revision_id)}
      const restored=item(await daily(selected,members),target)
      assert.equal(restored.observation.publication_state,'confirmed')
      assert.ok(restored.observation.last_post_at)
    }finally{await http('site_group_save',{id,expected:group,group:null})}
  }finally{await client.close()}
  console.log('PASS: grouped daily HTTP/MCP cursor, unknown generation, healthy sibling, panel filters and withdrawal')
}
module.exports.panel=panel
