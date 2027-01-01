// SPDX-License-Identifier: MPL-2.0
// Exercise the shared Control surface with actual TLS, consent and MCP.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

const permissions={
  site_availability_list:'sites:availability',site_availability_review:'sites:availability',site_availability_apply:'sites:availability',
  site_inventory:'inventory:read',site_observation:'inventory:read',site_daily:'inventory:read',site_group_save:'inventory:manage',
  site_create_options:'sites:create',site_create_review:'sites:create',site_create:'sites:create'
}
const proposal=site_id=>({site_id,public_url:'https://public.example.org/',management_url:'https://admin.example.org/',preview_url:null})
const creationProbes=()=>{
  const input=proposal(randomUUID())
  return {site_create_options:{},site_create_review:input,site_create:{input,review_digest:'a'.repeat(64)}}
}
const create=site_id=>{
  const id=randomUUID()
  return {id,expected:null,group:{id,name:'مجله '+id,site_ids:[site_id]}}
}

module.exports=async({client,request,site_id,paths,spec,hints})=>{
  const call=async(name,input)=>{
    const result=await client.callTool({name,arguments:input})
    assert.ok(!result.isError,name)
    return result.structuredContent
  }
  const http=async(name,input)=>{
    const result=await request(name,input)
    assert.equal(result.status,200,name)
    return result.json()
  }
  for(const [name,scope] of Object.entries(permissions)){
    assert.deepEqual(spec.paths[paths[name]].post.security,[{oauth:[scope]}])
    if(scope!=='sites:create')continue
    const effect=hints(name)
    assert.equal(effect.readOnlyHint,name!=='site_create')
    assert.equal(effect.destructiveHint,false)
    assert.equal(effect.openWorldHint,false)
  }
  assert.equal((await request('site_daily',{site_id})).status,400)
  const first=create(site_id),second=create(site_id)
  await http('site_group_save',first)
  const both=await call('site_group_save',second)
  for(const {group} of [first,second]){
    assert.deepEqual(both.groups.find(g=>g.id===group.id),group)
    const query={search:group.name,group_id:group.id,sort:'public',descending:true}
    const filtered=await call('site_inventory',query)
    assert.deepEqual(filtered,await http('site_inventory',query))
    assert.deepEqual(filtered.sites.map(s=>s.site_id),[site_id])
  }
  const renamed={...first.group,name:'ویرایش '+first.id}
  const update={id:first.id,expected:first.group,group:renamed}
  // An inactive member is hidden from delegated operations. A rename
  // preserves it and a delegated delete cannot silently remove it.
  const sql=require('./connection_sql.cjs')
  assert.match(site_id,/^[a-f0-9-]{36}$/)
  const enable=value=>sql("UPDATE sites SET enabled="+value+" WHERE id='"+site_id+"'")
  enable(false)
  try{
    const inactive=await http('site_inventory',{})
    assert.deepEqual(inactive.sites,[])
    assert.deepEqual(await http('site_daily',{}),{items:[],next:null})
    assert.deepEqual(await call('site_daily',{group_id:first.id}),{items:[],next:null})
    const visible=inactive.groups.find(g=>g.id===first.id)
    assert.deepEqual(visible,{...first.group,site_ids:[]})
    const next={...visible,name:renamed.name}
    await call('site_group_save',{id:first.id,expected:visible,group:next})
    assert.equal((await request('site_group_save',{id:first.id,expected:next,group:null})).status,409)
    assert.equal((await request('site_observation',{site_id})).status,404)
  }finally{enable(true)}
  assert.deepEqual((await http('site_inventory',{})).groups.find(g=>g.id===first.id),renamed)
  await call('site_group_save',update)
  assert.equal((await request('site_group_save',{...update,group:null})).status,409)
  assert.deepEqual((await http('site_inventory',{})).groups.find(g=>g.id===first.id),renamed)
  for(const group of [renamed,second.group]){
    await http('site_group_save',{id:group.id,expected:group,group:null})
  }
  const after=await call('site_inventory',{})
  assert.ok(!after.groups.some(g=>g.id===first.id||g.id===second.id))
  assert.deepEqual(after.sites.map(s=>s.site_id),[site_id])
  const summary=await call('site_observation',{site_id})
  assert.equal(summary.site_id,site_id)
  assert.equal(summary.available,true)
  assert.ok(!summary.details)
  const detailed=await http('site_observation',{site_id,details:true})
  assert.equal(detailed.site_id,site_id)
  assert.ok(['confirmed','unpublished','recovery','unknown'].includes(summary.publication_state))
  assert.equal(detailed.publication_state,summary.publication_state)
  assert.ok(detailed.details.build)
  assert.equal((await request('site_observation',{site_id:randomUUID()})).status,404)
  console.log('PASS: Control-only HTTP and MCP groups, explicit site observation, multi-membership and stale deletion')
}

// Former full Control grants keep their original permissions,
// even after renewal. Verify live admission separately from discovery.
module.exports.legacy=async({connect,request,site_id,beforeInventory,previousNetwork,client_id,server,client})=>{
  for(const [prior,missing] of [[beforeInventory,'inventory:read'],[previousNetwork,'sites:create'],[previousNetwork+' sites:create','sites:availability']]){
    const pair=await connect('api',false,prior,true)
    const refresh=extra=>fetch(server.token_endpoint,{method:'POST',body:new URLSearchParams({
      grant_type:'refresh_token',client_id,refresh_token:pair.refresh_token,...extra
    })})
    if(missing!=='sites:availability')assert.equal((await request('site_create_options',{},pair.access_token)).status,403)
    assert.equal((await request('site_availability_list',{},pair.access_token)).status,403)
    const denied=await refresh({scope:missing})
    assert.equal(denied.status,400)
    assert.equal((await denied.json()).error,'invalid_scope')
    const renewed=await refresh({})
    assert.equal(renewed.status,200)
    const {scope,access_token}=await renewed.json()
    assert.equal(scope,prior)
    const grants=await (await request('connection_capabilities',{},access_token)).json()
    assert.ok(grants.operations.includes('sites_list'))
    await module.exports.narrow({request,site_id,scope,token:access_token,grants,legacy:true})
  }
  const grants=(await client.callTool({name:'connection_capabilities',arguments:{}})).structuredContent
  assert.ok(grants.operations.includes('site_group_save'))
  for(const [name,input] of Object.entries(creationProbes())){
    assert.ok(!grants.operations.includes(name))
    const result=await client.callTool({name,arguments:input})
    assert.ok(result.isError)
    assert.match(result.content[0].text,/insufficient_scope/)
  }
  console.log('PASS: former Control grants retain only approved operations on HTTP, refresh and MCP')
}

module.exports.narrow=async({request,site_id,scope,token,grants,legacy=false})=>{
  const allowed=name=>scope.split(' ').includes(permissions[name])
  for(const name of Object.keys(permissions)){
    assert.equal(grants.operations.includes(name),allowed(name),name)
  }
  if(!legacy&&!scope.startsWith('inventory:')&&!scope.startsWith('sites:'))return
  assert.equal((await request('site_availability_list',{},token)).status,allowed('site_availability_list')?200:403)
  const change=create(site_id)
  for(const [name,input] of [['site_inventory',{}],['site_observation',{site_id}],['site_daily',{}],['site_group_save',change]]){
    assert.equal((await request(name,input,token)).status,allowed(name)?200:403,name)
  }
  if(allowed('site_group_save')){
    assert.equal((await request('site_group_save',{id:change.id,expected:change.group,group:null},token)).status,200)
  }
  if(!allowed('site_create')){
    for(const [name,input] of Object.entries(creationProbes())){
      assert.equal((await request(name,input,token)).status,403,name)
    }
  }
}

module.exports.onboarding=async({client,request})=>{
  const read=async name=>{
    const response=await request(name,{})
    assert.equal(response.status,200,name)
    const result=await client.callTool({name,arguments:{}})
    assert.ok(!result.isError,name)
    assert.deepEqual(result.structuredContent,await response.json())
    return result.structuredContent
  }
  // Listing tools enables the SDK's structured output schema checks.
  await client.listTools()
  const grants=await read('connection_capabilities')
  assert.deepEqual(grants.scopes,['sites:create'])
  assert.deepEqual(grants.operations.sort(),['connection_capabilities','site_create','site_create_options','site_create_review','sites_list'])
  const denied=await client.callTool({name:'site_daily',arguments:{}})
  assert.ok(denied.isError)
  assert.match(denied.content[0].text,/insufficient_scope/)
  const {targets}=await read('site_create_options')
  assert.ok(targets.length)
  const input=proposal(targets[0].site_id)
  for(const [fields,status] of [[proposal(randomUUID()),404],[{...input,public_url:'invalid'},422]]){
    const response=await request('site_create_review',fields)
    assert.equal(response.status,status)
    const result=await client.callTool({name:'site_create_review',arguments:fields})
    assert.ok(result.isError)
    const {error,hint}=await response.json()
    assert.ok(hint)
    assert.equal(result.content[0].text,error+': '+hint)
  }
  for(const [name,args] of [
    ['site_create_options',{command:'provision'}],
    ['site_create_review',{...input,data_path:'test'}],
    ['site_create',{input}],
    ['site_create',{input:{...input,password:'test'},review_digest:'a'.repeat(64)}]
  ]){
    assert.equal((await request(name,args)).status,400,name)
    const result=await client.callTool({name,arguments:args})
    assert.ok(result.isError,name)
    assert.match(result.content[0].text,/unknown field|missing field/)
  }
  console.log('PASS: sites:create discovery, prepared destinations and rejection of unreviewed or unsafe input')
}
