// SPDX-License-Identifier: MPL-2.0
// With the nginx-aligned connections fixture, set ACHRIX_TEST_THEMES=1.
// Only the Control OAuth setup and verification use a browser. All site,
// content, settings and Theme writes below use the live MCP SDK transport.
const assert=require('node:assert/strict')
const {randomUUID:uuid,createHash}=require('node:crypto')
const fs=require('node:fs')
const path=require('node:path')
const designs=require('./theme_examples.cjs')
const shots=process.env.ACHRIX_TEST_THEME_SHOTS
const hosts=JSON.parse(fs.readFileSync(path.join(process.env.TLS_FIXTURE_DIR,'themes.json')))
const shared=`*{box-sizing:border-box}body{margin:0 auto;width:min(88%,1150px);overflow-wrap:anywhere}
h1,h2{margin:0}img{width:100%;display:block}a{color:inherit;text-decoration:none}
a:is(:hover,:focus-visible) h2,header a:hover{text-decoration:underline;text-underline-offset:.15em}
header,footer{display:flex;align-items:center;justify-content:space-between;gap:12px;padding-block:24px}
header span{text-align:end}header a{flex-shrink:0}main{margin-top:25px}nav ul:empty{display:none}
footer{border-top:1px solid;margin-top:42px}footer a{text-decoration:underline}
nav ul{display:flex;flex-wrap:wrap;gap:20px;padding:0;list-style:none}
nav a,.story a{text-decoration:underline;text-underline-offset:.2em}
.story{max-width:690px;margin:6vw auto;line-height:1.8}.story h1{font-size:2em;letter-spacing:normal}
@media(max-width:550px){header{padding-block:16px;font-size:15px}main{margin-top:12px}}`

async function prepare(call,design){
  const {title,label,lang,stories}=design
  const language=lang,direction=lang==='fa'?'rtl':'ltr'
  const original=await call('public_settings_view')
  const revision_id=uuid()
  const settings={...original.settings,title,description:label,language,direction}
  assert.equal((await call('public_settings_save',{settings,revision_id,expected_head:original.head_revision})).status,'saved')
  const intent=r=>({expected_intent:r.intent_version,expected_generation:r.active_generation})
  await call('public_settings_select',{revision_id,...intent(await call('publication_review'))})
  const current=await call('publication_review')
  assert.equal((await call('publication_apply',{operation_id:uuid(),expected_dependencies:current.dependency_digest,
    ...intent(current)})).state,'confirmed')
  for(let i=stories.length-1;i>=0;i--){
    const [heading,description,text]=stories[i]
    const draft={content_id:uuid(),operation_id:uuid(),expected_head:null,kind:'post',schema_version:1,
      title:heading,description,route:'/entry-'+(i+1),language,direction,
      document:{type:'doc',content:[description,text].map(value=>({type:'paragraph',content:[{type:'text',text:value}]}))}}
    const saved=await call('draft_save',{draft})
    const exact={content_id:draft.content_id,revision_id:saved.receipt.revision_id}
    const conditions=await call('content_publish_review',exact)
    assert.equal((await call('content_publish',{...exact,conditions,operation_id:uuid()})).state,'confirmed')
  }
  const {builtin}=await call('theme_view')
  const assets={}
  for(const [index,svg] of design.art.entries()){
    const file='assets/'+index+'.svg'
    assets[file]=await call('theme_asset',{path:file,base64:Buffer.from(svg).toString('base64')})
  }
  return {...builtin,name:title,description:label,assets,sources:{
    'head.html':'','header.html':`<header data-theme="${design.key}"><a href="{{ site.home }}">{{ site.title }}</a><span>{{ site.description }}</span></header>`,
    'body.html':'<main class="story">{{ body }}</main>',
    'footer.html':`<footer>{{ site.title }}<a href="{{ site.home }}">${lang==='fa'?'خانه':'Home'}</a></footer>`,
    'site.css':shared+design.css,'site.js':`document.body.dataset.loaded="${design.key}"`,
    layouts:{home:'<main class="home">'+design.layout+'{{ listing.navigation }}</main>'}
  }}
}

async function activate(call,revision_id){
  const {conditions}=await call('theme_publish_review',{revision_id})
  const request={revision_id,conditions,operation_id:uuid()}
  const outcome=await call('theme_publish',request)
  assert.equal(outcome.state,'confirmed')
  assert.deepEqual((await call('theme_publish_receipt',{operation_id:request.operation_id})).receipt,outcome)
  assert.equal((await call('theme_view')).active_revision,revision_id)
}

async function ready(page,design){
  assert.equal(await page.locator('header').getAttribute('data-theme'),design.key)
  assert.equal(await page.locator('body').getAttribute('data-loaded'),design.key)
  assert.equal(await page.locator('html').getAttribute('lang'),design.lang)
  assert.equal(await page.locator('html').getAttribute('dir'),design.lang==='fa'?'rtl':'ltr')
  assert.ok(await page.evaluate(async()=>{
    await document.fonts.ready
    return document.documentElement.scrollWidth<=innerWidth+1 &&
      document.styleSheets.length>0 && [...document.images].every(image=>image.complete&&image.naturalWidth>0)
  }),design.key+' layout and resources')
}

// Preview tickets are private bearer URLs. Never export, log or include one
// in a Playwright assertion. Take screenshots only after public navigation.
async function preview(page,call,current,design,host,other){
  const ticket=await call('theme_preview',{revision_id:current,sample:'home',allow_external:false})
  assert.equal(ticket.theme_revision,current)
  assert.equal(new URL(ticket.url).origin,host.preview_url)
  const open=url=>page.goto(url).catch(()=>{throw Error('Preview navigation failed')})
  const result=await open(ticket.url)
  assert.equal(result.status(),200)
  assert.equal(result.headers()['cache-control'],'private, no-store')
  assert.equal(result.headers()['set-cookie'],undefined)
  assert.match(result.headers()['x-robots-tag'],/noindex/)
  await ready(page,design)
  await require('./typography.cjs')(page,'header a',design.lang==='fa')
  const wrong=await open(other.preview_url+new URL(ticket.url).pathname)
  assert.ok([404,410].includes(wrong.status()))
}

// Optional offline proof for these public fixture homepages only. Inline
// the rendered CSS and the matching original illustrations. Strip all
// navigation targets, scripts and server metadata from the static copy.
async function snapshot(page,design,width){
  await page.mouse.move(0,0)
  const save=(name,data)=>fs.writeFileSync(path.join(shots,name),data,{flag:'wx',mode:0o600})
  save(design.key+'-'+width+'.png',await page.screenshot({fullPage:true}))
  if(width!==1366)return
  const images=design.art.map(svg=>'data:image/svg+xml;base64,'+Buffer.from(svg).toString('base64'))
  const html=await page.evaluate(images=>{
    const root=document.documentElement.cloneNode(true)
    const css=[...document.styleSheets].flatMap(sheet=>[...sheet.cssRules].map(rule=>rule.cssText)).join('\n')
    const head=root.querySelector('head')
    head.innerHTML='<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title></title><style></style>'
    head.querySelector('title').textContent=document.title
    head.querySelector('style').textContent=css
    root.querySelectorAll('script,link').forEach(node=>node.remove())
    root.querySelectorAll('a').forEach(node=>node.removeAttribute('href'))
    root.querySelectorAll('img').forEach((node,i)=>node.src=images[i])
    return '<!doctype html>'+root.outerHTML
  },images)
  assert.ok(!/<script|https?:|href=|\/p\//i.test(html),'Unexpected live reference in offline snapshot')
  save(design.key+'.html',html)
}

async function inspect(page,design,host){
  for(const width of [1366,390]){
    await page.setViewportSize({width,height:width>600?850:844})
    const home=await page.goto(host.public_url)
    assert.equal(home.status(),200)
    assert.equal(new URL(page.url()).origin,host.public_url)
    await ready(page,design)
    await require('./typography.cjs')(page,'header a',design.lang==='fa')
    assert.equal(await page.locator('main h1').textContent(),design.title)
    assert.deepEqual(await page.locator('main h2').allTextContents(),design.stories.map(row=>row[0]))
    assert.equal(await page.locator('main img').count(),design.art.length)
    if(shots)await snapshot(page,design,width)
    await page.locator('main a').first().click()
    await page.waitForLoadState()
    assert.equal(page.url(),host.public_url+'/entry-1')
    await ready(page,design)
    assert.ok((await page.locator('.story').textContent()).includes(design.stories[0][2]))
    await page.locator('header a').click()
    await page.waitForLoadState()
    assert.equal(page.url(),host.public_url+'/')
    const archive=page.locator('main nav a').first()
    const archiveUrl=await archive.getAttribute('href')
    assert.equal(new URL(archiveUrl).origin,host.public_url)
    await archive.click()
    await page.waitForLoadState()
    assert.equal(page.url(),archiveUrl)
    await ready(page,design)
    assert.ok(await page.locator('.story a[href*="/entry-"]').count())
  }
}

module.exports=async({browser,client,site_id})=>{
  const invoke=async(name,args={})=>{
    const result=await client.callTool({name,arguments:args})
    assert.ok(!result.isError,name+' failed')
    return result.structuredContent
  }
  const targets=(await invoke('site_create_options')).targets
  assert.equal(targets.length,2)
  const ids=[site_id]
  for(const placement of ['private','shared']){
    const target=targets.find(t=>t.media_placement===placement)
    const {input,review_digest}=await invoke('site_create_review',{site_id:target.site_id,...hosts[ids.length]})
    assert.deepEqual(await invoke('site_create',{input,review_digest}),{site_id:target.site_id,registered:true})
    ids.push(target.site_id)
  }
  assert.deepEqual((await invoke('sites_list')).sites.map(s=>s.site_id).sort(),[...ids].sort())
  const page=await browser.newPage()
  page.setDefaultTimeout(8000)
  const digest=async host=>{
    const result=await page.goto(host.public_url)
    assert.equal(result.status(),200)
    return createHash('sha256').update(await result.body()).digest('hex')
  }
  const snapshots=[],tasks=[]
  try{
    for(const [i,design] of designs.entries()){
      const host=hosts[i]
      const call=(name,input={})=>invoke(name,{site_id:ids[i],input})
      const source=await prepare(call,design)
      const before=await digest(host)
      await require('./typography.cjs')(page,'header a',design.lang==='fa')
      const draft={source,theme_id:uuid(),revision_id:uuid(),expected_head:null}
      assert.equal((await call('theme_save',draft)).status,'saved')
      await preview(page,call,draft.revision_id,design,host,hosts[(i+1)%hosts.length])
      assert.equal(await digest(host),before)
      await activate(call,draft.revision_id)
      await inspect(page,design,host)
      snapshots.push(await digest(host))
      tasks.push({call,draft})
      console.log('PASS: MCP design, isolated preview, activation, mobile and desktop',host.public_url,design.title)
    }
    assert.equal(new Set(snapshots).size,3)
    // Update the private-pool site, confirm the siblings are unchanged
    // and restore the exact earlier Theme by publishing its revision again.
    const {call,draft}=tasks[1]
    const sources={...draft.source.sources,'footer.html':'<footer>Second edition</footer>'}
    const change={...draft,expected_head:draft.revision_id,revision_id:uuid(),source:{...draft.source,sources}}
    assert.equal((await call('theme_save',change)).status,'saved')
    await activate(call,change.revision_id)
    assert.notEqual(await digest(hosts[1]),snapshots[1])
    assert.equal(await page.locator('footer').textContent(),'Second edition')
    for(const i of [0,2])assert.equal(await digest(hosts[i]),snapshots[i])
    await activate(call,draft.revision_id)
    for(const [i,host] of hosts.entries())assert.equal(await digest(host),snapshots[i])
    console.log('PASS: MCP update, rollback and sibling byte identity')

    // Exercise the published inputs on a disposable site. Substitute observed
    // revisions and the local zone just as a client following discovery would.
    const {tools}=await client.listTools()
    const example=name=>tools.find(tool=>tool.name===name).inputSchema.examples[0].input
    const saved=await call('draft_save',example('draft_save'))
    assert.equal(saved.status,'saved')
    assert.deepEqual((await call('draft_receipt',example('draft_receipt'))).receipt,saved.receipt)
    assert.equal((await call('content_open',example('content_open'))).document.attrs.seo.title,example('draft_save').draft.document.attrs.seo.title)
    const patched=await call('content_patch',{...example('content_patch'),expected_head:saved.receipt.revision_id})
    assert.equal(patched.status,'saved')
    const {content_id,revision_id}=patched.receipt
    const schedule=await call('schedule_save',{...example('schedule_save'),revision_id,
      local_time:(new Date().getUTCFullYear()+1)+'-05-15T12:00',time_zone:(await call('schedule_list')).time_zone})
    assert.equal((await call('schedule_cancel',{content_id,expected_schedule:schedule.schedule_id,operation_id:uuid()})).state,'cancelled')
    assert.equal((await call('media_upload',example('media_upload'))).source_id,example('media_upload').source_id)
    assert.equal((await call('taxonomy_save',example('taxonomy_save'))).operation_id,example('taxonomy_save').operation_id)
    assert.equal((await call('theme_save',example('theme_save'))).status,'saved')
    const ticket=await call('theme_preview',example('theme_preview'))
    assert.equal(new URL(ticket.url).origin,hosts[1].preview_url)
    const opened=await page.goto(ticket.url).catch(()=>{throw Error('Example preview navigation failed')})
    assert.equal(opened.status(),200)
    console.log('PASS: discovered examples for drafts, SEO, receipts, patch, schedule, media, taxonomy and private Theme preview')
  }finally{await page.close()}
}
