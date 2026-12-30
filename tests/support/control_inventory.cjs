// SPDX-License-Identifier: MPL-2.0
// Exercise the shared Control surface with actual TLS, consent and MCP.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

const permissions={site_inventory:'inventory:read',site_observation:'inventory:read',site_group_save:'inventory:manage'}
const create=site_id=>{
  const id=randomUUID()
  return {id,expected:null,group:{id,name:'مجله '+id,site_ids:[site_id]}}
}

module.exports=async({client,request,site_id,paths,spec})=>{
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
  }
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

// The exact former network grant may still discover sites. Neither the
// original scope nor a refresh may authorize newly added operations.
module.exports.legacy=async({connect,request,site_id,previousNetwork,client_id,server})=>{
  const pair=await connect('api',false,previousNetwork,true)
  const refresh=extra=>fetch(server.token_endpoint,{method:'POST',body:new URLSearchParams({
    grant_type:'refresh_token',client_id,refresh_token:pair.refresh_token,...extra
  })})
  const denied=await refresh({scope:'inventory:read'})
  assert.equal(denied.status,400)
  assert.equal((await denied.json()).error,'invalid_scope')
  const renewed=await refresh({})
  assert.equal(renewed.status,200)
  const {scope,access_token}=await renewed.json()
  assert.equal(scope,previousNetwork)
  const grants=await (await request('connection_capabilities',{},access_token)).json()
  assert.ok(grants.operations.includes('sites_list'))
  await module.exports.narrow({request,site_id,scope,token:access_token,grants,legacy:true})
  console.log('PASS: renewal of prior Control permissions does not grant new inventory access')
}

module.exports.narrow=async({request,site_id,scope,token,grants,legacy=false})=>{
  for(const [name,required] of Object.entries(permissions)){
    assert.equal(grants.operations.includes(name),scope===required)
  }
  if(!legacy&&!scope.startsWith('inventory:'))return
  const change=create(site_id)
  for(const [name,input] of [['site_inventory',{}],['site_observation',{site_id}],['site_group_save',change]]){
    assert.equal((await request(name,input,token)).status,scope===permissions[name]?200:403,name)
  }
  if(scope==='inventory:manage'){
    assert.equal((await request('site_group_save',{id:change.id,expected:change.group,group:null},token)).status,200)
  }
}
