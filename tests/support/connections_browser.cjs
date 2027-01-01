// SPDX-License-Identifier: MPL-2.0
// Only for the disposable HTTPS management fixture with Playwright and the MCP SDK.
const {chromium}=require('playwright')
const {Client}=require('@modelcontextprotocol/sdk/client/index.js')
const {StreamableHTTPClientTransport}=require('@modelcontextprotocol/sdk/client/streamableHttp.js')
const {createHash,randomBytes,randomUUID}=require('node:crypto')
const assert=require('node:assert/strict')
const origin=process.env.MANAGEMENT_URL
assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
assert.match(origin,/^https:\/\/localhost:\d+$/)
assert.ok(process.env.ACHRIX_TEST_CERT_SPKI)

// Hold an authenticated library read after session load. Release it only
// once the same browser has a new consent review, before submitting it.
async function checkConcurrentMediaRead(page,base,site,connect){
  const {spawn,execFileSync}=require('node:child_process')
  const {setTimeout:pause}=require('node:timers/promises')
  const prefix=process.env.FIXTURE_PREFIX
  assert.match(prefix,/^achrixt_[0-9a-f]{12}$/)
  const args=['-XAtq','-v','ON_ERROR_STOP=1','-d',prefix+'_kind_site']
  const lock=spawn('psql',args,{stdio:['pipe','ignore','inherit']})
  const done=require('node:events').once(lock,'exit')
  const wait=async granted=>{
    const sql=`SELECT EXISTS (SELECT FROM pg_locks WHERE relation='media_assets'::regclass
      AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
      AND mode='${granted?'AccessExclusiveLock':'AccessShareLock'}' AND granted=${granted})`
    for(let i=0;i<100;i++){
      if(execFileSync('psql',[...args,'-c',sql],{encoding:'utf8'}).trim()==='t')return
      await pause(30)
    }
    assert.fail('Missing Media read checkpoint')
  }
  try{
    lock.stdin.write('BEGIN; LOCK TABLE media_assets IN ACCESS EXCLUSIVE MODE;\n')
    await wait(true)
    const read=page.request.get(base+'?action=media-list&site='+site)
    await wait(false)
    return await connect('api',false,'content:read',false,async()=>{
      lock.stdin.end('ROLLBACK;\n')
      assert.equal((await done)[0],0)
      assert.equal((await read).status(),200)
    })
  }finally{
    if(!lock.stdin.writableEnded)lock.stdin.end()
    await done
  }
}

async function test(browser,network){
  const base=network?process.env.CONTROL_URL:origin+'/team'
  if(network)assert.match(base,/^https:\/\/127\.0\.0\.1:\d+\/control$/)
  const {origin:host,pathname:prefix}=new URL(base)
  console.log(network?'Control connection':'Direct site connection')
  const callback=process.env.PUBLIC_URL+'/'
  assert.match(callback,/^https:\/\/127\.0\.0\.2:\d+\/$/)
  const client_id='fixture-'+randomUUID()
  const context=await browser.newContext()
  const page=await context.newPage()
  page.setDefaultTimeout(10000)
  page.on('response',r=>{if(r.status()>=400)console.log('HTTP',r.status(),new URL(r.url()).pathname)})
  page.on('pageerror',e=>console.log('browser',e.name,e.message.slice(0,80)))
  const button=name=>page.getByRole('button',{name,exact:true})
  const login=async()=>{
    await page.locator('#login-username').fill('kind-owner')
    await page.locator('#login-password').fill('temporary-test-password')
    if(await page.locator('#login-type').count())await page.locator('#login-type').selectOption('local')
    await button('Sign in').click()
  }
  await page.goto(base)
  await login()
  await button('Sign out').waitFor()
  await page.goto(base+'?view=settings')
  if(!network){
    assert.equal(await button('Enable for this site').count(),0)
    await button('API and MCP').click()
  }
  await button(network?'Enable for the network':'Enable for this site').click()
  await page.locator('[name=client_id]').fill(client_id)
  await page.locator('[name=callbacks]').fill(callback)
  await button('Register client').click()
  await page.getByText(client_id,{exact:true}).waitFor()
  await button('Sign out').click()
  await page.locator('#login-username').waitFor()
  console.log('PASS: Settings and manual registration')

  const get=async path=>{
    const response=await fetch(host+path)
    assert.equal(response.status,200,path)
    return response.json()
  }
  const beforeInventory='content:read draft:write media:manage content:publish theme:author theme:publish taxonomy:manage taxonomy:publish publication:manage locks:manage locks:recover media:read theme:archive accounts:manage settings:manage profile:manage connections:own connections:manage operations:read operations:run'
  const previousNetwork=beforeInventory+' inventory:read inventory:manage'
  const full=network?previousNetwork+' sites:create sites:availability':beforeInventory+' profile:associate'
  const registeredClient=client_id
  async function connect(channel,signIn,scope=full,credentials=false,choose,available=full,client_id=registeredClient){
    const resource=base+'/'+channel
    const metadata=await get('/.well-known/oauth-protected-resource'+prefix+'/'+channel)
    assert.equal(metadata.resource,resource)
    const issuer=new URL(metadata.authorization_servers[0])
    assert.equal(issuer.origin,host)
    const server=await get('/.well-known/oauth-authorization-server'+issuer.pathname)
    assert.equal(issuer.href,server.issuer)
    for(const doc of [metadata,server])for(const scope of ['sites:create','sites:availability'])assert.equal(doc.scopes_supported.includes(scope),network)
    const verifier=randomBytes(32).toString('base64url')
    const challenge=createHash('sha256').update(verifier).digest('base64url')
    const url=new URL(server.authorization_endpoint)
    const state=randomUUID()
    for(const [key,value] of Object.entries({response_type:'code',client_id,redirect_uri:callback,resource,state,
        scope,code_challenge_method:'S256',code_challenge:challenge}))url.searchParams.set(key,value)
    await page.goto(url.href)
    if(signIn)await login()
    await page.getByText(client_id,{exact:true}).waitFor()
    if(network)await page.getByText(/current and future active sites/).waitFor()
    const offered=scope==='full'?available:scope
    assert.equal(await page.locator('main ul li').count(),offered.split(' ').length)
    if(choose)await choose()
    const selected=await page.locator('input[name=selected]').inputValue()
    if(!choose)assert.equal(selected,offered)
    await button('Allow access').click()
    await page.waitForURL(url=>url.origin+'/'===callback&&url.searchParams.has('code'))
    const response=new URL(page.url()).searchParams
    assert.equal(response.get('state'),state)
    assert.equal(response.get('iss'),issuer.href)
    const token=await fetch(server.token_endpoint,{method:'POST',body:new URLSearchParams({
      grant_type:'authorization_code',client_id,redirect_uri:callback,resource,code:response.get('code'),code_verifier:verifier
    })})
    assert.equal(token.status,200)
    const result=await token.json()
    assert.equal(result.scope,selected)
    return credentials?result:result.access_token
  }
  let afterDisconnect
  const api=await connect('api',true)
  const mcp=await connect('mcp',false)
  console.log('PASS: discovery, login continuation, consent and PKCE over TLS')
  const spec=await get(prefix+'/api/openapi.json')
  const descriptions=spec.components.securitySchemes.oauth.flows.authorizationCode.scopes
  assert.match(descriptions['settings:manage'],/session lifetimes and image optimization settings/)
  assert.match(descriptions['media:read'],/Administrators can also read private originals/)
  const paths=Object.fromEntries(Object.entries(spec.paths).map(([path,value])=>[value.post.operationId,path]))
  let site_id,previewUrl,revision,themeId,single
  assert.deepEqual(Object.keys(spec.components.securitySchemes.oauth.flows.authorizationCode.scopes).sort(),full.split(' ').sort())
  const argsFor=input=>network?{site_id,input}:input
  const request=(name,input,token=api)=>fetch(spec.servers[0].url+paths[name],{
    method:'POST',headers:{authorization:'Bearer '+token,'content-type':'application/json'},body:JSON.stringify(input)})
  assert.equal((await request('content_list',{kind:'post'},mcp)).status,401)
  const mcpClient=async token=>{
    const client=new Client({name:'achrix-fixture',version:'1'})
    await client.connect(new StreamableHTTPClientTransport(new URL(base+'/mcp'),{requestInit:{headers:{Authorization:'Bearer '+token}}}))
    return client
  }
  const client=await mcpClient(mcp)
  try{
    const {tools}=await client.listTools()
    assert.equal(tools.length,Object.keys(spec.paths).length)
    assert.deepEqual(tools.map(t=>t.name).sort(),Object.keys(paths).sort())
    // Validate both catalogs, including nested map values and schema definitions.
    for(const catalog of [spec,tools]){
      assert.doesNotMatch(JSON.stringify(catalog),/"format":"uint[0-9]*"/)
      const counts=new Set()
      function walk(value){
        if(!value||typeof value!=='object')return
        if(value.properties){
          for(const key of ['pages_checked','missing_paths','count','offset','index','remove',...(network?['warning_count']:[])]){
            if(!Object.hasOwn(value.properties,key))continue
            if(key==='count'&&!value.properties.source)continue
            if(key==='index'&&!value.properties.remove&&!value.properties.left)continue
            let field=value.properties[key]
            if(key==='missing_paths')field=field.additionalProperties
            assert.ok([field.type].flat().includes('integer'),key)
            assert.equal(field.minimum,0,key)
            counts.add(key)
          }
        }
        Object.values(value).forEach(walk)
      }
      walk(catalog)
      assert.equal(counts.size,network?7:6)
    }
    assert.equal(client.getInstructions(),spec.info.description)
    assert.match(client.getInstructions(),/connection_capabilities/)
    assert.match(client.getInstructions(),/only when that operation explicitly supports retries/)
    if(network)assert.match(client.getInstructions(),/sites_list/)
    const Ajv=require('ajv/dist/2020')
    const validator=new Ajv({strict:false,validateFormats:false})
    const examples={}
    for(const tool of tools){
      const op=spec.paths[paths[tool.name]].post
      assert.equal(tool.description,op.summary,tool.name)
      const request=op.requestBody.content['application/json']
      const result=op.responses[200].content['application/json'].schema
      assert.equal(tool.outputSchema?.type,'object',tool.name)
      for(const [mcp,http] of [[tool.inputSchema,request.schema],[tool.outputSchema,result]]){
        assert.deepEqual(mcp.required,http.required,tool.name)
        assert.deepEqual(Object.keys(mcp.properties||{}).sort(),Object.keys(http.properties||{}).sort(),tool.name)
      }
      assert.deepEqual(tool.inputSchema.examples?.[0],request.example,tool.name)
      if(request.example){
        for(const schema of [tool.inputSchema,{...request.schema,components:spec.components}]){
          assert.ok(validator.validate(schema,request.example),tool.name+' '+validator.errorsText())
        }
        examples[tool.name]=request.example
      }
      assert.deepEqual(tool._meta.securitySchemes,[{type:'oauth2',scopes:op.security[0].oauth}])
      for(const field of ['readOnlyHint','destructiveHint','openWorldHint'])
        assert.equal(typeof tool.annotations[field],'boolean',tool.name+' '+field)
    }
    for(const name of ['draft_save','media_upload','content_patch','theme_save','theme_preview','content_publish','schedule_save']){
      assert.ok(examples[name],name)
      assert.equal(!!examples[name].site_id,network,name)
    }
    const hints=name=>tools.find(t=>t.name===name).annotations
    assert.equal(hints('content_list').readOnlyHint,true)
    assert.equal(hints('theme_preview').readOnlyHint,false)
    assert.equal(hints('connection_disconnect').destructiveHint,true)
    assert.equal(hints('content_publish').openWorldHint,true)
    const catalog=(await client.callTool({name:'connection_capabilities',arguments:{}})).structuredContent
    assert.deepEqual(catalog,await (await request('connection_capabilities',{})).json())
    assert.equal(catalog.network,network)
    assert.deepEqual([...catalog.scopes].sort(),full.split(' ').sort())
    assert.deepEqual([...catalog.operations].sort(),Object.keys(paths).sort())
    assert.ok(catalog.operations.includes('theme_publish'))
    console.log('PASS: MCP tool effects, OpenAPI scopes and connection capabilities')
    if(network){
      assert.ok(paths.sites_list)
      const daily=tools.find(t=>t.name==='site_daily')
      const operation=spec.paths[paths.site_daily].post
      const keys=schema=>Object.keys(schema.properties).sort()
      assert.deepEqual(keys(daily.inputSchema),['after','group_id'])
      assert.deepEqual(keys(operation.requestBody.content['application/json'].schema),keys(daily.inputSchema))
      assert.deepEqual(keys(operation.responses[200].content['application/json'].schema),['items','next'])
      assert.equal(daily.annotations.readOnlyHint,true)
      assert.equal(daily.annotations.destructiveHint,false)
      assert.equal(daily.annotations.openWorldHint,false)
      assert.equal(hints('site_availability_review').readOnlyHint,true)
      assert.equal(hints('site_availability_apply').destructiveHint,true)
      assert.equal(hints('site_availability_apply').openWorldHint,true)
      assert.equal(hints('public_settings_reuse_review').readOnlyHint,true)
      assert.equal(hints('theme_copy').readOnlyHint,false)
      assert.ok(catalog.operations.includes('theme_copy')&&catalog.operations.includes('public_settings_reuse_review'))
      const inventory=await client.callTool({name:'sites_list',arguments:{}})
      assert.deepEqual(inventory.structuredContent,await (await request('sites_list',{})).json())
      const sites=inventory.structuredContent.sites
      assert.equal(sites.length,1)
      site_id=sites[0].site_id
      assert.ok(site_id)
      if(process.env.ACHRIX_TEST_THEMES==='1'){
        try{await require('./three_themes.cjs')({browser,client,site_id})}finally{await context.close()}
        return
      }
      await require('./control_inventory.cjs')({client,request,site_id,paths,spec,hints})
      const limited=await checkConcurrentMediaRead(page,base,site_id,connect)
      const revoked=await fetch(base+'/oauth/revoke',{method:'POST',body:new URLSearchParams({client_id,token:limited})})
      assert.equal(revoked.status,200)
      assert.equal((await request('connection_capabilities',{},limited)).status,401)
      console.log('PASS: late Media library read preserves a newer Control consent review')
      assert.equal((await request('content_list',{kind:'post'})).status,400)
      const invalid=await client.callTool({name:'content_list',arguments:{kind:'post'}}).catch(e=>{
        assert.equal(e.code,-32602)
        return {isError:true}
      })
      assert.ok(invalid.isError)
    }else{
      for(const name of ['sites_list','site_inventory','site_observation','site_daily','site_group_save','site_create_options','site_create_review','site_create','site_availability_list','site_availability_review','site_availability_apply','theme_copy','public_settings_reuse_review']){
        assert.equal(paths[name],undefined)
        assert.ok(!catalog.operations.includes(name))
        const direct=await fetch(base+'/api/'+name,{method:'POST',headers:{authorization:'Bearer '+api,'content-type':'application/json'},body:'{}'})
        assert.equal(direct.status,404,name)
      }
      assert.equal((await request('content_list',{site_id:randomUUID(),kind:'post'})).status,400)
    }
    const call=async(name,args)=>{
      const result=await client.callTool({name,arguments:argsFor(args)})
      assert.ok(!result.isError,name+' '+(result.isError?result.content[0]?.text:''))
      return result.structuredContent
    }
    const missing=await request('content_list',argsFor({}))
    assert.equal(missing.status,400)
    assert.match((await missing.json()).hint,/kind/)
    const malformed=await request('content_list',argsFor({kind:'private-value'}))
    assert.equal(malformed.status,400)
    assert.doesNotMatch(await malformed.text(),/private-value/)
    const draft={content_id:randomUUID(),operation_id:randomUUID(),expected_head:null,kind:'post',schema_version:1,
      title:'آزمون اتصال',description:'',route:'/probe-'+randomUUID(),language:'fa',direction:'rtl',
      document:{type:'doc',content:[{type:'paragraph',content:[{type:'text',text:'نمونه'}]}]}}
    const saved=await call('draft_save',{draft})
    assert.equal(saved.status,'saved')
    assert.equal((await call('draft_save',{draft})).status,'replayed')
    const conflict=await call('draft_save',{draft:{...draft,operation_id:randomUUID()}})
    assert.equal(conflict.status,'head_conflict')
    const another={...draft,content_id:randomUUID(),operation_id:randomUUID(),route:'/single-'+randomUUID()}
    single={content_id:another.content_id,revision_id:(await call('draft_save',{draft:another})).receipt.revision_id}
    const lookup={operation_id:draft.operation_id}
    assert.deepEqual((await call('draft_receipt',lookup)).receipt,saved.receipt)
    assert.equal((await (await request('draft_receipt',argsFor(lookup))).json()).receipt,null)
    const target={content_id:draft.content_id}
    const opened=await call('content_open',target)
    assert.equal(opened.title,draft.title)
    assert.deepEqual(await (await request('content_open',argsFor(target))).json(),opened)
    assert.ok((await call('content_list',{kind:'post',search:draft.title})).items.some(row=>row.id===draft.content_id))
    const http=async(name,input)=>{
      const response=await request(name,argsFor(input))
      assert.equal(response.status,200,name)
      return response.json()
    }
    const original={media_id:randomUUID(),source_id:randomUUID(),expected_head:null,filename:'pixel.png',
      base64:await page.evaluate(()=>document.createElement('canvas').toDataURL('image/png').split(',')[1])}
    const mediaProbe=await require('./smart_media.cjs')({page,browser,base,network,site_id,call,http,request,argsFor,draft})
    const server=await get('/.well-known/oauth-authorization-server'+prefix+'/oauth')
    await require('./cimd.cjs')({connect,request,callback,network,server,page,argsFor,single,http})
    await require('./chat_files.cjs')({client,tools,request,call,site_id,original,connect,base,client_id,page})
    const media=await call('media_upload',original)
    assert.equal(media.source_id,original.source_id)
    assert.equal(media.width,300)
    assert.equal((await call('media_upload',original)).source_id,media.source_id)
    const source={media_id:media.media_id,source_id:media.source_id}
    assert.equal((await call('media_receipt',source)).receipt.source_id,source.source_id)
    assert.equal((await http('media_receipt',source)).receipt,null)
    assert.equal((await http('media_prepare',source)).width,300)
    assert.ok((await http('media_list',{})).items.some(m=>m.source_id===source.source_id))
    const replacement={...original,source_id:randomUUID(),expected_head:source.source_id}
    assert.equal((await http('media_upload',replacement)).source_id,replacement.source_id)
    assert.equal((await call('media_history',{media_id:source.media_id})).versions.items.length,2)
    assert.equal((await request('media_upload',argsFor({...replacement,filename:'other.png'}))).status,409)
    const usage={...draft,operation_id:randomUUID(),content_id:randomUUID(),route:'/other-'+randomUUID(),
      document:{...draft.document,attrs:{featuredImage:{mediaId:media.media_id,sourceRevision:media.source_id,alt:'pixel'}}}}
    const pending=(await call('draft_save',{draft:usage})).receipt
    assert.ok((await call('media_usages',source)).items.some(u=>u.content_id===pending.content_id))
    const edit={media_id:source.media_id,from_source:source.source_id,to_source:replacement.source_id,
      selections:[{content_id:pending.content_id,expected_head:pending.revision_id,operation_id:randomUUID()}]}
    const updated=(await call('media_update_usages',edit)).results[0].outcome
    assert.equal(updated.status,'saved')
    assert.equal((await call('media_update_usages',edit)).results[0].outcome.status,'replayed')
    console.log('PASS: Media upload, preparation, independent receipts, versions, usage and exact draft replacement')

    const initial=await call('theme_view',{})
    const asset={path:'assets/notes.txt',base64:Buffer.from('Example').toString('base64')}
    const ref=await call('theme_asset',asset)
    assert.deepEqual(await call('theme_asset',asset),ref)
    const theme={theme_id:randomUUID(),revision_id:randomUUID(),expected_head:null,
      source:{...initial.builtin,name:'Probe',assets:{[asset.path]:ref}}}
    themeId=theme.theme_id
    revision=theme.revision_id
    assert.equal((await call('theme_save',theme)).status,'saved')
    assert.equal((await call('theme_save',theme)).status,'replayed')
    const exact={theme_id:themeId,revision_id:revision}
    assert.equal((await call('theme_receipt',exact)).receipt.revision_id,revision)
    assert.equal((await http('theme_receipt',exact)).receipt,null)
    const newer={...theme,revision_id:randomUUID(),expected_head:revision,source:{...theme.source,name:'Next'}}
    assert.equal((await http('theme_save',newer)).status,'saved')
    const view=await http('theme_view',exact)
    assert.equal(view.revision.id,revision)
    assert.equal(view.head_revision,newer.revision_id)
    assert.equal(view.history.items.length,2)
    const bad=await request('theme_preview',argsFor({revision_id:'invalid',allow_external:false}))
    assert.equal(bad.status,422)
    assert.equal((await bad.json()).error,'invalid_theme_identity')
    const ticket=await http('theme_preview',{revision_id:revision,content_id:draft.content_id,
      content_revision:saved.receipt.revision_id,allow_external:false})
    previewUrl=ticket.url
    assert.equal(new URL(previewUrl).origin,process.env.PREVIEW_URL)
    assert.equal((await fetch(previewUrl)).status,200)
    if(network){
      for(const enabled of [false,true]){
        const input={site_id,enabled}
        const plan=await (await request('site_availability_review',input)).json()
        const reply=await request('site_availability_apply',{...input,review_digest:plan.review_digest,confirm:true})
        assert.equal(reply.status,200)
        assert.equal((await fetch(previewUrl)).status,enabled?200:404)
      }
      console.log('PASS: existing Preview suspended and restored with the same grant')
    }
    console.log('PASS: Theme source, assets, history, receipts and grant-bound exact preview')

    const selected=network?'&site='+site_id:''
    await page.goto(base+'?view=overview'+selected)
    const admin=async(action,body)=>page.evaluate(async({action,body,selected})=>{
      const url=location.origin+location.pathname
      const html=await (await fetch(url+'?view=overview'+selected)).text()
      const doc=new DOMParser().parseFromString(html,'text/html')
      const {props}=JSON.parse(doc.querySelector('script[type="application/json"]')?.textContent||doc.querySelector('#app').dataset.page)
      const headers={'Accept':'application/json','Content-Type':'application/json','X-CSRF-TOKEN':props.csrf,
        'X-AChrix-Workspace-Actor':props.editorial_context.actor_key,'X-AChrix-Workspace-Site':props.editorial_context.site}
      const r=await fetch(url+'?action='+action+selected,{headers,method:body?'POST':'GET',body:body?JSON.stringify({draft_json:JSON.stringify(body)}):undefined})
      if(!r.ok)throw Error(action+' '+r.status)
      return r.json()
    },{action,body,selected})
    await require('./p3_assets.cjs')({call,http,request,argsFor,admin,original,replacement,usage,pending,theme,network})
    const queue=async(action,input)=>{
      const before=await admin('publication-review')
      await admin(action,{...input,expected_intent:before.intent_version,expected_generation:before.active_generation})
    }
    await queue('publication-select',{content_id:usage.content_id,revision_id:updated.receipt.revision_id})
    const settings=await admin('publication-review')
    const settingsId=randomUUID()
    await admin('public-settings-save',{revision_id:settingsId,expected_head:settings.intended_settings,
      settings:{...settings.proposed_settings,title:'Pending '+settingsId}})
    await queue('public-settings-select',{revision_id:settingsId})
    await queue('theme-select',{revision_id:newer.revision_id})
    const content={content_id:draft.content_id,revision_id:saved.receipt.revision_id}
    const publish={...content,conditions:await http('content_publish_review',content),operation_id:randomUUID()}
    const applied=await call('content_publish',publish)
    assert.equal(applied.state,'confirmed')
    assert.deepEqual(await call('content_publish',publish),applied)
    assert.deepEqual((await call('content_publish_receipt',{operation_id:publish.operation_id})).receipt,applied)
    assert.equal((await http('content_publish_receipt',{operation_id:publish.operation_id})).receipt,null)
    assert.equal((await call('theme_publish_receipt',{operation_id:publish.operation_id})).receipt,null)
    const queued=await admin('publication-review')
    assert.equal(queued.active_theme,initial.active_revision)
    assert.ok(queued.settings_pending&&queued.theme_pending)
    assert.ok(queued.pending.items.some(item=>item.content_id===usage.content_id))
    const selectTheme=async revision_id=>{
      const {conditions}=await call('theme_publish_review',{revision_id})
      const change={operation_id:randomUUID(),revision_id,conditions}
      const outcome=await call('theme_publish',change)
      assert.equal(outcome.state,'confirmed')
      assert.deepEqual(await call('theme_publish',change),outcome)
      assert.deepEqual((await call('theme_publish_receipt',{operation_id:change.operation_id})).receipt,outcome)
      const live=await admin('publication-review')
      assert.equal(live.active_theme,revision_id==='builtin'?null:revision_id)
      assert.ok(live.settings_pending&&live.intended_settings===settingsId)
      assert.ok(live.pending.items.some(item=>item.content_id===usage.content_id))
      assert.equal(live.intended_theme,newer.revision_id)
    }
    const stale=await http('theme_publish_review',{revision_id:revision})
    await selectTheme(revision)
    assert.equal((await http('theme_publish',{revision_id:revision,conditions:stale.conditions,operation_id:randomUUID()})).state,'not_started')
    await selectTheme('builtin')
    // Fail confirmation after the public pointer moves. Exercise both
    // intervening choices for the same target and unrelated edits.
    const {execFileSync}=require('node:child_process')
    assert.match(process.env.FIXTURE_PREFIX,/^achrixt_[0-9a-f]{12}$/)
    const sql=query=>execFileSync('psql',['-X','-v','ON_ERROR_STOP=1','-d',process.env.FIXTURE_PREFIX+'_kind_site','-c',query])
    const interrupt=async(action,target,whilePrepared)=>{
      const review=await http(action+'_review',target)
      const interrupted={...target,operation_id:randomUUID(),conditions:review.conditions??review}
      sql(`CREATE FUNCTION fixture_stop_confirmation() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'fixture acknowledgement interrupted'; END $$;
        CREATE TRIGGER fixture_stop_confirmation BEFORE UPDATE OF active_generation ON publication_state
        FOR EACH ROW EXECUTE FUNCTION fixture_stop_confirmation()`)
      try{
        assert.equal((await request(action,argsFor(interrupted))).status,500)
      }finally{
        sql('DROP TRIGGER fixture_stop_confirmation ON publication_state; DROP FUNCTION fixture_stop_confirmation()')
      }
      const id={operation_id:interrupted.operation_id}
      const prepared=(await http(action+'_receipt',id)).receipt
      assert.equal(prepared.state,'prepared')
      assert.equal(prepared.public_url,null)
      await whilePrepared()
      const recovered=await http(action,interrupted)
      assert.equal(recovered.state,'confirmed')
      assert.equal(recovered.generation,prepared.generation)
      assert.deepEqual(await http(action,interrupted),recovered)
      assert.deepEqual((await http(action+'_receipt',id)).receipt,recovered)
      const after=await admin('publication-review')
      assert.equal(after.active_generation,prepared.generation)
      assert.ok(after.settings_pending&&after.pending.items.some(item=>item.content_id===usage.content_id))
      return after
    }
    const recover=async(revision_id,whilePrepared,intended)=>{
      const after=await interrupt('theme_publish',{revision_id},whilePrepared)
      assert.equal(after.active_theme,revision_id==='builtin'?null:revision_id)
      assert.equal(after.intended_theme,intended,'Recovery changed an independent Theme choice')
      assert.equal(after.theme_pending,after.active_theme!==intended)
    }
    const choose=revision_id=>queue('theme-select',{revision_id})
    await recover(revision,()=>choose(null),null)
    await choose(revision)
    await recover('builtin',async()=>{
      await queue('publication-select',{content_id:usage.content_id,revision_id:null})
      await queue('publication-select',{content_id:usage.content_id,revision_id:updated.receipt.revision_id})
    },null)
    await recover(revision,async()=>{await choose(newer.revision_id);await choose(null)},null)
    for(const choice of ['select-and-withdraw','withdraw','sibling']){
      const sameItem=choice!=='sibling'
      const copy={...draft,operation_id:randomUUID(),content_id:randomUUID(),route:'/recover-'+randomUUID()}
      const result=await call('draft_save',{draft:copy})
      const target={content_id:copy.content_id,revision_id:result.receipt.revision_id}
      const after=await interrupt('content_publish',target,async()=>{
        const item={content_id:target.content_id,expected_head:target.revision_id,operation_id:randomUUID()}
        assert.equal((await http('bulk_content',{action:'trash',items:[item]})).items[0].status,'queued')
        if(sameItem){
          if(choice==='select-and-withdraw')await queue('publication-select',target)
          await queue('publication-select',{content_id:target.content_id,revision_id:null})
        }else{
          await queue('publication-select',{content_id:usage.content_id,revision_id:null})
          await queue('publication-select',{content_id:usage.content_id,revision_id:updated.receipt.revision_id})
        }
      })
      const pending=after.pending.items.find(item=>item.content_id===target.content_id)
      if(sameItem){
        assert.ok(pending,'Recovery discarded an explicit withdrawal')
        assert.equal(pending.active_revision,target.revision_id)
        assert.equal(pending.intended_revision,null)
      }else assert.equal(pending,undefined)
    }
    console.log('PASS: interrupted content recovery preserves same-item withdrawal and isolates sibling edits')
    console.log('PASS: interrupted activation preserves explicit Theme choices and isolates sibling edits')
    console.log('PASS: exact publication, retry and prior Theme activation keep pending content, settings and Theme separate')
    await require('./editorial_connections.cjs')({spec,tools,client,call,http,request,argsFor,network,draft,source,publish,applied})
    await require('./taxonomy_connections.cjs')({call,http,request,argsFor,network,draft,source,admin})
    await require('./taxonomy_panel.cjs')({page,base,selected,network,button,admin})
    await require('./schedule_panel.cjs')({page,base,selected,network,button,admin})
    await require('./editorial_collaboration.cjs')({call,http,draft,admin,request,argsFor,page,base,selected,button})
    await require('./editorial_bulk.cjs')({call,http,request,argsFor,draft,source,page,base,selected,button})
    await require('./p3_content.cjs')({call,http,request,argsFor,draft,source,admin,sql,revision})
    await require('./magazine.cjs')({call,http,draft,source,mediaProbe})
    await require('./p3_admin.cjs')({page,base,selected,network,call,http,request,argsFor,client,paths})
    await require('./p3_remote.cjs')({network,call,http,request,argsFor,client,callback})
    afterDisconnect=await require('./schedule_connections.cjs')({call,http,request,argsFor,network,draft,admin,site_id,page,base,selected,client,client_id,connect,mcpClient})
    console.log('PASS: TypeScript MCP and HTTP/OpenAPI draft, replay, lookup isolation, exact head and search')
  }finally{await client.close()}
  await page.goto(network?base+'?view=settings':base)
  const grant=page.getByText(base+'/api',{exact:true}).locator('..')
  await grant.getByRole('button',{name:'Disconnect'}).click()
  await grant.getByRole('button',{name:'Disconnect'}).click()
  await page.getByText(base+'/api',{exact:true}).waitFor({state:'hidden'})
  assert.equal((await request('content_list',{kind:'post'})).status,401)
  assert.equal((await fetch(previewUrl)).status,410)
  await afterDisconnect()
  console.log('PASS: disconnect invalidates the bearer and its preview')
  const server=await get('/.well-known/oauth-authorization-server'+prefix+'/oauth')

  await require('./refresh.cjs')({connect,base,client_id,server,spec,request,argsFor})
  if(network){
    const client=await mcpClient(await connect('mcp',false,previousNetwork))
    try{
      await require('./control_inventory.cjs').legacy({connect,request,site_id,beforeInventory,previousNetwork,client_id,server,client})
    }finally{await client.close()}
  }
  for(const scope of ['content:read draft:write','media:manage','content:publish','theme:author','theme:publish','taxonomy:manage','taxonomy:publish',...full.split(' ').slice(8)]){
    const token=await connect('api',false,scope)
    const grants=await (await request('connection_capabilities',{},token)).json()
    assert.deepEqual([...grants.scopes].sort(),scope.split(' ').sort())
    assert.deepEqual([...grants.operations].sort(),Object.values(spec.paths).map(p=>p.post)
      .filter(op=>op.security.some(rule=>rule.oauth.every(s=>scope.split(' ').includes(s))))
      .map(op=>op.operationId).sort())
    assert.equal(grants.operations.includes('content_open'),scope.includes('content:read'))
    assert.equal(grants.operations.includes('theme_publish'),scope==='theme:publish')
    assert.equal(grants.operations.includes('content_lock'),false)
    const probe=async(name,input={})=>request(name,argsFor(input),token)
    const check=async(required,name,input={})=>{
      const response=await probe(name,input)
      assert.equal(response.status,scope.includes(required)?200:403,scope+' / '+name)
    }
    await require('./p3_assets.cjs').narrow({scope,probe,revision})
    await require('./p3_admin.cjs').narrow({request,argsFor,network,token,scope})
    await require('./p3_remote.cjs').narrow({request,argsFor,network,token,scope})
    assert.equal((await probe('content_lock',{content_id:single.content_id,lock_id:randomUUID(),acquire:true})).status,403)
    await check('content:read','content_list',{kind:'post'})
    assert.equal(grants.operations.includes('bulk_content'),scope==='content:read draft:write')
    assert.equal((await probe('bulk_content',{action:'duplicate',items:[]})).status,scope==='content:read draft:write'?200:403)
    await check('draft:write','draft_defaults',{})
    await check('draft:write','draft_receipt',{operation_id:randomUUID()})
    await check('media:manage','media_list')
    await check('settings:manage','media_profile')
    assert.equal(grants.operations.includes('media_profile_save'),scope.includes('settings:manage'))
    assert.equal(grants.operations.includes('media_regenerate'),scope.includes('media:manage'))
    if(!scope.includes('media:manage')){
      assert.equal((await probe('media_regenerate',{media_id:randomUUID(),source_id:randomUUID()})).status,403)
    }
    await check('content:publish','content_publish_receipt',{operation_id:randomUUID()})
    await check('content:publish','schedule_zones')
    assert.equal((await probe('schedule_list')).status,403)
    await check('content:read','taxonomy_list')
    await check('taxonomy:manage','taxonomy_receipt',{operation_id:randomUUID()})
    await check('taxonomy:publish','taxonomy_publish_receipt',{operation_id:randomUUID()})
    await check('theme:author','theme_view',{theme_id:themeId,revision_id:revision})
    await check('theme:publish','theme_publish_review',{revision_id:revision})
    assert.equal((await probe('theme_preview',{revision_id:revision,content_id:randomUUID(),content_revision:randomUUID(),allow_external:false})).status,403)
    assert.equal((await probe('media_usages',{media_id:randomUUID(),source_id:randomUUID()})).status,403)
    if(scope==='theme:author')assert.equal((await probe('theme_preview',{revision_id:revision,allow_external:false})).status,200)
    const action=scope==='content:publish'?'content_publish':'theme_publish'
    if(scope==='content:publish'||scope==='theme:publish'){
      const input=scope==='content:publish'?single:{revision_id:revision}
      const review=await (await probe(action+'_review',input)).json()
      const change={...input,conditions:review.conditions??review,operation_id:randomUUID()}
      const result=await (await probe(action,change)).json()
      assert.equal(result.state,'confirmed')
      assert.deepEqual((await (await probe(action+'_receipt',{operation_id:change.operation_id})).json()).receipt,result)
    }
    if(network){
      assert.equal((await request('sites_list',{},token)).status,200)
      await require('./control_inventory.cjs').narrow({request,site_id,scope,token,grants})
    }
  }
  const locks='content:read draft:write locks:manage'
  const locker=await connect('api',false,locks)
  const lock={content_id:single.content_id,lock_id:randomUUID(),acquire:true}
  const unlock={...lock,acquire:false}
  const change=(value,token)=>request('content_lock',argsFor(value),token)
  assert.equal((await (await change(lock,locker)).json()).status,'acquired')
  const peer=await mcpClient(await connect('mcp',false,locks))
  try{
    const denied=await peer.callTool({name:'content_lock',arguments:argsFor(unlock)})
    assert.ok(denied.isError)
    assert.match(denied.content[0].text,/insufficient_scope: .*connection_capabilities/)
  }finally{await peer.close()}
  assert.equal((await (await change(unlock,locker)).json()).status,'released')
  console.log('PASS: explicit editing lock consent and separate recovery authority')
  await require('./p3_remote.cjs').consent({connect,page,button,request,argsFor})
  if(network){
    const token=await connect('api',false,'sites:create')
    const client=await mcpClient(await connect('mcp',false,'sites:create'))
    try{
      const scoped={client,request:(name,input,grant=token)=>request(name,input,grant),site_id,page,connect}
      await require('./control_inventory.cjs').onboarding(scoped)
      const sites=await require('./site_creation.cjs')(scoped)
      await require('./daily_connections.cjs')({...scoped,...sites,mcpClient})
      await require('./site_reuse.cjs')({...scoped,...sites,mcpClient})
      await require('./site_availability.cjs')({...scoped,...sites,mcpClient,request})
    }finally{await client.close()}
  }else await require('./p3_admin.cjs').associate({page,base,button,connect,request,mcpClient})
  await context.close()
  console.log('PASS: narrowed scopes, independent grants, preview and usage authorization')
}

async function main(){
  const args=['--ignore-certificate-errors-spki-list='+process.env.ACHRIX_TEST_CERT_SPKI]
  const themes=process.env.ACHRIX_TEST_THEMES==='1'
  if(themes)args.push('--host-resolver-rules=MAP *.example.test 127.0.0.1')
  const browser=await chromium.launch({args})
  try{await test(browser,true);if(!themes)await test(browser,false)}finally{await browser.close()}
}
main().catch(e=>{console.error(e.name, e.stack.split('\n').filter(l=>/three_themes|site_availability|site_reuse|site_creation|control_inventory|daily_connections|smart_media|chat_files|cimd|p3_|connections_browser|taxonomy_panel|taxonomy_connections|editorial_collaboration|editorial_bulk|editorial_connections|schedule_panel|schedule_connections|refresh.cjs/.test(l)).map(l=>l.split('/').pop()),String(e.message).split('\n')[0].replace(/\?.*/,'').replace(/\/p\/[a-f0-9]{64}/g,'/p/[private]').slice(0,130));process.exitCode=1})
