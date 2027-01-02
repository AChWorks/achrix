// SPDX-License-Identifier: MPL-2.0
// Run after npm run build with Playwright and its Chromium available.
// All navigation, API responses and assets are intercepted locally.
const {chromium}=require('playwright')
const assert=require('node:assert/strict')
const {readFileSync}=require('node:fs')
const manifest=JSON.parse(readFileSync('public/build/.vite/manifest.json'))
const script=manifest['resources/js/app.tsx'].file
const css=Object.values(manifest).find(asset=>asset.file.endsWith('.css')).file
const management='https://admin.test/manage'
const public_address='https://site.test/blog'
const ctx={management_address:management,public_address,actor_key:'actor',site:'site',can_read:true,can_edit:true,can_media:true,can_select_media:true,can_theme:true,can_publish:true}
const readyImage=(width,height,byte_count)=>({width,height,byte_count,optimizing:false,optimization_failed:false,
  processing_error:null,outputs:[{format:'png',width,height,byte_count}]})
const empty={items:[],next:null}
const row={id:'post',title:'A saved post',route:'/one',kind:'post',head_revision:'head',active_revision:null,intended_revision:null,modified_at:'2026-01-01'}
const robots={origin:public_address,base_path:'/blog',excluded_bindings:[],opt_out_agents:[]}
const publication={generation_status:'unpublished',public_address,active_generation:null,serving_configured:true,pending_count:1,
  pending:{...empty,items:[{...row,content_id:'post',intended_revision:'head',proposed_route:row.route}]},intent_version:'intent',dependency_digest:'dependencies'}
function props(screen,locale){
  const actor={id:'actor',login:'Admin',kind:'local',grants:{administrator:true}}
  return {
    actor,screen,locale,direction:locale==='fa'?'rtl':'ltr',scope:'site',target_kind:'site',address:management,
    languages:[{code:'en',name:'English'},{code:'fa',name:'فارسی'}],
    language_sources:[{locale,source:readFileSync('resources/lang/'+locale+'.ftl','utf8')}],
    navigation:{home:management,settings:management+'?view=settings',accounts:management+'?view=accounts',save_settings:management},
    editorial_context:ctx,content_rows:{...empty,items:[row]},media_rows:empty,accounts:[{...actor,enabled:true,credential_enabled:true}],
    overview:{content:{counts:[{kind:'post',total:1,active:0}],recent:[row]},publication:{status:'unpublished',pending_count:0,pending:[]}},
    theme_view:{settings_json:'{}',themes:empty,history:empty,active_generation:null,builtin:{name:'Theme',sources:{layouts:{},parts:{}},settings:{},external_resources:{}}},
    operations:{...ctx,build:{version:'test'},publication_state:'unpublished'},
    publication_review:publication,policy:{default_minutes:60,effective_minutes:60,override_minutes:null},
    public_settings:{settings:{title:'Title',description:'',language:'en',direction:'auto',navigation:[],discovery:{}},history:empty,draft_robots:robots,active_robots:robots},
  }
}
async function run(browser){
  const page=await browser.newPage({hasTouch:true})
  page.setDefaultTimeout(4000)
  let populated=false
  let stallLibrary=false
  let delayApply,releaseUpload,signalUpload
  let current,applied,uploaded,uploadState,retained,selection,savedDocument
  const errors=[]
  page.on('pageerror',error=>{errors.push(error);console.error(error)})
  await page.route('**/*',async route=>{
    const req=route.request(),url=new URL(req.url()),action=url.searchParams.get('action')
    if(Object.values(manifest).some(asset=>'/'+asset.file===url.pathname))
      return route.fulfill({path:'public/build'+url.pathname})
    if(action==='workspace-session')return route.fulfill({json:{csrf:'test'}})
    if(action==='schedule/calendar'){
      const {month,after}=JSON.parse(req.postDataJSON().draft_json)
      const item={schedule_id:'s1',content_id:'post',revision_id:'head',state:'scheduled',title:'تقویم تست',
        calendar_time:'2027-02-01T00:15',publish_at:'2027-01-31T20:45:00Z'}
      return route.fulfill({json:{time_zone:'localtime',month:month||'2027-02',
        items:after?[item]:[],next:after?null:'cursor'}})
    }
    if(action==='media-ready-list'&&stallLibrary)return
    if(action==='media-ready-list'&&populated){
      const more=url.searchParams.has('after')
      const item={...uploaded,byte_count:42,filename:'other.png',source_id:'other',media_id:'other'}
      return route.fulfill({json:more?{items:[item],next:null}:{items:[{...uploaded,byte_count:42}],next:'more'}})
    }
    if(action==='media-ready-list')return route.fulfill({json:empty})
    if(action==='media-prepare'){
      assert.deepEqual(JSON.parse(req.postDataJSON().draft_json),{media_id:uploaded.media_id,source_id:uploaded.source_id})
      if(uploadState==='stall')return
      return route.fulfill({json:uploaded})
    }
    if(action==='media-list')return route.fulfill({json:current.media_rows})
    if(action==='media-history'){
      const item=current.media_rows.items.find(row=>row.media_id===url.searchParams.get('media'))
      return route.fulfill({json:{head_revision:item.source_id,versions:{items:[item],next:null}}})
    }
    if(action==='media-upload'){
      const data=await new Response(req.postDataBuffer(),{headers:{'Content-Type':req.headers()['content-type']}}).formData()
      uploaded={media_id:data.get('media_id'),source_id:data.get('source_id'),filename:data.get('filename'),format:'png',...readyImage(1,1,42)}
      if(uploadState==='delayed'||uploadState==='conflict'){
        await new Promise(resolve=>{releaseUpload=resolve;signalUpload()})
        if(uploadState==='conflict'){
          assert.equal(data.get('media_id'),'A')
          assert.equal(data.get('expected_head'),'A-head')
          return route.fulfill({status:409,json:{error:'media_head_conflict'}})
        }
        return route.abort()
      }
      if(uploadState==='failed')return route.fulfill({json:{...uploaded,width:null,height:null,outputs:[],processing_error:'media_processing_failed'}})
      if(uploadState==='uncertain'){
        retained=uploaded
        uploadState='retry'
        return route.abort()
      }
      if(uploadState==='rejected-replay'){
        assert.deepEqual(uploaded,retained)
        return route.fulfill({status:422,json:{error:'invalid_upload'}})
      }
      if(uploadState==='retry')assert.deepEqual(uploaded,retained)
      return route.fulfill({json:uploaded})
    }
    if(action==='media-image')return route.fulfill({contentType:'image/png',body:Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')})
    if(action==='publication-apply'){
      applied=JSON.parse(req.postDataJSON().draft_json)
      if(delayApply)await delayApply
      return route.fulfill({json:{operation_id:applied.operation_id,state:'confirmed'}})
    }
    if(action==='content-save'){
      const draft=JSON.parse(req.postDataJSON().draft_json)
      savedDocument=draft.document
      return route.fulfill({json:{status:'saved',receipt:{operation_id:draft.operation_id,content_id:draft.content_id,revision_id:'head'}}})
    }
    if(action==='content-revision')return route.fulfill({json:current.open_revision})
    if(action==='publication-select'){
      selection=JSON.parse(req.postDataJSON().draft_json)
      return route.fulfill({json:{intent_version:'new'}})
    }
    if(req.headers()['x-inertia']&&url.searchParams.get('view')==='posts'){
      const match=url.searchParams.get('search')==='/one'&&!url.searchParams.get('status')
      const result={...current,content_rows:match?current.content_rows:empty}
      return route.fulfill({headers:{'X-Inertia':'true'},json:{component:'Management',props:result,url:url.pathname+url.search,version:'test'}})
    }
    if(req.headers()['x-inertia']&&url.searchParams.get('view')==='publication'){
      return route.fulfill({headers:{'X-Inertia':'true'},json:{component:'Management',props:props('publication',current.locale),url:url.pathname+url.search,version:'test'}})
    }
    if(action==='publication-direct-review')return route.fulfill({json:{expected_generation:null,expected_intent:'intent',expected_dependencies:'dependencies'}})
    if(action==='content-observation')return route.fulfill({json:{content_id:'post',head_revision:'head',publication:{active_revision:'head',intended_revision:'head',active_route:'/one'}}})
    if(action==='publication-review')return route.fulfill({json:current.open_revision?.publication?.intended_revision?
      {...publication,focused_content:publication.pending.items[0]}:publication})
    if(req.resourceType()!=='document')return route.abort()
    const initial={component:'Management',props:current,url:url.pathname+url.search,version:'test'}
    return route.fulfill({contentType:'text/html',body:`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/${css}"><script data-page="app" type="application/json">${JSON.stringify(initial)}</script><div id="app"></div><script type="module" src="/${script}"></script>`})
  })
  for(const locale of ['en','fa']){
    current={...props('authorize',locale),consent:{full:false,client:'Editor',callback:'https://editor.test/',
      resource:management+'/mcp',scope:'settings:manage media:read',login:'Admin',action:management}}
    await page.goto(management+'?view=authorize')
    const setting=page.getByRole('checkbox',{name:locale==='fa'?/نشست‌ها و تنظیمات بهینه‌سازی تصاویر/:/session lifetimes and image optimization settings/})
    const images=page.getByRole('checkbox',{name:locale==='fa'?/مدیران به فایل‌های اصلی خصوصی/:/Administrators can also read private originals/})
    await setting.waitFor()
    assert.ok(await images.isChecked())
    await setting.uncheck()
    assert.equal(await page.locator('input[name=selected]').inputValue(),'media:read')
    for(const [screen,selector] of Object.entries({login:'.admin-login',sites:'.admin-main .admin-card',overview:'.admin-metrics',accounts:'.admin-accounts',settings:'.admin-settings-groups',operations:'.admin-facts',themes:'.admin-overview-grid',media:'.admin-library',publication:'.admin-publication',posts:'.admin-content-table',pages:'.admin-content-table',editor:'.editorial-document'})){
      current=props(screen==='editor'?'posts':screen,locale)
      if(screen==='login')delete current.actor
      if(screen==='settings')Object.assign(current,{
        integration_settings:{enabled:true,clients:[],cimd_https:'disabled',file_https:'trusted'},
        connections:[{id:'site-grant',client_id:'client',resource:management+'/mcp',scope:'content:read',expires_at:'2027-01-02T03:04:05Z',pending:false}]
      })
      if(screen==='sites'){
        delete current.editorial_context
        current.scope='control'
        current.sites=[{...ctx,id:'site',enabled:true,manage_url:management}]
      }
      if(screen==='editor')Object.assign(current,{new_content_id:'new',schema_version:1,new_document:{type:'doc',content:[{type:'paragraph'}]}})
      if(screen==='publication'||screen==='overview'){
        const item=publication.pending.items[0]
        const items=[
          {...item,title:'A'.repeat(100)},
          {...item,content_id:'withdraw',title:null,active_route:'/'+'b'.repeat(120),active_revision:'live',intended_revision:null,proposed_route:null},
        ]
        if(screen==='publication')current.publication_review={...publication,pending_count:items.length,pending:{...empty,items}}
        else Object.assign(current.overview.publication,{pending_count:items.length,pending:items})
      }
      if(['posts','pages','overview'].includes(screen)){
        const long={...row,title:'عنوان '+ 'A'.repeat(100),route:'/'+'a'.repeat(100),active_revision:'live'}
        current.content_rows={...empty,items:[long]}
        current.overview.content.recent=[long]
      }
      await page.goto(management+'?view='+current.screen)
      await page.locator(selector).first().waitFor()
      for(const width of [2560,1920,1366,1051,1024,800,768,390,375,320]){
        await page.setViewportSize({width,height:900})
        assert.equal(await page.evaluate(()=>document.documentElement.dir),current.direction)
        assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),width,screen+' '+locale+' overflow at '+width)
        if(screen!=='login')assert.ok(await page.locator('.admin-main').evaluate(el=>
          el.clientWidth===el.parentElement.clientWidth),screen+' workspace '+width)
        if(screen==='settings'){
          assert.ok(await page.locator('.admin-settings').evaluate(el=>{
            const main=el.closest('main'),style=getComputedStyle(main)
            return Math.abs(el.offsetWidth-main.clientWidth+parseFloat(style.paddingLeft)+parseFloat(style.paddingRight))<2
          }),'Settings width '+width)
        }
        if(screen==='overview')assert.ok(await page.locator('.admin-recent-table').evaluate(el=>el.parentElement.scrollWidth<=el.parentElement.clientWidth),'Recent content must fit '+width)
        if(screen==='accounts')assert.ok(await page.locator('.admin-accounts').evaluate(el=>el.scrollWidth<=el.parentElement.clientWidth),'Mobile accounts must fit')
        if(['posts','pages'].includes(screen))assert.ok(await page.locator('.admin-table-wrap').evaluate(el=>
          el.scrollWidth<=el.clientWidth),locale+' content actions must fit '+width)
        if(screen==='publication'){
          const titles=page.locator('.admin-changes p[dir=auto]')
          assert.equal(await titles.count(),2)
          assert.ok(await titles.evaluateAll(rows=>rows.every(el=>el.scrollWidth<=el.parentElement.clientWidth)),
            locale+' publication title and withdrawal route must fit '+width)
        }
        // Owner-approved #176 v2 shell and writing surface, independent of sample copy.
        if(screen==='editor'){
          const body=page.locator('.editorial-document')
          await body.focus()
          assert.ok(await body.evaluate(el=>{
            const first=el.firstElementChild
            return getComputedStyle(el,'::before').content!=='none' &&
              Math.abs(first.getBoundingClientRect().top-el.getBoundingClientRect().top-parseFloat(getComputedStyle(el).paddingTop))<1
          }),locale+' placeholder and first line '+width)
          assert.ok(await body.evaluate(el=>getComputedStyle(el).direction===document.documentElement.dir &&
            getComputedStyle(el.firstElementChild).direction===document.documentElement.dir),locale+' empty editor direction')
          assert.ok(await body.evaluate(el=>el.clientWidth>=Math.min(360,innerWidth-60)),
            locale+' writing space '+width)
          const dimensions=await page.evaluate(()=>{
            const css=selector=>getComputedStyle(document.querySelector(selector))
            return ['.admin-main','.admin-writing','.admin-editor-title','.admin-editor-grid','.admin-card'].map((selector,i)=>
              parseFloat(css(selector)[['paddingLeft','paddingLeft','fontSize','columnGap','borderRadius'][i]]))
          })
          const mobile=width<=760
          const expected=[mobile?12:width<=1050?23:30,mobile?16:32,Math.max(24,Math.min(34,width*.022)),mobile?12:18,12]
          assert.ok(dimensions.every((x,i)=>Math.abs(x-expected[i])<.1),locale+' '+width+' editor metrics '+dimensions)
        }
        if(process.env.ADMIN_SCREENSHOTS&&[1366,375].includes(width))await page.screenshot({path:process.env.ADMIN_SCREENSHOTS+'/'+screen+'-'+locale+'-'+width+'.png'})
      }
      if(screen==='settings'){
        const buttons=await page.locator('.admin-settings-groups button').evaluateAll(items=>items.map(el=>el.offsetTop))
        assert.ok(buttons.length===6&&buttons[0]===buttons[1]&&buttons[1]<buttons[2]&&buttons[2]===buttons[3]&&buttons[3]<buttons[4]&&buttons[4]===buttons[5])
        const tabs=page.locator('.admin-settings-groups button')
        for(const width of [320,390,768,1366,2048]){
          await page.setViewportSize({width,height:900})
          for(const tab of await tabs.all()){
            await tab.press('Enter')
            assert.equal(await tab.getAttribute('aria-pressed'),'true')
            assert.equal(await page.locator('.admin-settings .admin-card:visible').count(),0,locale+' duplicate frame '+width+' '+await tab.textContent())
            assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),width,locale+' overflow '+width+' '+await tab.textContent())
          }
          assert.equal(await page.locator('.admin-settings section.admin-card-pad:visible').count(),2)
          if(process.env.ADMIN_SCREENSHOTS)await page.screenshot({path:process.env.ADMIN_SCREENSHOTS+'/connections-'+locale+'-'+width+'.png'})
        }
        await page.setViewportSize({width:320,height:900})
        assert.equal(await page.locator('.admin-settings-groups button').nth(3).textContent(),locale==='fa'?'تصاویر':'Images')
        const button=(en,fa)=>page.getByRole('button',{name:locale==='fa'?fa:en,exact:true})
        const focus=path=>page.locator('[data-navigation] [data-position="'+path+'"]:focus').waitFor()
        const field=path=>page.locator('[data-navigation] [data-position="'+path+'"]')
        await button('Navigation','ناوبری').press('Enter')
        await button('Add link','افزودن پیوند').press('Enter')
        await focus('0.0')
        await field('0.0').fill('روزنامه')
        await button('Add link','افزودن پیوند').press('Enter')
        await focus('0.1')
        await field('0.1').fill('News')
        await button('Add sublink','افزودن زیرپیوند').last().press('Enter')
        await focus('0.1.0')
        const long='دسته '+ 'A'.repeat(180)
        await field('0.1.0').fill(long)
        await button('Nest under previous link','زیرمجموعهٔ پیوند قبلی').nth(1).press('Enter')
        await focus('0.0.0')
        assert.equal(await field('0.0.0.0').inputValue(),long)
        assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),320,'nested menu overflow')
        await button('Move out one level','انتقال به سطح بالاتر').first().press('Enter')
        await focus('0.1')
        await button('Move up','انتقال به بالا').nth(1).press('Enter')
        await focus('0.0')
        assert.equal(await field('0.0.0').inputValue(),long)
        await button('Add menu','افزودن فهرست').press('Enter')
        await focus('1')
        await field('1').fill('روابط عمومی')
        await page.locator('[data-navigation] select').last().selectOption('footer')
        await button('Move up','انتقال به بالا').last().press('Enter')
        await focus('0')
        assert.equal(await page.locator('[data-navigation] select').first().inputValue(),'footer')
        assert.equal(await field('1.0.0').inputValue(),long)
        await button('Remove menu and links','حذف فهرست و پیوندهای آن').first().press('Enter')
        await focus('0')
        await button('Remove menu and links','حذف فهرست و پیوندهای آن').press('Enter')
        await focus('new')
      }
      if(screen==='sites'){
        assert.equal(await page.locator('button.admin-site').count(),0,'Single site has no dropdown')
        current.sites.push({...ctx,id:'other',public_address:'https://site.test/journal',enabled:true,manage_url:management+'?site=other'})
        await page.reload()
        await page.locator('.admin-menu-toggle').click()
        const trigger=page.locator('dialog[open] button.admin-site')
        await trigger.press('Enter')
        assert.equal(await page.locator('#mobile-switch-sites a').count(),2)
        await page.keyboard.press('Escape')
        assert.equal(await trigger.getAttribute('aria-expanded'),'false')
        await page.keyboard.press('Escape')
      }
      if(screen==='overview'){
        assert.equal(await page.locator('button.admin-site').count(),0)
        await page.locator('.admin-user .avatar-trigger').click()
        assert.equal(await page.locator('.avatar-grid button').count(),24)
        await page.locator('.avatar-grid button').last().click()
        assert.equal(await page.locator('.avatar-grid button').last().getAttribute('aria-pressed'),'true')
        await page.keyboard.press('Escape')
        assert.ok(await page.locator('.admin-mobile-site').evaluate(el=>{
          const child=el.querySelector('bdi'),original=child.textContent
          child.textContent='site.test/'+'nested/'.repeat(12)+'final'
          const fits=el.scrollWidth<=el.clientWidth&&document.documentElement.scrollWidth===innerWidth
          child.textContent=original
          return fits
        }))
        await page.locator('.admin-menu-toggle').click()
        await page.locator('.admin-drawer[open]').waitFor()
        await page.keyboard.press('Escape')
        await page.locator('.admin-drawer[open]').waitFor({state:'hidden'})
      }
      if(screen==='media'){
        uploadState='delayed'
        const started=new Promise(resolve=>{signalUpload=resolve})
        await page.locator('.admin-heading .admin-primary').click()
        await page.locator('dialog input[type=file]').setInputFiles({name:'slow.png',mimeType:'image/png',buffer:Buffer.from('fixture')})
        await page.locator('dialog form .admin-primary').click()
        await page.locator('dialog .admin-primary:disabled').waitFor()
        const ids=await page.locator('dialog details').textContent()
        await page.getByRole('dialog').getByRole('button',{name:locale==='fa'?'بستن':'Close',exact:true}).tap()
        const resume=page.locator('.admin-notice-warning .admin-primary')
        await resume.tap()
        assert.equal(await page.locator('dialog details').textContent(),ids)
        assert.ok(await page.locator('dialog .admin-primary').isDisabled())
        await page.keyboard.press('Escape')
        await resume.waitFor()
        await started
        releaseUpload()
        await resume.tap()
        await page.locator('dialog .admin-primary:enabled').waitFor()
        assert.equal(await page.locator('dialog details').textContent(),ids)
        await page.keyboard.press('Escape')
        // A rejected version must never be submitted as a version of another asset.
        current.media_rows={items:['A','B'].map(id=>({media_id:id,source_id:id+'-head',filename:id+'.png',format:'png',...readyImage(1,1,10)})),next:null}
        await page.reload()
        const manage=page.getByRole('button',{name:locale==='fa'?'مدیریت':'Manage',exact:true})
        const add=page.getByRole('button',{name:locale==='fa'?'بارگذاری تصویر':'Upload image',exact:true})
        await manage.first().click()
        await page.getByRole('heading',{name:'A.png'}).waitFor()
        await add.click()
        uploadState='conflict'
        const conflict=new Promise(resolve=>{signalUpload=resolve})
        await page.locator('dialog input[type=file]').setInputFiles({name:'only-a.png',mimeType:'image/png',buffer:Buffer.from('fixture')})
        await page.locator('dialog form .admin-primary').click()
        await conflict
        await page.keyboard.press('Escape')
        await resume.waitFor()
        releaseUpload()
        await page.getByRole('button',{name:locale==='fa'?'بازگشت به رسانه‌ها':'Back to Media'}).click()
        await manage.last().click()
        await page.getByRole('heading',{name:'B.png'}).waitFor()
        await add.click()
        await page.locator('dialog form .admin-primary').waitFor()
        assert.ok(await page.locator('dialog form .admin-primary').isDisabled(),'Asset B must require a fresh file')
        assert.ok(!(await page.locator('dialog[open]').innerText()).includes('only-a.png'))
        await page.keyboard.press('Escape')
        uploadState=undefined
      }
      if(screen==='posts'){
        await page.locator('.admin-top-actions button[aria-haspopup=dialog]').first().click()
        await page.locator('dialog [role=status]').filter({hasText:/first publication|اولین انتشار/}).waitFor()
        await page.keyboard.press('Escape')
        assert.equal(applied,undefined)
        const calendar=page.getByRole('button',{name:locale==='fa'?'تقویم':'Calendar',exact:true})
        await calendar.click()
        const when=page.locator('time[datetime="2027-01-31T20:45:00Z"]')
        await when.waitFor()
        assert.equal(await page.locator('input[type=month]').inputValue(),'2027-02')
        assert.equal(await when.evaluate(e=>e.closest('div').querySelector('time').dateTime),'2027-02-01')
        await calendar.click()
        // Chromium can commit an IME composition without another input event.
        const search=page.locator('.admin-filter input')
        const ime=await page.context().newCDPSession(page)
        await search.focus()
        const text='تصویر'
        await ime.send('Input.imeSetComposition',{text,selectionStart:text.length,selectionEnd:text.length})
        await ime.send('Input.insertText',{text})
        await ime.detach()
        await page.waitForURL(url=>url.searchParams.get('search')===text)
        await page.locator('.admin-empty').waitFor()
        await page.locator('.admin-filter input').fill('absent')
        await page.locator('.admin-filter input').press('Enter')
        await page.locator('.admin-empty').waitFor()
        await page.locator('.admin-filter input').fill('/one')
        await page.locator('.admin-filter input').press('Enter')
        await page.locator('.admin-content-table').waitFor()
        await page.locator('.admin-filter select').selectOption('pending')
        await page.locator('.admin-empty').waitFor()
      }
      if(screen==='publication'){
        assert.match(await page.locator('.admin-publication-status').innerText(),/first publication|اولین انتشار/)
        await page.locator('.admin-publication-status .admin-primary').click()
        assert.equal(applied,undefined)
        await page.keyboard.press('Escape')
        assert.equal(applied,undefined)
        await page.locator('.admin-publication-status .admin-primary').click()
        await page.locator('dialog[open] .admin-primary').click()
        await page.locator('dialog[open]').waitFor({state:'hidden'})
        await page.locator('.admin-publication-status [role=status]').waitFor()
        assert.equal(applied.expected_dependencies,'dependencies')
        assert.equal(applied.expected_intent,'intent')
        assert.equal(applied.expected_generation,null)
        applied=undefined
      }
      if(screen!=='editor')continue
      for(const dir of ['rtl','ltr','auto']){
        await page.locator('#editorial-content-direction').selectOption(dir)
        const expected=dir==='auto'?current.direction:dir
        assert.deepEqual(await page.locator('.editorial-document').evaluate(el=>
          [getComputedStyle(el,'::before').direction,getComputedStyle(el.firstElementChild).direction]),[expected,expected])
      }
      const title=page.locator('.admin-editor-title')
      assert.equal(await title.evaluate(el=>getComputedStyle(el).borderWidth),'0px')
      await title.fill('Draft title')
      await page.locator('.editorial-document').fill('Unsaved text')
      assert.equal(await page.locator('.editorial-document p').first().evaluate(el=>getComputedStyle(el).direction),'ltr')
      async function upload(state){
        uploadState=state
        await page.locator('.editorial-toolbar [aria-haspopup=dialog]').click()
        await page.locator('dialog .admin-empty').waitFor()
        await page.locator('dialog .admin-primary').click()
        const close=page.getByRole('dialog').getByRole('button',{name:locale==='fa'?'بستن':'Close',exact:true})
        for(const width of [1366,320]){
          await page.setViewportSize({width,height:900})
          assert.ok(await close.evaluate(el=>{
            const range=document.createRange()
            range.selectNodeContents(el)
            const dialog=el.closest('dialog')
            return range.getClientRects().length===1 && dialog.scrollWidth<=dialog.clientWidth
          }),locale+' upload close button at '+width)
        }
        await page.locator('dialog input[type=file]').setInputFiles({name:'image.png',mimeType:'image/png',buffer:Buffer.from('fixture')})
        if(state==='failed'){
          const name=page.locator('dialog form input:not([type])')
          stallLibrary=true
          await name.fill('renamed.png')
          await page.keyboard.press('Escape')
          await page.locator('.editorial-toolbar [aria-haspopup=dialog]').click()
          assert.equal(await name.inputValue(),'renamed.png')
          await page.locator('dialog .admin-primary:not(:disabled)').waitFor()
          stallLibrary=false
        }
        await page.locator('dialog .admin-primary').click()
      }
      await upload('failed')
      await page.locator('dialog .admin-notice[role=status]').waitFor()
      assert.equal(await page.locator('dialog form').count(),0)
      await page.keyboard.press('Escape')
      await page.locator('.admin-notice-warning .admin-text-link').click()
      uploadState='stall'
      await page.locator('dialog .admin-primary').click()
      await page.locator('dialog .admin-primary:disabled').waitFor()
      const retainedIdentity=await page.locator('dialog details bdi').textContent()
      await page.getByRole('dialog').getByRole('button',{name:locale==='fa'?'بستن':'Close',exact:true}).tap()
      await page.locator('.admin-notice-warning .admin-text-link').tap()
      assert.equal(await page.locator('dialog details bdi').textContent(),retainedIdentity)
      uploadState='prepare'
      await page.locator('dialog .admin-primary').tap()
      await page.locator('dialog form').waitFor()
      await page.keyboard.press('Escape')
      await upload('uncertain')
      await page.locator('dialog .admin-primary:not(:disabled)').waitFor()
      uploadState='rejected-replay'
      await page.locator('dialog .admin-primary').click()
      await page.locator('dialog .admin-actions button:last-child:not(:disabled)').click()
      await page.locator('dialog input[type=file]').setInputFiles({name:'replacement.png',mimeType:'image/png',buffer:Buffer.from('replacement')})
      assert.equal(await title.inputValue(),'Draft title')
      assert.match(await page.locator('.editorial-document').innerText(),/Unsaved text/)
      uploadState='uncertain'
      await page.locator('dialog .admin-primary').click()
      await page.locator('dialog .admin-primary:not(:disabled)').waitFor()
      await page.keyboard.press('Escape')
      await page.locator('.admin-notice-warning .admin-text-link').click()
      await page.locator('dialog .admin-primary').click()
      populated=true
      await page.locator('dialog form .admin-secondary').click()
      await page.locator('dialog article').first().waitFor()
      await page.locator('dialog .admin-media-grid + button').click()
      await page.locator('dialog article[aria-label="other.png"]').waitFor()
      await page.locator('dialog article').first().locator('button.admin-secondary').first().click()
      populated=false
      await page.locator('dialog form input:not([type])').fill('Image description')
      await page.locator('dialog .admin-primary').click()
      const image=page.locator('.editorial-document img')
      await image.waitFor()
      assert.equal(await image.getAttribute('alt'),'Image description')
      assert.equal(new URL(await image.getAttribute('src')).searchParams.get('source'),uploaded.source_id)
      assert.equal(await title.inputValue(),'Draft title')
      assert.match(await page.locator('.editorial-document').innerText(),/Unsaved text/)
      assert.equal(await page.locator('#editorial-route').inputValue(),'draft-title')
      const block=name=>page.locator('[data-block-action="'+name+'"]')
      async function insert(name){
        await block('insert').click()
        await block('block_'+name).click()
      }
      const caption=page.getByLabel(locale==='fa'?'زیرنویس تصویر':'Image caption',{exact:true})
      await caption.fill('تصویر اول')
      assert.equal(await page.locator('.editorial-document figcaption').textContent(),'تصویر اول')
      populated=true
      await insert('gallery')
      for(const description of ['First','Second']){
        if(description==='Second')await block('block_add_image').click()
        await page.locator('dialog article').first().locator('button.admin-secondary').first().click()
        await page.locator('dialog form input:not([type])').fill(description)
        await page.locator('dialog .admin-primary').click()
        const selected=page.locator('.achrix-gallery figure.ProseMirror-selectednode')
        await selected.locator('img[alt="'+description+'"]').waitFor()
        assert.equal(await caption.inputValue(),'')
        await caption.fill('Caption '+description)
        assert.equal(await selected.locator('figcaption').textContent(),'Caption '+description)
      }
      populated=false
      assert.deepEqual(await page.locator('.achrix-gallery figcaption').allTextContents(),['Caption First','Caption Second'])
      await insert('table')
      await block('block_add_row').click()
      await block('block_add_column').click()
      assert.equal(await page.locator('.editorial-document tr').count(),3)
      assert.equal(await page.locator('.editorial-document th').count(),3)
      await insert('code')
      await page.locator('.editorial-document pre').click()
      await page.keyboard.insertText('<script> &')
      assert.equal(await page.locator('.editorial-document code').textContent(),'<script> &')
      await insert('contents')
      await page.locator('.editorial-document nav.achrix-contents').waitFor()
      await insert('button')
      await page.locator('.editorial-toolbar form input[dir=auto]').fill('خواندن')
      await page.locator('.editorial-toolbar form input[dir=ltr]').fill('/read')
      await page.locator('.editorial-toolbar form button').first().click()
      assert.equal(await page.locator('.editorial-document .achrix-button').textContent(),'خواندن')
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),320)
    }
    current={...props('pages',locale),new_content_id:'page',schema_version:1,new_document:{type:'doc',content:[{type:'paragraph'}]},page_templates:{wide:'Wide'}}
    await page.goto(management+'?view=pages&new=1')
    const pageTitle=page.locator('.admin-editor-title')
    const permalink=page.locator('#editorial-route')
    await pageTitle.fill('A new._Page--2')
    assert.equal(await permalink.inputValue(),'a-new-page-2')
    assert.match(await page.locator('#editorial-route-help').innerText(),locale==='fa'?/فارسی/:/Persian/)
    await permalink.fill('آموزش/صفحه-۲')
    await pageTitle.fill('A new page')
    assert.equal(await permalink.inputValue(),'آموزش/صفحه-۲')
    await page.locator('#editorial-template').selectOption('wide')
    await page.locator('#editorial-byline').fill('نام نویسنده')
    populated=true
    await page.locator('.admin-editor-details button[aria-haspopup=dialog]').click()
    await page.locator('dialog article').first().locator('button.admin-secondary').first().click()
    await page.locator('dialog form input:not([type])').fill('Cover')
    await page.locator('dialog .admin-primary').click()
    await page.locator('.admin-editor-details img[alt=Cover]').waitFor()
    await page.locator('#editorial-description').fill('Original summary')
    const seo=page.locator('#editorial-seo')
    const preview=seo.getByRole('figure',{name:locale==='fa'?'پیش‌نمایش جست‌وجو و اشتراک‌گذاری':'Search and sharing preview'})
    await seo.locator('summary').click()
    await preview.locator('img[alt=Cover]').waitFor()
    assert.match(await preview.innerText(),/A new page/)
    assert.match(await preview.innerText(),/Original summary/)
    await seo.locator('input[dir=auto]').fill('عنوان <SEO>')
    await seo.locator('textarea').fill('Social & search')
    const preferred=seo.locator('#editorial-canonical')
    await preferred.fill('javascript:alert(1)')
    await seo.getByRole('alert').waitFor()
    assert.equal(await preferred.getAttribute('aria-invalid'),'true')
    await preferred.fill('https://example.test/preferred')
    await seo.getByRole('checkbox').check()
    assert.match(await preview.innerText(),/عنوان <SEO>/)
    assert.match(await preview.innerText(),/https:\/\/example.test\/preferred/)
    assert.equal(await pageTitle.inputValue(),'A new page')
    assert.equal(await page.locator('#editorial-description').inputValue(),'Original summary')
    assert.equal(await permalink.inputValue(),'آموزش/صفحه-۲')
    await seo.locator('button[aria-haspopup=dialog]').click()
    await page.locator('dialog article').first().locator('button.admin-secondary').first().click()
    await page.locator('dialog form input:not([type])').fill('Social card')
    await page.locator('dialog .admin-primary').click()
    await preview.locator('img[alt="Social card"]').waitFor()
    populated=false
    await page.locator('.editorial-document').fill('After selection')
    const save=page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='content-save')
    await page.locator('.admin-editor-actions button').first().click()
    const savedResponse=await save
    assert.equal(JSON.parse(savedResponse.request().postDataJSON().draft_json).route,'/آموزش/صفحه-۲')
    assert.equal(savedDocument.attrs.pageTemplate,'wide')
    assert.equal(savedDocument.attrs.byline,'نام نویسنده')
    assert.equal(savedDocument.attrs.featuredImage.sourceRevision,uploaded.source_id)
    assert.equal(savedDocument.attrs.featuredImage.alt,'Cover')
    const seoFields={title:'عنوان <SEO>',description:'Social & search',canonical:'https://example.test/preferred',noindex:true,
      socialImage:{mediaId:uploaded.media_id,sourceRevision:uploaded.source_id,alt:'Social card'}}
    assert.deepEqual(savedDocument.attrs.seo,seoFields)
    assert.match(JSON.stringify(savedDocument.content),/After selection/)
    assert.doesNotMatch(JSON.stringify(savedDocument.content),/mediaReference/)
    current={...props('pages',locale),page_templates:{wide:'Wide'},open_revision:{...row,kind:'page',content_id:'page',revision_id:'head',document:savedDocument,
      publication:{active_revision:null,intended_revision:null},language:'en',direction:'auto',description:'',created_at:row.modified_at}}
    await page.goto(management+'?view=pages&content=page')
    await page.locator('.editorial-document').waitFor()
    assert.equal(await page.locator('#editorial-template').inputValue(),'wide')
    assert.equal(await page.locator('#editorial-byline').inputValue(),'نام نویسنده')
    await page.locator('.admin-editor-details img[alt=Cover]').waitFor()
    await seo.locator('summary').click()
    await preview.locator('img[alt="Social card"]').waitFor()
    assert.equal(await preferred.inputValue(),seoFields.canonical)
    assert.equal(await seo.getByRole('checkbox').isChecked(),true)
    await page.locator('.editorial-document').fill('Edited again')
    const secondSave=page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='content-save')
    await page.locator('.admin-editor-actions button').first().click()
    await secondSave
    assert.equal(savedDocument.attrs.pageTemplate,'wide')
    assert.equal(savedDocument.attrs.byline,'نام نویسنده')
    assert.equal(savedDocument.attrs.featuredImage.sourceRevision,uploaded.source_id)
    assert.match(JSON.stringify(savedDocument.content),/Edited again/)
    assert.deepEqual(savedDocument.attrs.seo,seoFields)
    await seo.getByRole('button',{name:locale==='fa'?'استفاده از تصویر پیش‌فرض':'Use default image'}).click()
    await preview.locator('img[alt=Cover]').waitFor()
    await page.locator('.admin-editor-details button.admin-text-link').filter({hasText:locale==='fa'?'حذف تصویر شاخص':'Remove featured image'}).click()
    assert.equal(await page.locator('.admin-editor-details img').count(),0)
    const image={media_id:'a',source_id:'v1',format:'png',filename:'a.png',byte_count:1024}
    current={...props('media',locale),media_rows:{...empty,items:[
      {...image,...readyImage(12,10,1024)},{...image,media_id:'b',filename:'b.png',width:null,height:null,optimizing:false,optimization_failed:false,outputs:[],processing_error:'media_processing_failed'},
    ]}}
    await page.goto(management+'?view=media')
    await page.locator('.admin-asset img').waitFor()
    const heights=await page.locator('.admin-asset > [role=group]').evaluateAll(items=>items.map(el=>el.clientHeight))
    assert.ok(heights.length===2&&heights[0]>0&&heights[0]===heights[1],locale+' media tile alignment')

    // Keep the keyboard on the non-destructive choice during inline confirmation.
    const expiry='2027-01-02T03:04:05Z'
    current={...props('settings',locale),scope:'control',target_kind:'control',editorial_context:null,
      integration_settings:{enabled:true,clients:[],cimd_https:'disabled',file_https:'trusted'},connections:[{id:'one',client_id:'client',resource:management+'/mcp',
        scope:'content:read',expires_at:expiry,pending:false}]}
    await page.goto(management+'?view=settings')
    const disconnect=page.getByRole('button',{name:locale==='fa'?'قطع اتصال':'Disconnect',exact:true})
    await disconnect.waitFor()
    assert.equal(await page.locator('section.admin-card:visible').filter({has:disconnect}).count(),1)
    const networkHelp=await page.locator('main').innerText()
    assert.match(networkHelp,locale==='fa'?/همهٔ سایت‌های فعال فعلی و آینده.*اتصال مستقیم سایت خاموش/:/discover all current and future active sites.*direct site connections are off/)
    assert.match(networkHelp,locale==='fa'?/فقط مدیران Control.*مجوزهای دلخواه شبکه/:/Only Control administrators.*choose and approve/)
    assert.match(networkHelp,locale==='fa'?/نشانی‌های منتخب/:/Selected origins/)
    await page.getByText(locale==='fa'?'راهنمای تنظیم اتصال':'How to set up a connection',{exact:true}).click()
    await page.getByText('ACHRIX_FILE_HTTPS',{exact:true}).waitFor()
    await page.getByText('ACHRIX_CIMD_HTTPS',{exact:true}).waitFor()
    await disconnect.press('Enter')
    await page.locator('main [role=alert]').waitFor()
    const cancel=page.getByRole('button',{name:locale==='fa'?'انصراف':'Cancel',exact:true})
    assert.ok(await cancel.evaluate(el=>el===document.activeElement))
    await page.keyboard.press('Enter')
    assert.ok(await disconnect.evaluate(el=>el===document.activeElement))
    const time=page.locator('time')
    assert.equal(await time.getAttribute('datetime'),expiry)
    assert.equal(await time.innerText(),await page.evaluate(({locale,expiry})=>
      new Date(expiry).toLocaleString(locale,{dateStyle:'medium',timeStyle:'long'}),{locale,expiry}))
    const saved=props('posts',locale)
    saved.open_revision={...row,content_id:'post',revision_id:'head',document:{type:'doc',content:[{type:'paragraph'}]},
      publication:{active_revision:null,intended_revision:null},language:'en',direction:'auto',description:'',created_at:row.modified_at}
    current={...saved,editorial_context:{...ctx,can_media:false,can_select_media:false,can_edit:false,can_publish:false}}
    await page.goto(management+'?view=posts&content=post')
    await page.locator('.editorial-document').waitFor()
    assert.equal(await page.locator('.admin-editor-title').isEditable(),false)
    assert.equal(await page.locator('.editorial-toolbar').count(),0)
    for(const intended_revision of [null,'head']){
      current={...saved,open_revision:{...saved.open_revision,publication:{active_revision:null,intended_revision}}}
      selection=undefined;applied=undefined
      await page.goto(management+'?view=posts&content=post')
      const here=page.url()
      await page.locator('.editorial-document').evaluate(el=>window.editorBefore=el)
      const finished=page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='publication-apply')
      await page.locator('.admin-editor-actions .admin-primary').click()
      await finished
      await page.waitForFunction(()=>!Object.keys(sessionStorage).some(k=>k.startsWith('["achrix.publication"')))
      assert.equal(selection,undefined)
      assert.deepEqual(applied.direct,{content_id:'post',revision_id:'head'})
      assert.equal(applied.expected_intent,'intent')
      assert.equal(applied.expected_dependencies,'dependencies')
      assert.equal(applied.expected_generation,null)
      assert.equal(page.url(),here)
      assert.equal(await page.locator('dialog[open]').count(),0)
      assert.ok(await page.locator('.editorial-document').evaluate(el=>el===window.editorBefore))
    }
    const label=key=>current.language_sources[0].source.split('\n').find(line=>line.startsWith(key+' = ')).slice(key.length+3).trim()
    for(const status of ['not_configured','unpublished','confirmed']){
      current=props('overview',locale)
      Object.assign(current.overview.publication,{status,renderer_pending:true,origin_pending:true,settings_pending:status==='unpublished'})
      current.post_schedules={post:{state:'scheduled',publish_at:'2027-01-01T12:00:00Z',time_zone:'Asia/Tehran',revision_id:'older'}}
      await page.goto(management+'?view=overview')
      await page.getByText(label('overview_publication_'+status),{exact:true}).first().waitFor()
      for(const change of ['renderer','origin','settings']){
        const expected=change==='settings'?status==='unpublished':status==='confirmed'
        assert.equal(await page.getByText(label('overview_dependency_'+change),{exact:true}).count(),expected?1:0)
      }
      await page.getByText(label('daily_editor_older_revision'),{exact:true}).waitFor()
      await page.locator('.admin-recent-table').getByText(/Asia\/Tehran/).waitFor()
    }
    applied=undefined
    current={...props('publication',locale),publication_review:{...publication,renderer_pending:true,robots,affected_articles:1}}
    await page.goto(management+'?view=publication')
    const applyAll=page.locator('.admin-publication-status .admin-primary')
    assert.match(await applyAll.innerText(),/all|همه/)
    await applyAll.click()
    await page.keyboard.press('Escape')
    assert.equal(applied,undefined)
    current=saved
    // A response arriving after another request owns the recovery slot
    // must leave that newer request intact, including after reload.
    selection=undefined;applied=undefined
    await page.goto(management+'?view=posts&content=post')
    let release
    delayApply=new Promise(resolve=>{release=resolve})
    const sent=page.waitForRequest(r=>new URL(r.url()).searchParams.get('action')==='publication-apply')
    await page.locator('.admin-editor-actions .admin-primary').click()
    const original=JSON.parse((await sent).postDataJSON().draft_json)
    const key=JSON.stringify(['achrix.publication',ctx.site,ctx.actor_key])
    const newer={...original,operation_id:'later-request'}
    assert.deepEqual(await page.evaluate(k=>JSON.parse(sessionStorage.getItem(k)),key),original)
    await page.evaluate(([k,v])=>sessionStorage.setItem(k,JSON.stringify(v)),[key,newer])
    const refreshed=page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='content-observation')
    release()
    await refreshed
    delayApply=undefined
    await page.reload()
    assert.deepEqual(await page.evaluate(k=>JSON.parse(sessionStorage.getItem(k)),key),newer)
    await page.evaluate(k=>sessionStorage.removeItem(k),key)
    selection=undefined;applied=undefined
    console.log(locale,'admin layouts and workflows passed')
  }
  assert.deepEqual(errors,[])
}
// Exercise client-side transitions against the real build, with isolated API fixtures.
async function recovery(browser,id,locale){
  const page=await browser.newPage()
  const rtl=locale==='fa'
  if(rtl)await page.setViewportSize({width:390,height:844})
  page.setDefaultTimeout(6500)
  const errors=[],actions=[]
  page.on('pageerror',e=>errors.push(e))
  const started=deferred()
  const release=deferred()
  function deferred(){
    let resolve
    const promise=new Promise(done=>{resolve=done})
    return {promise,resolve}
  }
  const applies=[]
  let reviews=0,body,savedTheme
  try{
    // Drain the response handler and any follow-up requests it schedules.
    const settle=()=>page.waitForFunction(async()=>{
      await new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(()=>done())))
      return window.inFlight===0
    })
    await page.addInitScript(()=>{
      const fetch=window.fetch
      window.inFlight=0
      window.fetch=async(...args)=>{
        window.inFlight++
        try{
          const result=await fetch(...args)
          await result.clone().text()
          return result
        }finally{window.inFlight--}
      }
    })
    if(id==='U3')await page.addInitScript(()=>{
      const original=Storage.prototype.setItem
      Storage.prototype.setItem=function(key,value){
        if(this===sessionStorage&&key.includes('achrix.publication'))throw new Error('Storage unavailable')
        return original.call(this,key,value)
      }
    })
    await page.route('**/*',async route=>{
      const req=route.request(),url=new URL(req.url()),action=url.searchParams.get('action')
      if(Object.values(manifest).some(asset=>'/'+asset.file===url.pathname))
        return route.fulfill({path:'public/build'+url.pathname})
      if(url.origin!==new URL(management).origin)return route.abort()
      if(action){
        actions.push(action)
        if(id==='U4-csrf'&&action==='workspace-session'){started.resolve();await release.promise}
        if(action==='workspace-session')return route.fulfill({json:{csrf:'test'}})
        if(action==='theme-view'&&savedTheme)return route.fulfill({json:savedTheme})
        if(action==='theme-save'){body=req.postDataJSON().draft_json;started.resolve()}
        if(action==='publication-apply'){
          const exact=JSON.parse(req.postDataJSON().draft_json)
          applies.push(exact)
          if(applies.length===1)return route.abort()
          return route.fulfill({json:{operation_id:exact.operation_id,state:'confirmed',generation:'qa'}})
        }
        if(action==='publication-review'){
          if(id==='U4'||id==='U4-theme'){started.resolve();await release.promise}
          if(id==='U3'&&++reviews===1)return route.fulfill({status:503,json:{}})
          return route.fulfill({json:{...publication,resume_operation:null}})
        }
        return route.fulfill({status:422,json:{}})
      }
      const current=props(url.searchParams.get('view')||'overview',locale)
      Object.assign(current.public_settings,{selected_revision:'r1',head_revision:'r1',intended_revision:null})
      if(id==='U2-copy'||id==='U2-compare'){
        current.theme_view.settings_json='{"qa":9007199254740993}'
        current.theme_view.builtin.settings={qa:9007199254740992}
      }
      Object.assign(current.theme_view.builtin,{assets:{},description:'',sources:{'head.html':'','header.html':'','body.html':'','footer.html':'','site.css':'','site.js':'',layouts:{},parts:{}}})
      if(id==='U2-compare'){
        savedTheme=current.theme_view
        savedTheme.head_revision='r1'
        savedTheme.revision={id:'r1',theme_id:'t1',source:savedTheme.builtin,created_at:row.modified_at,actor_key:'qa',digest:'abc'}
        savedTheme.builtin=null
      }
      const initial={component:'Management',props:current,url:url.pathname+url.search,version:'test'}
      if(req.headers()['x-inertia'])return route.fulfill({headers:{'X-Inertia':'true'},json:initial})
      return route.fulfill({contentType:'text/html',body:`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/${css}"><script data-page="app" type="application/json">${JSON.stringify(initial)}</script><div id="app"></div><script type="module" src="/${script}"></script>`})
    })
    const button=name=>page.getByRole('button',{name,exact:true}).first()
    if(id==='U1'||id.startsWith('U4')){
      await page.goto(management)
      if(rtl)await page.locator('.admin-menu-toggle').click()
      if(id==='U4-theme'){
        await page.locator('a[href*="view=themes"]:visible').first().click()
        await button(rtl?'باز کردن قالب: قالب داخلی':'Open theme: Built-in theme').click()
      }else{
        await page.locator('a[href*="view=settings"]:visible').first().click()
        await page.locator('.admin-settings').waitFor()
      }
      if(id==='U1'){
        await page.locator('input[value="Title"]').first().fill('Unsaved QA')
        await page.locator('input[value="Unsaved QA"]').waitFor()
      }else{
        await button(rtl?'انتخاب نسخهٔ ذخیره‌شده':'Select saved revision').click()
        await Promise.race([started.promise,page.waitForTimeout(4500).then(()=>{throw new Error('missing request')})])
      }
      await page.goBack()
      if(id==='U4-theme')await button(rtl?'باز کردن قالب: قالب داخلی':'Open theme: Built-in theme').waitFor()
      else await page.locator('.admin-metrics').waitFor()
      if(id==='U1'){
        await page.goForward()
        await page.locator('.admin-settings').waitFor()
        assert.equal(await page.locator('input[value="Unsaved QA"]').count(),1,'settings draft lost')
      }else{
        // Navigation may abort the review before any response arrives.
        release.resolve()
        await settle()
        assert.ok(!actions.some(a=>['public-settings-select','theme-select'].includes(a)),'selection dispatched after exit')
      }
    }else if(id==='U2-compare'){
      await page.goto(management+'?view=themes&theme=t1')
      await page.locator('button[title=settings]').click()
      await button(rtl?'مقایسه با نسخهٔ جاری':'Compare with current revision').click()
      const cols=page.locator('pre').filter({hasText:'"qa"'})
      await cols.nth(1).waitFor()
      for(const value of ['9007199254740993','9007199254740992']){
        await page.locator('textarea').first().fill('{"qa":'+value+'}')
        assert.deepEqual((await cols.allTextContents()).map(v=>v.match(/\d{16}/)?.[0]),[value,'9007199254740993'])
      }
    }else if(id.startsWith('U2')){
      await page.goto(management+'?view=themes')
      await page.getByRole('button',{name:rtl?/ایجاد رونوشت/:/Create copy/}).first().click()
      await page.locator('button[title=settings]').click()
      if(id==='U2')await page.locator('textarea').first().fill('{"qa":9007199254740993}')
      else await page.locator('input[value^="Theme"]').first().fill('Changed name')
      await button(rtl?'ذخیرهٔ پیش‌نویس':'Save draft').click()
      await Promise.race([started.promise,page.waitForTimeout(4500).then(()=>{throw new Error('missing request')})])
      // Chromium exposes the original token even when JS rounds the value.
      const token=await page.evaluate(raw=>JSON.parse(raw,(key,value,context)=>
        key==='qa'?{type:typeof value,source:context.source}:value
      ).source.settings.qa,body)
      assert.deepEqual(token,{type:'number',source:'9007199254740993'})
    }else{
      await page.goto(management+'?view=publication')
      await button(rtl?/^انتشار/:/^Publish (now|all)/).click()
      await page.getByRole('dialog').getByRole('button',{name:rtl?/^انتشار/:/^Publish/}).click()
      const retry=button(rtl?'تکرار دقیق درخواست':'Retry exact request')
      await retry.waitFor()
      const counts=[]
      for(let i=0;i<2;i++){
        const response=page.waitForResponse(r=>r.url().includes('action=publication-review'))
        await button(rtl?'تازه‌سازی مرور':'Refresh review').click()
        await (await response).finished()
        await settle()
        counts.push(await retry.count())
      }
      assert.deepEqual(counts,[1,1],'exact retry lost')
      assert.equal(applies.length,1)
      assert.match(applies[0].operation_id,/^[0-9a-f-]{36}$/i)
      // A completed session fetch can still be decoding its JSON before
      // the actual retry POST starts. Observe that response explicitly.
      const applied=page.waitForResponse(r=>r.request().method()==='POST'&&new URL(r.url()).searchParams.get('action')==='publication-apply')
      await retry.click()
      await (await applied).finished()
      await retry.waitFor({state:'detached'})
      await settle()
      assert.deepEqual(applies,[applies[0],applies[0]])
      assert.equal(await retry.count(),0)
    }
    assert.deepEqual(errors,[])
  }finally{release.resolve();await page.close()}
}

async function regressions(browser){
  const failed=[]
  for(const locale of ['en','fa'])for(const id of ['U1','U2','U2-copy','U2-compare','U3','U4','U4-theme','U4-csrf']){
    try{await recovery(browser,id,locale);console.log(locale,id,'PASS')}
    catch(error){failed.push(locale+' '+id);console.error(locale,id,error.message.slice(0,220))}
  }
  assert.deepEqual(failed,[])
}

async function enrollment(browser,locale){
  const rtl=locale==='fa'
  const page=await browser.newPage({viewport:{width:rtl?320:1280,height:720}})
  page.setDefaultTimeout(5000)
  const current={...props('sites',locale),scope:'control',target_kind:'control',csrf:'fixture',control_actor_key:'fixture-control',
    sites:[{...ctx,id:'site',enabled:true,manage_url:management}]}
  delete current.editorial_context
  const target={site_id:'10000000-0000-4000-8000-000000000002',data_pool_id:'pool-B',data_placement:'dedicated',
    media_pool_id:'photos',media_placement:'shared',publication:true}
  const other={...target,site_id:'10000000-0000-4000-8000-000000000003',data_placement:'shared',
    data_pool_id:'pool-A',media_pool_id:null,media_placement:'private',publication:false}
  const input={site_id:target.site_id,public_url:'https://site.test/news',management_url:'https://manage.test/news',preview_url:'https://preview.test'}
  const errors=[],applied=[],checked=[]
  let options=0,refreshed=0
  page.on('pageerror',error=>errors.push(error))
  await page.route('**/*',async route=>{
    const req=route.request(),url=new URL(req.url()),action=url.searchParams.get('action')
    if(Object.values(manifest).some(asset=>'/'+asset.file===url.pathname))
      return route.fulfill({path:'public/build'+url.pathname})
    if(action==='site-groups')return route.fulfill({json:{groups:[]}})
    if(action==='site-observation')return route.fulfill({status:503,body:''})
    if(action==='theme-view')return route.fulfill({json:current.theme_view})
    if(action==='public-settings')return route.fulfill({json:{head_revision:'chosen',intended_revision:'prior',active_revision:'prior',history:{items:[{id:'chosen',created_at:'2026-12-30T12:52:00Z'},{id:'prior',created_at:'2026-12-30T10:45:00Z'}],next:null}}})
    if(action==='workspace-session')return route.fulfill({json:{csrf:current.csrf}})
    if(action==='settings-reuse-review'||action==='public-settings-save'){
      assert.equal(req.headers()['x-achrix-workspace-actor'],current.control_actor_key)
      assert.equal(req.headers()['x-achrix-workspace-site'],input.site_id)
      const fields=JSON.parse(req.postDataJSON().draft_json)
      const settings={...current.public_settings.settings,description:'Keep destination'}
      if(action==='settings-reuse-review'){
        assert.deepEqual(fields,{source_site_id:'site',source_revision_id:'chosen'})
        return route.fulfill({json:{...fields,site_id:input.site_id,current:settings,expected_head:'before',
          proposed:{...settings,title:'Selected title',description:'Other description'}}})
      }
      assert.deepEqual(fields.settings,{...settings,title:'Selected title'})
      assert.equal(fields.expected_head,'before')
      return route.fulfill({json:{status:'saved',revision_id:fields.revision_id}})
    }
    if(action?.startsWith('site-availability-')){
      const body=JSON.parse(req.postDataJSON().draft_json)
      const row=current.sites.find(s=>s.id===input.site_id)
      assert.equal(body.site_id,row.id)
      assert.equal(body.enabled,!row.enabled)
      assert.equal(req.headers()['x-csrf-token'],current.csrf)
      if(action==='site-availability-review')return route.fulfill({json:{
        site:{site_id:row.id,public_url:row.public_address,management_url:row.management_address,enabled:row.enabled,pending_enabled:null},
        enabled:body.enabled,review_digest:'reviewed',scheduled_posts:2,publication_configured:true}})
      assert.equal(action,'site-availability-apply')
      assert.equal(body.confirm,true)
      assert.equal(body.review_digest,'reviewed')
      row.enabled=body.enabled
      return route.fulfill({json:{site_id:row.id,enabled:row.enabled,replayed:false}})
    }
    if(action?.startsWith('site-create')){
      assert.equal(req.method(),'POST')
      assert.equal(req.headers()['x-csrf-token'],current.csrf)
      const draft=JSON.parse(req.postDataJSON().draft_json)
      if(action==='site-create-options'){
        assert.deepEqual(draft,{})
        options++
        if(options===1)return route.fulfill({status:403,body:''})
        if(options===2)return route.fulfill({status:503,body:''})
        return route.fulfill({json:{targets:options===3?[]:[other,target]}})
      }
      if(action==='site-create-review'){
        checked.push(draft)
        if(checked.length===1)return route.fulfill({status:422,body:''})
        return route.fulfill({json:{input,target,review_digest:'review-'+checked.length}})
      }
      assert.equal(action,'site-create')
      applied.push(draft)
      if(applied.length===1)return route.fulfill({status:409,body:''})
      if(applied.length===2){
        current.sites.push({...ctx,id:input.site_id,public_address:input.public_url,management_address:input.management_url,enabled:true,manage_url:management+'?site='+input.site_id})
        return route.abort() // The catalog changed, but the original response was lost.
      }
      return route.fulfill({json:{registered:true,site_id:input.site_id}})
    }
    const initial={component:'Management',props:current,url:url.pathname+url.search,version:'test'}
    if(req.headers()['x-inertia']){
      refreshed++
      return route.fulfill({headers:{'X-Inertia':'true'},json:initial})
    }
    if(req.resourceType()!=='document')return route.abort()
    return route.fulfill({contentType:'text/html',body:`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/${css}"><script data-page="app" type="application/json">${JSON.stringify(initial)}</script><div id="app"></div><script type="module" src="/${script}"></script>`})
  })
  const dialog=page.getByRole('dialog')
  const button=(en,fa,scope=dialog)=>scope.getByRole('button',{name:rtl?fa:en,exact:true})
  const add=button('Add site','افزودن سایت',page)
  const resume=button('Resume adding site','ادامهٔ افزودن سایت',page)
  const review=button('Review site','بازبینی سایت')
  const register=button('Register site','ثبت سایت')
  const fields=dialog.getByRole('textbox')
  const select=dialog.getByRole('combobox')
  const fits=async()=>assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth),'Dialog must fit '+locale)
  try{
    await page.goto(management+'?view=sites')
    await add.press('Enter')
    await dialog.getByRole('alert').filter({hasText:rtl?/مجوزهای کنترل/:/Control session/}).waitFor()
    await button('Refresh','تازه‌سازی').click()
    await dialog.getByRole('alert').filter({hasText:rtl?/ثبت سایت در دسترس نیست/:/registration is unavailable/}).waitFor()
    await button('Refresh','تازه‌سازی').click()
    const domain=dialog.getByLabel(rtl?'دامنه':'Domain',{exact:true})
    await domain.waitFor()
    const copy=button('Copy command','کپی دستور')
    for(const invalid of ['-option.test','a.test;id','a.test $(id)','https://a.test/blog','a.test:88','user@a.test','127.0.0.1','a.test\\evil']){
      await domain.fill(invalid)
      assert.equal(await copy.count(),0)
    }
    await domain.fill('faß.example')
    await dialog.getByText('achrix --add-site xn--fa-hia.example',{exact:true}).waitFor()
    await domain.fill('https://Blog.Example.org/')
    await dialog.getByText('achrix --add-site blog.example.org',{exact:true}).waitFor()
    await copy.click()
    await dialog.getByRole('status').waitFor()
    assert.equal(checked.length+applied.length,0)
    await fits()
    await button('Refresh','تازه‌سازی').click()
    await button('Set up a new domain','راه‌اندازی دامنهٔ جدید').click()
    await domain.fill('وبلاگ.example')
    assert.equal(await dialog.locator('code').innerText(),'achrix --add-site xn--mgbb8fo23c.example')
    await button('Use prepared storage','استفاده از فضای آماده').click()
    await select.selectOption(target.site_id)
    await fields.first().fill('https://site.test/journal/')
    assert.equal(await fields.nth(1).inputValue(),'https://site.test/journal/management')
    await fields.nth(1).fill(input.management_url)
    await fields.first().fill(input.public_url+'/')
    assert.equal(await fields.nth(1).inputValue(),input.management_url)
    await fits()
    await review.click()
    await dialog.getByRole('alert').waitFor()
    assert.deepEqual(checked[0],{...input,public_url:input.public_url+'/',preview_url:null})
    await fields.nth(2).fill(input.preview_url)
    await review.click()
    await register.waitFor()
    await dialog.locator('dl:focus').waitFor()
    await fits()
    for(const value of [...Object.values(input),target.data_pool_id,target.media_pool_id])
      await dialog.getByText(value,{exact:true}).waitFor()
    assert.equal(applied.length,0)
    await register.click()
    await dialog.getByRole('alert').waitFor()
    assert.equal(await fields.first().inputValue(),input.public_url+'/')
    await review.click()
    await register.click()
    await button('Retry exact request','تکرار دقیق درخواست').waitFor()
    assert.deepEqual(applied,[{input,review_digest:'review-2'},{input,review_digest:'review-3'}])
    current.actor.id='another'
    await page.reload()
    await add.waitFor()
    assert.equal(await resume.count(),0)
    current.actor.id='actor'
    await page.reload()
    await resume.waitFor()
    const filter=page.locator('.admin-main input[type="search"]')
    await filter.fill('blog')
    const reads=options
    await resume.click()
    await dialog.getByText(input.public_url,{exact:true}).waitFor()
    assert.equal(applied.length,2)
    await button('Retry exact request','تکرار دقیق درخواست').click()
    await page.locator('.admin-main [role="status"]').filter({hasText:input.public_url}).waitFor()
    await add.click({trial:true})
    assert.equal(await page.locator('.admin-main article[data-site]').count(),1)
    assert.equal(await filter.inputValue(),'blog')
    const afterAdd=page.locator('.admin-main [role="status"]').filter({hasText:input.public_url})
    await button('Reuse from another site','استفاده از سایت دیگر',afterAdd).click()
    await select.first().selectOption('site')
    await button('Public site settings','تنظیمات عمومی سایت').click()
    const history=dialog.locator('select').filter({has:page.locator('option[value=chosen]')})
    await history.waitFor()
    assert.match(await history.locator('[value=chosen]').innerText(),rtl?/تازه‌ترین/:/Latest/)
    assert.match(await history.locator('[value=prior]').innerText(),rtl?/منتشرشده/:/Published/)
    await history.selectOption('chosen')
    await dialog.getByRole('checkbox',{name:rtl?'عنوان سایت':'Site title',exact:true}).check()
    await dialog.getByText('Selected title',{exact:true}).waitFor()
    await fits()
    await button('Save settings draft','ذخیرهٔ پیش‌نویس تنظیمات').click()
    await dialog.getByRole('link',{name:rtl?'باز کردن':'Open',exact:true}).waitFor()
    await button('Close','بستن').click()
    console.log(locale,'site reuse PASS')
    await filter.fill('')
    await page.locator('article[data-site="'+input.site_id+'"]').waitFor()
    assert.equal(refreshed,1)
    assert.equal(options,reads)
    assert.deepEqual(applied,[applied[0],applied[1],applied[1]])
    assert.deepEqual(checked.slice(1),Array(2).fill({...input,public_url:input.public_url+'/'}))
    await page.reload()
    await add.waitFor()
    assert.deepEqual(errors,[])
    const row=page.locator('article[data-site="'+input.site_id+'"]')
    const stop=scope=>button('Disable site','غیرفعال‌سازی سایت',scope)
    const start=scope=>button('Reactivate site','فعال‌سازی مجدد سایت',scope)
    await stop(row).click()
    await dialog.getByText(/503/).waitFor()
    await fits()
    await button('Close','بستن').click()
    assert.equal(current.sites[1].enabled,true)
    await stop(row).click()
    await stop(dialog).click()
    await start(row).click()
    await start(dialog).waitFor()
    await fits()
    await start(dialog).click()
    await stop(row).waitFor()
    assert.deepEqual(errors,[])
    console.log(locale,'site availability PASS')
    console.log(locale,'site enrollment PASS')
  }finally{await page.close()}
}


async function dailyInventory(browser,locale){
  const rtl=locale==='fa'
  const page=await browser.newPage({viewport:{width:rtl?320:1366,height:850}})
  page.setDefaultTimeout(5000)
  const ids=Array.from({length:22},(_,i)=>'10000000-0000-4000-8000-'+String(i+1).padStart(12,'0'))
  const sites=ids.map((id,i)=>({...ctx,id,enabled:i!==21,public_address:'https://blog'+i+'.test/',manage_url:management+'?site='+id}))
  const current={...props('sites',locale),scope:'control',target_kind:'control',control_actor_key:'control',sites}
  delete current.editorial_context
  const group={id:'20000000-0000-4000-8000-000000000001',name:'وبلاگ News',site_ids:[ids[20],ids[21]]}
  const early={content_id:'first',schedule_id:'early',revision_warning:null,connection_warning:null}
  const warning={...early,content_id:'second',schedule_id:'later',publish_at:'2027-01-04T10:00:00Z',revision_warning:'revision_changed'}
  const errors=[],observed=[],requests=[]
  let day=1,status=200,stall=false,stale=false,detailsStatus=200,tail=20
  const started=Promise.withResolvers(),release=Promise.withResolvers()
  const observation=id=>({
    site_id:id,observed_at:'2027-01-0'+day+'T20:29:00Z',available:true,publication_state:'confirmed',
    local_day:'2027-01-0'+day,next_day_at:'2027-01-0'+day+'T20:30:00Z',publication_zone:'Asia/Tehran',
    posted_today:day===1||id===ids[20],last_post_at:id===ids[20]?'2027-01-0'+day+'T10:00:00Z':'2027-01-01T10:00:00Z',next_schedule:id===ids[20]?early:null,
    next_scheduled_at:id===ids[20]?'2027-01-02T20:29:30Z':null,attention:id===ids[20]?1:0,pending:0
  })
  function item(site){
    const affected=site.id===ids[20],unknown=site.id===ids[19]
    return {site_id:site.id,public_url:site.public_address,observation:unknown?null:observation(site.id),
      statuses:unknown?['unknown']:affected?['posted','scheduled','warning','error']:[day===1?'posted':'missing'],
      scheduled_today:unknown?null:affected,first_warning:affected?warning:null,warning_count:unknown?null:affected?1:0}
  }
  page.on('pageerror',error=>errors.push(error))
  await page.clock.install({time:new Date('2027-01-01T20:29:00Z')})
  await page.route('**/*',async route=>{
    const req=route.request(),url=new URL(req.url()),params=url.searchParams,action=params.get('action')
    if(Object.values(manifest).some(asset=>'/'+asset.file===url.pathname))return route.fulfill({path:'public/build'+url.pathname})
    if(action?.startsWith('site-'))assert.equal(req.headers()['x-achrix-workspace-actor'],current.control_actor_key)
    if(action==='site-groups')return route.fulfill({json:{groups:[group]}})
    if(action==='site-observation'){
      observed.push(params.get('site'))
      if(params.get('details')==='1'&&detailsStatus!==200)return route.fulfill({status:detailsStatus,body:''})
      return route.fulfill({json:observation(params.get('site'))})
    }
    if(action==='site-daily'){
      const after=params.get('after'),selected=params.get('group_id')
      requests.push([selected,after])
      if(after&&status!==200)return route.fulfill({status,body:''})
      if(selected){
        assert.equal(selected,group.id)
        if(stall){started.resolve();await release.promise}
        return route.fulfill({json:{items:[item(sites[20])],next:null}})
      }
      if(after)assert.equal(after,ids[19])
      if(after&&stale){
        const expired=item(sites[20])
        expired.observation.next_day_at='2027-01-02T20:30:00Z'
        return route.fulfill({json:{items:[expired],next:null}})
      }
      return route.fulfill({json:after?{items:[item(sites[tail])],next:null}:{items:sites.slice(0,20).map(item),next:ids[19]}})
    }
    const initial={component:'Management',props:current,url:url.pathname+url.search,version:'test'}
    if(req.headers()['x-inertia'])return route.fulfill({headers:{'X-Inertia':'true'},json:initial})
    if(req.resourceType()!=='document')return route.abort()
    return route.fulfill({contentType:'text/html',body:`<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/${css}"><script data-page="app" type="application/json">${JSON.stringify(initial)}</script><div id="app"></div><script type="module" src="/${script}"></script>`})
  })
  const toggle=page.getByRole('button',{name:rtl?'بررسی امروز':'Check today',exact:true})
  const rows=page.locator('article[data-site]'),summary=page.locator('[data-daily-summary]')
  const select=page.locator('select[name=daily-status]'),groups=page.locator('select[name=site-group]')
  const count=async(status,n)=>assert.ok((await select.locator('[value='+status+']').textContent()).includes('('+n.toLocaleString(locale)+')'))
  const focus=()=>page.evaluate(()=>window.dispatchEvent(new Event('focus')))
  try{
    await page.goto(management+'?view=sites')
    await rows.nth(19).getByText(rtl?'امروز منتشر شد':'Published today',{exact:true}).waitFor()
    assert.deepEqual(new Set(observed),new Set(ids.slice(0,20)))
    assert.equal(requests.length,0)
    day=2
    await page.clock.fastForward(61000)
    await rows.first().getByText(rtl?'امروز نوشتهٔ جدیدی منتشر نشده':'No new post today',{exact:true}).waitFor()
    await toggle.press('Enter')
    await summary.waitFor()
    assert.deepEqual(requests,[[null,null],[null,ids[19]]])
    await count('all',21)
    await count('missing',19)
    await count('unknown',1)
    for(const status of ['posted','warning','scheduled','error']){
      await select.selectOption(status)
      assert.deepEqual(await rows.evaluateAll(rs=>rs.map(r=>r.dataset.site)),[ids[20]])
    }
    assert.equal(requests.length,2)
    assert.equal(await rows.locator('[data-warning="later"]').getAttribute('href'),sites[20].manage_url+'&view=posts&content=second&schedules=later')
    assert.equal(await rows.locator('[href*="schedules=early"]').count(),1)
    assert.equal(await rows.locator('[href*="schedules=attention"]').count(),1)
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth))
    await rows.getByText(rtl?'پیش‌نویس تغییر کرده':'Draft changed',{exact:true}).waitFor()
    await groups.selectOption(group.id)
    await summary.waitFor()
    await count('all',1)
    assert.deepEqual(requests.at(-1),[group.id,null])
    day=3
    await page.clock.fastForward(86400000)
    await rows.locator('time[datetime="2027-01-03"]').waitFor()
    await groups.selectOption('')
    await summary.waitFor()
    // An obsolete response for the group must not replace a newer full scan.
    stall=true
    await groups.selectOption(group.id)
    await started.promise
    await groups.selectOption('')
    await summary.waitFor()
    release.resolve()
    await count('all',21)
    status=503
    await focus()
    await page.locator('.admin-main [role=alert]').filter({hasText:rtl?/بررسی کامل نشد/:/check was incomplete/}).waitFor()
    await count('unknown',2)
    await count('missing',19)
    await select.selectOption('unknown')
    assert.equal(await rows.count(),2)
    assert.equal(await rows.locator('[data-warning]').count(),0)
    status=200
    await focus()
    await select.locator('option[value=unknown]').filter({hasText:rtl?'(۱)':'(1)'}).waitFor({state:'attached'})
    await select.selectOption('warning')
    await rows.locator('[data-warning]').waitFor()
    // A previously authorized schedule must stay hidden after a missing target.
    detailsStatus=404
    await rows.getByRole('button',{name:rtl?'جزئیات':'Details',exact:true}).click()
    await rows.waitFor({state:'detached'})
    await count('warning',0)
    await count('unknown',2)
    await select.selectOption('unknown')
    assert.equal(await rows.locator('[data-warning]').count(),0)
    detailsStatus=200
    stale=true
    await toggle.click()
    await toggle.click()
    await summary.waitFor()
    await count('warning',0)
    await count('unknown',2)
    await count('missing',19)
    stale=false
    await focus()
    await select.selectOption('warning')
    await rows.locator('[data-warning]').waitFor()
    // A different tab disables the warning site and activates a sibling.
    // Unlike a failed continuation, a complete new roster replaces it.
    sites[20].enabled=false
    sites[21].enabled=true
    tail=21
    await focus()
    await select.locator('option[value=missing]').filter({hasText:rtl?'(۲۰)':'(20)'}).waitFor({state:'attached'})
    await count('all',21)
    await count('unknown',1)
    await count('warning',0)
    await select.selectOption('missing')
    await page.locator('article[data-site="'+ids[21]+'"]').waitFor()
    assert.equal(await page.locator('article[data-site="'+ids[20]+'"]').count(),0)
    status=403
    await focus()
    await page.getByRole('alert').filter({hasText:rtl?/نشست و مجوزهای کنترل/:/Control session/}).waitFor()
    assert.equal(await rows.count(),0)
    assert.deepEqual(errors,[])
    console.log(locale,'daily publishing PASS')
  }finally{release.resolve();await page.close()}
}

chromium.launch().then(async browser=>{
  try{
    if(process.argv.includes('--recovery'))await regressions(browser)
    else{
      if(!process.argv.includes('--site-create')){
        for(const locale of ['en','fa'])await dailyInventory(browser,locale)
        if(process.argv.includes('--daily'))return
        await run(browser)
      }
      for(const locale of ['en','fa'])await enrollment(browser,locale)
    }
  }finally{await browser.close()}
})
