// SPDX-License-Identifier: MPL-2.0
// Run with the existing disposable TLS and real consent fixture.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

module.exports=async({connect,base,client_id,server,spec,request,argsFor})=>{
  assert.ok(server.grant_types_supported.includes('refresh_token'))
  assert.equal(server.revocation_endpoint,base+'/oauth/revoke')
  assert.equal(spec.components.securitySchemes.oauth.flows.authorizationCode.refreshUrl,server.token_endpoint)
  const scope='content:read draft:write'
  const start=()=>connect('api',false,scope,true)
  const read=async token=>(await request('content_list',argsFor({kind:'post'}),token)).status
  const post=async(url,fields)=>{
    const response=await fetch(url,{method:'POST',body:new URLSearchParams(fields)})
    assert.match(response.headers.get('cache-control'),/no-store/)
    return response
  }
  const refresh=async(pair,extra={},error)=>{
    const response=await post(server.token_endpoint,{
      grant_type:'refresh_token',client_id,refresh_token:pair.refresh_token,...extra
    })
    assert.equal(response.status,error?400:200)
    const result=await response.json()
    if(error){
      assert.equal(result.error,error)
      assert.ok(!result.access_token&&!result.refresh_token)
      return
    }
    assert.ok(result.refresh_token&&result.refresh_token!==pair.refresh_token)
    assert.ok(result.access_token&&result.access_token!==pair.access_token)
    assert.equal(result.scope,extra.scope??scope)
    assert.equal(result.expires_in,3600)
    assert.ok(result.refresh_token_expires_in>=result.expires_in)
    assert.equal(response.headers.get('pragma'),'no-cache')
    return result
  }
  const revoke=async(token,client=client_id)=>{
    const response=await post(server.revocation_endpoint,{client_id:client,token})
    assert.equal(response.status,200)
  }
  const first=await start()
  assert.ok(first.refresh_token)
  assert.equal(await read(first.refresh_token),401)
  await refresh(first,{client_id:randomUUID()},'invalid_grant')
  await refresh(first,{resource:base+'/mcp'},'invalid_grant')
  await refresh(first,{scope:'content:publish'},'invalid_scope')
  await revoke(first.refresh_token,randomUUID())
  const narrow=await refresh(first,{resource:base+'/api',scope:'content:read'})
  assert.equal(await read(first.access_token),401)
  assert.equal(await read(narrow.access_token),200)
  assert.equal((await request('draft_receipt',argsFor({operation_id:randomUUID()}),narrow.access_token)).status,403)
  const access=await (await request('connection_capabilities',{},narrow.access_token)).json()
  assert.deepEqual(access.scopes,['content:read'])
  assert.equal(access.operations.includes('draft_save'),false)
  const current=await refresh(narrow)
  assert.equal((await request('draft_receipt',argsFor({operation_id:randomUUID()}),current.access_token)).status,200)
  const sibling=await start()
  await refresh(first,{},'invalid_grant')
  assert.equal(await read(current.access_token),401)
  await refresh(current,{},'invalid_grant')
  assert.equal(await read(sibling.access_token),200)
  await revoke(sibling.refresh_token)
  await revoke(sibling.refresh_token)
  assert.equal(await read(sibling.access_token),401)
  await refresh(sibling,{},'invalid_grant')
  const last=await start()
  await revoke(last.access_token)
  await refresh(last,{},'invalid_grant')
  console.log('PASS: OAuth rotation, scope, older replay, isolated revocation and discovery')
}
