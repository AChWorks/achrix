// SPDX-License-Identifier: MPL-2.0
const {randomUUID}=require('node:crypto')
const assert=require('node:assert/strict')

module.exports=async({network,call,http,request,argsFor,client,callback})=>{
  const owner=async(name,input={})=>{
    const result=await client.callTool({name,arguments:input})
    assert.ok(!result.isError,name)
    return result.structuredContent
  }
  const profile=await owner('profile_view')
  assert.deepEqual(profile,await (await request('profile_view',{})).json())
  assert.equal(profile.login,'kind-owner')
  assert.equal((await request('profile_avatar',{owner:randomUUID(),value:'0'})).status,409)
  await owner('profile_avatar',{owner:profile.owner,value:'19'})
  assert.equal((await (await request('profile_view',{})).json()).avatar,'19')
  await owner('profile_avatar',{owner:profile.owner,value:profile.avatar})
  const list=await owner('connections_list')
  assert.ok(list.connections.some(item=>item.id===list.current))
  assert.equal((await request('connection_disconnect',{connection_id:list.current,confirm:false})).status,422)
  const prefix=network?'control_':''
  const client_id='extra-'+randomUUID()
  const settings=async()=>owner(prefix+'connection_settings')
  assert.equal((await settings()).enabled,true)
  assert.equal((await request(prefix+'connections_enable',{enabled:false})).status,422)
  assert.equal((await request(prefix+'client_register',{client:{client_id,redirect_uris:[callback]}})).status,200)
  assert.ok((await settings()).clients.some(c=>c.client_id===client_id))
  await owner(prefix+'client_unregister',{client_id,confirm:true})
  assert.ok(!(await settings()).clients.some(c=>c.client_id===client_id))
  if(network){
    assert.equal((await call('connection_settings',{})).enabled,false)
    await call('connections_enable',{enabled:true})
    assert.equal((await http('connection_settings',{})).enabled,true)
    await http('connections_enable',{enabled:false,confirm:true})
    assert.equal((await settings()).enabled,true)
    assert.equal((await request('profile_view',argsFor({}))).status,400)
  }
  assert.deepEqual(await call('site_overview',{}),await http('site_overview',{}))
  const status=await call('operations_status',{})
  assert.equal(status.database_ready,true)
  assert.equal(status.host,undefined)
  assert.deepEqual(status,await http('operations_status',{}))
  const task={task:randomUUID(),operation_id:randomUUID()}
  assert.equal((await request('host_operation_review',argsFor(task))).status,403)
  assert.equal((await request('host_operation_apply',argsFor({...task,review_digest:'a'.repeat(64)}))).status,403)
  console.log('PASS: owner profile, OAuth management, overview, operations and unenrolled host denial')
}
module.exports.narrow=async({request,argsFor,network,token,scope})=>{
  for(const [name,required,input] of [
    ['profile_view','profile:manage',{}],['connections_list','connections:own',{}],
    ['connection_settings','connections:manage',argsFor({})],['operations_status','operations:read',argsFor({})],
    ['public_settings_view','publication:manage',argsFor({})],['site_overview','content:read',argsFor({})],
    ...(network?[['control_connection_settings','connections:manage',{}]]:[])
  ]){
    const response=await request(name,input,token)
    assert.equal(response.status,scope.split(' ').includes(required)?200:403,scope+' / '+name)
    if(name==='site_overview'&&response.ok)assert.equal((await response.json()).publication,undefined)
  }
}
module.exports.consent=async({connect,page,button,request,argsFor})=>{
  const token=await connect('api',false,'full',false,null,async()=>{
    const full=page.getByRole('checkbox',{name:'Full access',exact:true})
    assert.ok(await full.isChecked())
    await full.uncheck()
    assert.ok(await button('Allow access').isDisabled())
    await page.locator('[value="content:read"]').check()
    await page.locator('[value="connections:own"]').check()
  })
  assert.equal((await request('content_list',argsFor({kind:'post'}),token)).status,200)
  assert.equal((await request('accounts_list',argsFor({}),token)).status,403)
  const {current}=await (await request('connections_list',{},token)).json()
  assert.equal((await request('connection_disconnect',{connection_id:current,confirm:true},token)).status,200)
  assert.equal((await request('connections_list',{},token)).status,401)
  console.log('PASS: interactive subset of full access, owner disconnect and immediate invalidation')
}
