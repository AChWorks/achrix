// SPDX-License-Identifier: MPL-2.0
// Runs only in connections_browser.cjs against its disposable HTTPS installation.
const {randomUUID}=require('node:crypto')
const {execFileSync}=require('node:child_process')
const assert=require('node:assert/strict')

const member={administrator:false,content_read:true,draft_edit:false,theme_author:false,media_select:false}
const credential=()=>{
  const password=randomUUID()
  return {creation_id:randomUUID(),login:'account-'+randomUUID(),password,password_confirmation:password}
}
const local=credential(),shared=credential()

module.exports=async({page,base,selected,network,call,http,request,argsFor,client,paths})=>{
  const owner=async(name,input={})=>{
    const response=await request(name,input)
    assert.equal(response.status,200,name)
    return response.json()
  }
  const tool=async(name,input={})=>{
    const result=await client.callTool({name,arguments:input})
    assert.ok(!result.isError,name)
    return result.structuredContent
  }
  const panel=async view=>page.evaluate(async url=>{
    const html=await (await fetch(url)).text()
    const doc=new DOMParser().parseFromString(html,'text/html')
    const {props}=JSON.parse(doc.querySelector('script[type="application/json"]')?.textContent||doc.querySelector('#app').dataset.page)
    return {accounts:props.accounts,policy:props.policy}
  },base+'?view='+view+selected)

  const input={credential:network?credential():local,grants:member}
  const create='accounts_create_local'
  const mismatch={...input,credential:{...input.credential,password_confirmation:randomUUID()}}
  assert.equal((await request(create,argsFor(mismatch))).status,422)
  const results=await Promise.all([http(create,input),call(create,input)])
  assert.equal(results[0].id,results[1].id)
  assert.deepEqual(results.map(r=>r.status).sort(),['created','current_state_matches'])
  const account_id=results[0].id
  const all=await call('accounts_list',{})
  assert.deepEqual(all,await http('accounts_list',{}))
  assert.deepEqual(all.accounts,(await panel('accounts')).accounts)
  assert.ok(all.pictures[account_id])
  assert.ok(!JSON.stringify(all).includes(input.credential.password))
  const grants={...member,draft_edit:true,media_select:true}
  assert.ok((await call('accounts_set_grants',{account_id,grants})).saved)
  assert.deepEqual((await panel('accounts')).accounts.find(a=>a.id===account_id).grants,grants)
  assert.equal((await request(create,argsFor(input))).status,409)
  assert.equal((await request('accounts_list',argsFor({site_id:randomUUID()}))).status,400)

  const start=await http('session_policy',{})
  const minutes=start.effective_minutes+1
  const update=p=>http('session_policy_set',p)
  assert.equal((await request('session_policy_set',argsFor({minutes:0,reset:false}))).status,422)
  assert.equal((await request('session_policy_set',argsFor({reset:false}))).status,422)
  try{
    await update({minutes,reset:false})
    const policy=await call('session_policy',{})
    assert.equal(policy.override_minutes,minutes)
    assert.deepEqual(policy,(await panel('settings')).policy)
    await call('session_policy_set',{reset:true})
    assert.equal((await http('session_policy',{})).effective_minutes,start.default_minutes)
    if(network){
      const prior=await owner('control_session_policy')
      try{
        await tool('control_session_policy_set',{reset:false,minutes})
        assert.equal((await http('session_policy',{})).effective_minutes,minutes)
        assert.equal((await tool('control_session_policy')).default_minutes,minutes)
      }finally{
        await owner('control_session_policy_set',{reset:false,minutes:prior.default_minutes})
      }
    }
  }finally{
    await update({reset:start.override_minutes===null,minutes:start.override_minutes})
  }
  assert.deepEqual(await http('session_policy',{}),start)

  assert.equal(!!paths.profile_associate,!network)
  for(const name of ['control_accounts_list','shared_identity_create','accounts_create_linked','accounts_recover_shared'])
    assert.equal(!!paths[name],network,name)
  if(!network){
    // The final association test authorizes this new local account itself.
    await http('accounts_set_grants',{account_id,grants:{...member,administrator:true}})
    return
  }
  assert.equal((await request('accounts_list',{site_id:randomUUID(),input:{}})).status,404)
  const control=await tool('control_accounts_create_local',{credential:credential(),grants:member})
  await owner('control_accounts_set_grants',{account_id:control.id,grants})
  const accounts=await tool('control_accounts_list')
  assert.deepEqual(accounts.accounts.find(a=>a.id===control.id).grants,{...grants,media_select:false})
  assert.ok(!accounts.accounts.some(a=>a.creation_id===input.credential.creation_id))

  const login=credential()
  const identity=await owner('shared_identity_create',login)
  assert.equal((await tool('shared_identity_create',login)).status,'current_state_matches')
  assert.ok((await tool('shared_identities_list')).identities.some(i=>i.id===identity.id&&i.login===login.login))
  await owner('shared_identity_create',shared)
  const link={creation_id:randomUUID(),shared_id:identity.id,grants:member}
  const linked=await call('accounts_create_linked',link)
  assert.equal((await http('accounts_create_linked',link)).status,'current_state_matches')

  // Model a transferred membership on this disposable site, retaining its
  // stable account and grants. Recovery must refuse a stale observation.
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  assert.match(process.env.FIXTURE_PREFIX,/^achrixt_[0-9a-f]{12}$/)
  execFileSync('psql',['-X','-v','ON_ERROR_STOP=1','-d',process.env.FIXTURE_PREFIX+'_kind_site',
    '-c',`UPDATE accounts SET shared_installation_id='${randomUUID()}',epoch=epoch+1 WHERE creation_id='${link.creation_id}'`])
  const row=(await http('accounts_list',{})).accounts.find(a=>a.id===linked.id)
  assert.equal(row.kind,'unlinked')
  const recovery={account_id:row.id,epoch:row.epoch,shared_id:link.shared_id,confirmed:true}
  const recover='accounts_recover_shared'
  assert.equal((await request(recover,argsFor({...recovery,confirmed:false}))).status,422)
  assert.equal((await request(recover,argsFor({...recovery,epoch:'0'}))).status,409)
  assert.equal((await http(recover,recovery)).status,'associated')
  assert.equal((await call(recover,recovery)).status,'current_state_matches')
  const current=(await panel('accounts')).accounts.find(a=>a.id===row.id)
  assert.equal(current.credential_id,link.shared_id)
  assert.deepEqual(current.grants,member)
  console.log('PASS: account and policy parity, concurrent creation, shared link and recovery')
}

module.exports.narrow=async({request,argsFor,network,token,scope})=>{
  const check=async(name,required,body)=>{
    const response=await request(name,body,token)
    assert.equal(response.status,scope.split(' ').includes(required)?200:403,scope+' / '+name)
  }
  await check('accounts_list','accounts:manage',argsFor({}))
  await check('session_policy','settings:manage',argsFor({}))
  if(network){
    await check('shared_identities_list','accounts:manage',{})
    await check('control_session_policy','settings:manage',{})
  }
}

module.exports.associate=async({page,base,button,connect,request,mcpClient})=>{
  const operator=await connect('api',false,'content:read content:publish accounts:manage')
  await page.goto(base)
  await button('Sign out').click()
  const login=async(user,type)=>{
    await page.locator('#login-username').fill(user.login)
    await page.locator('#login-password').fill(user.password)
    await page.locator('#login-type').selectOption(type)
    await button('Sign in').click()
    await button('Sign out').waitFor()
  }
  await login(local,'local')
  const manage=await connect('api',false,'accounts:manage')
  const list=()=>request('accounts_list',{},manage)
  const self=(await (await list()).json()).accounts.find(a=>a.creation_id===local.creation_id)
  assert.equal((await request('accounts_set_grants',{account_id:self.id,grants:member},manage)).status,200)
  assert.equal((await list()).status,403)
  const limited=await connect('api',false,'full',true,null,'content:read profile:manage profile:associate connections:own')
  assert.equal((await request('content_list',{kind:'post'},limited.access_token)).status,200)
  assert.equal((await request('accounts_list',{},limited.access_token)).status,403)
  assert.equal((await request('theme_view',{},limited.access_token)).status,403)
  console.log('PASS: Full access for a local reader omits administrative and Theme permissions')
  await comparePermissions({page,base,connect,request,mcpClient,operator,account_id:self.id})
  const input={current_password:local.password,shared_login:shared.login,shared_password:shared.password,confirmed:true}
  assert.equal((await request('profile_associate',input,manage)).status,403)
  const token=await connect('api',false,'profile:associate')
  const associate=async changes=>(await request('profile_associate',{...input,...changes},token)).status
  assert.equal(await associate({confirmed:false}),422)
  assert.equal(await associate({current_password:randomUUID()}),403)
  assert.equal(await associate({shared_password:randomUUID()}),403)
  assert.equal(await associate({}),200)
  assert.equal(await associate({}),401)
  assert.equal((await list()).status,401)
  await page.goto(base)
  await login(shared,'shared')
  const sharedToken=await connect('api',false,'full',false,null,'content:read profile:manage connections:own')
  assert.ok(!(await (await request('connection_capabilities',{},sharedToken)).json()).operations.includes('profile_associate'))
  assert.equal((await request('content_list',{kind:'post'},sharedToken)).status,200)
  console.log('PASS: grant loss, two-password association, invalidated connections and shared sign-in')
}

// Change one real account through a separate administrator's connection.
// Compare the panel and both transports on the same membership at each step.
async function comparePermissions({page,base,connect,request,mcpClient,operator,account_id}){
  const set=async grants=>{
    assert.equal((await request('accounts_set_grants',{account_id,grants},operator)).status,200)
  }
  const check=async (token,client,name,input,allowed)=>{
    const response=await request(name,input,token)
    assert.equal(response.status,allowed?200:403,name)
    const result=await client.callTool({name,arguments:input})
    assert.equal(!result.isError,allowed,name)
    if(!allowed)return
    const data=await response.json()
    assert.deepEqual(result.structuredContent,data,name)
    return data
  }
  for(let bits=0;bits<16;bits++){
    const grants={administrator:false,content_read:!!(bits&1),draft_edit:!!(bits&2),theme_author:!!(bits&4),media_select:!!(bits&8)}
    await set(grants)
    await page.goto(base)
    const ctx=await page.evaluate(()=>{
      const {props}=JSON.parse(document.querySelector('script[type="application/json"]')?.textContent||document.querySelector('#app').dataset.page)
      return props.editorial_context
    })
    assert.deepEqual([ctx.can_read,ctx.can_edit,ctx.can_theme,ctx.can_select_media,ctx.can_media,ctx.can_publish],
      [grants.content_read,grants.draft_edit,grants.theme_author,grants.media_select,false,false])
    const expected=[ctx.can_read&&'content:read',ctx.can_edit&&'draft:write',ctx.can_theme&&'theme:author',
      ctx.can_edit&&'locks:manage',ctx.can_select_media&&'media:read',ctx.can_theme&&'theme:archive',
      'profile:manage','profile:associate','connections:own'].filter(Boolean).join(' ')
    const full=channel=>connect(channel,false,'full',false,null,expected)
    const token=await full('api')
    const client=await mcpClient(await full('mcp'))
    try{
      const caps=await check(token,client,'connection_capabilities',{},true)
      const has=name=>caps.operations.includes(name)
      assert.equal(has('media_original'),false)
      assert.equal(has('media_ready_list'),ctx.can_select_media)
      assert.equal(has('draft_save'),ctx.can_edit)
      assert.equal(has('content_open'),ctx.can_read)
      assert.equal(has('theme_view'),ctx.can_theme)
      assert.equal(has('content_publish'),false)
      assert.equal(has('accounts_list'),false)
      await check(token,client,'content_list',{kind:'post',size:1},ctx.can_read)
      await check(token,client,'theme_view',{},ctx.can_theme)
      const defaults=await check(token,client,'draft_defaults',{},ctx.can_edit)
      const ready=await check(token,client,'media_ready_list',{size:1},ctx.can_select_media)
      if(!ready)continue
      const {media_id,source_id}=ready.items[0]
      const source={media_id,source_id}
      await check(token,client,'media_original',source,false)
      await check(token,client,'media_image',source,true)
      if(bits!==10)continue
      const ref={mediaId:media_id,sourceRevision:source_id,alt:'نمونه'}
      const make=()=>({draft:{...defaults,kind:'post',title:'تصویر',description:'',route:'/writer-'+randomUUID(),
        content_id:randomUUID(),expected_head:null,operation_id:randomUUID(),
        document:{type:'doc',attrs:{featuredImage:ref,seo:{socialImage:ref}},content:[{type:'mediaReference',attrs:ref}]}}})
      const input=make()
      const saved=await request('draft_save',input,token)
      assert.equal(saved.status,200)
      const {receipt}=await saved.json()
      const write=await client.callTool({name:'draft_save',arguments:make()})
      assert.equal(write.structuredContent?.status,'saved')
      // The read consent explicitly covers originals for administrators.
      // Changing the account never adds unrelated scopes to the same bearer.
      await set({...grants,administrator:true})
      await check(token,client,'media_original',source,true)
      await check(token,client,'accounts_list',{},false)
      const publisher=await connect('api',false,'content:publish')
      const schedule=async(name,input,grant=operator)=>{
        const response=await request(name,input,grant)
        assert.equal(response.status,200,name)
        return response.json()
      }
      const time_zone=(await schedule('schedule_list',{})).time_zone
      const content_id=input.draft.content_id
      const job=await schedule('schedule_save',{content_id,revision_id:receipt.revision_id,time_zone,expected_schedule:null,
        operation_id:randomUUID(),local_time:(new Date().getUTCFullYear()+1)+'-07-12T13:00'},publisher)
      const checkSchedule=async()=> (await schedule('schedule_list',{schedule_id:job.schedule_id})).items[0]
      assert.equal((await checkSchedule()).connection_warning,'renewal_needed')
      await set({...grants,media_select:false})
      const changed=await checkSchedule()
      assert.equal(changed.connection_warning,'authority_unavailable')
      assert.ok(!Object.hasOwn(changed,'delegated_authority'))
      await schedule('schedule_cancel',{content_id,expected_schedule:job.schedule_id,operation_id:randomUUID()})
      console.log('PASS: role loss appears on a pending schedule before the deadline')
      await check(token,client,'media_original',source,false)
      await check(token,client,'media_ready_list',{},false)
      await check(token,client,'media_image',source,false)
      await check(token,client,'draft_save',make(),false)
      const edit={...input.draft,expected_head:receipt.revision_id,operation_id:randomUUID(),title:'ویرایش'}
      assert.equal((await request('draft_save',{draft:edit},token)).status,200)
      assert.ok(!(await check(token,client,'connection_capabilities',{},true)).operations.includes('media_image'))
    }finally{await client.close()}
  }
  await set(member)
  console.log('PASS: all 16 site grant combinations across panel, HTTP and MCP, prepared images, live loss and retained references')
}
