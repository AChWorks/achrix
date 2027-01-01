// SPDX-License-Identifier: MPL-2.0
// No third-party account, DNS or OAuth server. The disposable HTTPS fixture
// serves this public client document on a separate loopback origin.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')
const {writeFile}=require('node:fs/promises')
const {join}=require('node:path')

module.exports=async({connect,request,callback,network,server,page,argsFor,single,http})=>{
  assert.equal(server.client_id_metadata_document_supported,true)
  const name=randomUUID()+'.json'
  const client_id=callback+name
  const dest=join(process.env.TLS_FIXTURE_DIR,'public-a',name)
  const doc={client_id,client_name:'Integration fixture',redirect_uris:[callback],
    response_types:['code'],grant_types:['authorization_code','refresh_token'],
    token_endpoint_auth_method:'private_key_jwt',token_endpoint_auth_methods_supported:['none','private_key_jwt']}
  const prefix=network?'control_':''
  const registered=async()=>{
    const response=await request(prefix+'connection_settings',{})
    assert.equal(response.status,200)
    return (await response.json()).clients.some(c=>c.client_id===client_id)
  }
  assert.equal(await registered(),false)
  const save=async object=>writeFile(dest,JSON.stringify(object))
  await save(doc)
  const scope='content:read'
  const pair=await connect('api',false,scope,true,async()=>{
    assert.equal(await registered(),false)
  },scope,client_id)
  assert.equal(await registered(),true)
  assert.ok(pair.refresh_token)
  const rotate=await fetch(server.token_endpoint,{method:'POST',body:new URLSearchParams({
    grant_type:'refresh_token',client_id,refresh_token:pair.refresh_token
  })})
  assert.equal(rotate.status,200)
  const current=await rotate.json()
  assert.equal((await request('connection_capabilities',{},current.access_token)).status,200)
  assert.equal((await request(prefix+'client_unregister',{client_id,confirm:true})).status,200)
  assert.equal(await registered(),false)
  assert.equal((await request('connection_capabilities',{},current.access_token)).status,401)
  await save({...doc,grant_types:['authorization_code']})
  const once=await connect('api',false,'content:publish',true,async()=>{
    await page.getByText(/cannot be renewed/).waitFor()
  },'content:publish',client_id)
  assert.equal(once.refresh_token,undefined)
  const caps=await (await request('connection_capabilities',{},once.access_token)).json()
  assert.equal(caps.renewable,false)
  assert.ok(caps.operations.includes('schedule_zones'))
  assert.equal((await request('schedule_zones',argsFor({}),once.access_token)).status,200)
  const time_zone=(await http('schedule_list',{})).time_zone
  const input={...single,operation_id:randomUUID(),time_zone,expected_schedule:null,
    local_time:(new Date().getUTCFullYear()+1)+'-06-01T15:30'}
  const scheduled=await request('schedule_save',argsFor(input),once.access_token)
  assert.equal(scheduled.status,200)
  const receipt=await scheduled.json()
  assert.equal(receipt.state,'scheduled')
  assert.equal(receipt.connection_warning,'grant_expires_before_publication')
  assert.equal(receipt.title,'')
  assert.equal((await request('schedule_list',argsFor({}),once.access_token)).status,403)
  await http('schedule_cancel',{operation_id:randomUUID(),content_id:single.content_id,expected_schedule:receipt.schedule_id})
  console.log('PASS: nonrenewable publish-only schedule warns without blocking or disclosing the draft')
  assert.equal((await request(prefix+'client_unregister',{client_id,confirm:true})).status,200)
  const manual=await request(prefix+'client_register',{client:{client_id,redirect_uris:[callback]}})
  assert.equal(manual.status,200)
  await save({...doc,client_id:'https://invalid.example/client.json'})
  const again=await connect('api',false,scope,true,undefined,scope,client_id)
  assert.equal((await request('connection_capabilities',{},again.access_token)).status,200)
  assert.equal((await request(prefix+'client_unregister',{client_id,confirm:true})).status,200)
  console.log('PASS: HTTPS CIMD, consent-only enrollment, renewal, revocation and manual precedence')
}
