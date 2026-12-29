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

async function test(browser,network){
  const base=network?process.env.CONTROL_URL:origin+'/team'
  if(network)assert.match(base,/^https:\/\/127\.0\.0\.1:\d+\/control$/)
  const {origin:host,pathname:prefix}=new URL(base)
  console.log(network?'Control connection':'Direct site connection')
  const callback=process.env.PUBLIC_URL+'/'
  assert.match(callback,/^https:\/\/127\.0\.0\.2:\d+\/$/)
  const client_id='fixture-'+randomUUID()
  const page=await browser.newPage()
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
  async function connect(channel,signIn){
    const resource=base+'/'+channel
    const metadata=await get('/.well-known/oauth-protected-resource'+prefix+'/'+channel)
    assert.equal(metadata.resource,resource)
    const issuer=new URL(metadata.authorization_servers[0])
    assert.equal(issuer.origin,host)
    const server=await get('/.well-known/oauth-authorization-server'+issuer.pathname)
    assert.equal(issuer.href,server.issuer)
    const verifier=randomBytes(32).toString('base64url')
    const challenge=createHash('sha256').update(verifier).digest('base64url')
    const url=new URL(server.authorization_endpoint)
    const state=randomUUID()
    for(const [key,value] of Object.entries({response_type:'code',client_id,redirect_uri:callback,resource,state,
        scope:'content:read draft:write',code_challenge_method:'S256',code_challenge:challenge}))url.searchParams.set(key,value)
    await page.goto(url.href)
    if(signIn)await login()
    await page.getByText(client_id,{exact:true}).waitFor()
    if(network)await page.getByText(/current and future active sites/).waitFor()
    await button('Allow access').click()
    await page.waitForURL(url=>url.origin+'/'===callback&&url.searchParams.has('code'))
    const response=new URL(page.url()).searchParams
    assert.equal(response.get('state'),state)
    assert.equal(response.get('iss'),issuer.href)
    const token=await fetch(server.token_endpoint,{method:'POST',body:new URLSearchParams({
      grant_type:'authorization_code',client_id,redirect_uri:callback,resource,code:response.get('code'),code_verifier:verifier
    })})
    assert.equal(token.status,200)
    return (await token.json()).access_token
  }
  const api=await connect('api',true)
  const mcp=await connect('mcp',false)
  console.log('PASS: discovery, login continuation, consent and PKCE over TLS')
  const spec=await get(prefix+'/api/openapi.json')
  const paths=Object.fromEntries(Object.entries(spec.paths).map(([path,value])=>[value.post.operationId,path]))
  let site_id
  const argsFor=input=>network?{site_id,input}:input
  const request=(name,input,token=api)=>fetch(spec.servers[0].url+paths[name],{
    method:'POST',headers:{authorization:'Bearer '+token,'content-type':'application/json'},body:JSON.stringify(input)})
  assert.equal((await request('content_list',{kind:'post'},mcp)).status,401)
  const client=new Client({name:'achrix-fixture',version:'1'})
  await client.connect(new StreamableHTTPClientTransport(new URL(base+'/mcp'),{requestInit:{headers:{Authorization:'Bearer '+mcp}}}))
  try{
    const {tools}=await client.listTools()
    assert.deepEqual(tools.map(t=>t.name).sort(),Object.keys(paths).sort())
    if(network){
      assert.deepEqual(Object.keys(paths).sort(),['content_list','content_open','draft_receipt','draft_save','sites_list'])
      const inventory=await client.callTool({name:'sites_list',arguments:{}})
      assert.deepEqual(inventory.structuredContent,await (await request('sites_list',{})).json())
      const sites=inventory.structuredContent.sites
      assert.equal(sites.length,1)
      site_id=sites[0].site_id
      assert.ok(site_id)
      assert.equal((await request('content_list',{kind:'post'})).status,400)
      const invalid=await client.callTool({name:'content_list',arguments:{kind:'post'}}).catch(e=>{
        assert.equal(e.code,-32602)
        return {isError:true}
      })
      assert.ok(invalid.isError)
    }else{
      assert.equal(paths.sites_list,undefined)
      assert.equal((await request('content_list',{site_id:randomUUID(),kind:'post'})).status,400)
    }
    const call=async(name,args)=>{
      const result=await client.callTool({name,arguments:argsFor(args)})
      assert.ok(!result.isError,name)
      return result.structuredContent
    }
    const draft={content_id:randomUUID(),operation_id:randomUUID(),expected_head:null,kind:'post',schema_version:1,
      title:'آزمون اتصال',description:'',route:'/probe-'+randomUUID(),language:'fa',direction:'rtl',
      document:{type:'doc',content:[{type:'paragraph',content:[{type:'text',text:'نمونه'}]}]}}
    const saved=await call('draft_save',{draft})
    assert.equal(saved.status,'saved')
    assert.equal((await call('draft_save',{draft})).status,'replayed')
    const lookup={operation_id:draft.operation_id}
    assert.deepEqual((await call('draft_receipt',lookup)).receipt,saved.receipt)
    assert.equal((await (await request('draft_receipt',argsFor(lookup))).json()).receipt,null)
    const target={content_id:draft.content_id}
    const opened=await call('content_open',target)
    assert.equal(opened.title,draft.title)
    assert.deepEqual(await (await request('content_open',argsFor(target))).json(),opened)
    assert.ok((await call('content_list',{kind:'post',search:draft.title})).items.some(row=>row.id===draft.content_id))
    console.log('PASS: TypeScript MCP and HTTP/OpenAPI draft, replay, lookup isolation, exact head and search')
  }finally{await client.close()}
  await page.goto(network?base+'?view=settings':base)
  const grant=page.getByText(base+'/api',{exact:true}).locator('..')
  await grant.getByRole('button',{name:'Disconnect'}).click()
  await grant.getByRole('button',{name:'Disconnect'}).click()
  await page.getByText(base+'/api',{exact:true}).waitFor({state:'hidden'})
  assert.equal((await request('content_list',{kind:'post'})).status,401)
  console.log('PASS: user disconnect invalidates the bearer')
}

async function main(){
  const browser=await chromium.launch({args:['--ignore-certificate-errors-spki-list='+process.env.ACHRIX_TEST_CERT_SPKI]})
  try{await test(browser,true);await test(browser,false)}finally{await browser.close()}
}
main().catch(e=>{console.error(e.name, e.stack.split('\n').filter(l=>l.includes('connections_browser.cjs:')).map(l=>l.split('/').pop()),String(e.message).split('\n')[0].replace(/\?.*/,'').slice(0,130));process.exitCode=1})
