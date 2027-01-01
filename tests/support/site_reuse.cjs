// SPDX-License-Identifier: MPL-2.0
// Disposable Control connection with two enrolled sites in one PostgreSQL pool.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')

module.exports=async({source,target,request,connect,mcpClient,page})=>{
  const scope='media:manage theme:author publication:manage media:read theme:archive'
  const grant=await connect('api',false,scope)
  const client=await mcpClient(await connect('mcp',false,scope))
  const http=async(site_id,name,input={})=>{
    const result=await request(name,{site_id,input},grant)
    assert.equal(result.status,200,name)
    return result.json()
  }
  const call=async(site_id,name,input={})=>{
    const result=await client.callTool({name,arguments:{site_id,input}})
    assert.ok(!result.isError,name)
    return result.structuredContent
  }
  try{
    const builtin=(await http(source,'theme_view')).builtin
    const asset={path:'assets/guide.txt',base64:Buffer.from('Independent file').toString('base64')}
    const ref=await call(source,'theme_asset',asset)
    const theme_id=randomUUID(),revision_id=randomUUID()
    const theme={...builtin,name:'Journal source',assets:{[asset.path]:ref}}
    const save={theme_id,revision_id,expected_head:null,source:theme}
    assert.equal((await http(source,'theme_save',save)).status,'saved')
    const newer={...save,revision_id:randomUUID(),expected_head:revision_id,source:{...theme,name:'Changed source'}}
    assert.equal((await http(source,'theme_save',newer)).status,'saved')
    const archive=await call(source,'theme_export',{revision_id})
    const destination={theme_id:randomUUID(),revision_id:randomUUID(),expected_head:null,base64:archive.base64}
    const before=await http(target,'theme_view')
    assert.equal((await http(target,'theme_import',destination)).status,'saved')
    assert.equal((await http(target,'theme_import',destination)).status,'replayed')
    const copied=await call(target,'theme_view',{theme_id:destination.theme_id})
    assert.deepEqual(copied.revision.source,theme)
    assert.equal(copied.active_revision,before.active_revision)
    assert.equal(copied.intended_revision,before.intended_revision)
    const bytes=await call(target,'theme_asset_download',{revision_id:destination.revision_id,path:asset.path})
    assert.equal(bytes.base64,asset.base64)
    assert.equal((await http(source,'theme_view',{theme_id})).head_revision,newer.revision_id)
    assert.equal((await request('theme_export',{site_id:source,input:{revision_id}})).status,403)
    console.log('PASS: shared-pool exact historical Theme, independent assets and inactive import under a distinct network grant')
    const copy={source_site_id:source,source_revision_id:revision_id,theme_id:randomUUID(),revision_id:randomUUID()}
    assert.equal((await request('theme_copy',{site_id:target,input:copy})).status,403)
    assert.equal((await call(target,'theme_copy',copy)).status,'saved')
    assert.equal((await call(target,'theme_copy',copy)).status,'replayed')
    assert.equal((await call(target,'theme_copy',{...copy,source_revision_id:newer.revision_id})).status,'operation_conflict')
    assert.equal((await call(target,'theme_copy',{...copy,revision_id:randomUUID()})).status,'head_conflict')
    assert.deepEqual((await http(target,'theme_view',{theme_id:copy.theme_id})).revision.source,theme)
    const check=await http(target,'theme_asset_download',{path:asset.path,revision_id:copy.revision_id})
    assert.equal(check.base64,asset.base64)
    const start=await http(source,'public_settings_view')
    const dest=await http(target,'public_settings_view')
    const sourceImage={media_id:randomUUID(),source_id:randomUUID()}
    await http(source,'media_upload',{...sourceImage,expected_head:null,filename:'source.png',
      base64:await page.evaluate(()=>document.createElement('canvas').toDataURL('image/png').split(',')[1])})
    await http(source,'media_prepare',sourceImage)
    const navigation=[{name:'Top',placement:'header',links:[
      {label:'Read',href:'https://new-public.example.test/news/article?q=1#top',
        children:[{label:'Sibling',href:'https://new-public.example.test/newsletter',children:[]},
          {label:'Encoded',href:'https://new-public.example.test/%6Eews/post/?x=1#p',children:[]}]}
    ]}]
    const chosen={revision_id:randomUUID(),expected_head:start.head_revision,settings:{
      ...start.settings,title:'Chosen title',description:'Keep this private',navigation,
      logo:{mediaId:sourceImage.media_id,sourceRevision:sourceImage.source_id}}}
    assert.equal((await http(source,'public_settings_save',chosen)).status,'saved')
    const later={revision_id:randomUUID(),expected_head:chosen.revision_id,settings:{...chosen.settings,title:'Later title'}}
    assert.equal((await http(source,'public_settings_save',later)).status,'saved')
    const select={source_site_id:source,source_revision_id:chosen.revision_id}
    const name='public_settings_reuse_review'
    assert.equal((await request(name,{site_id:target,input:select})).status,403)
    const plan=await call(target,name,select)
    assert.deepEqual(plan,await http(target,name,select))
    assert.equal(plan.source_has_logo,true)
    assert.deepEqual(plan.proposed.logo,dest.settings.logo)
    assert.equal(plan.proposed.navigation[0].links[0].href,'./article?q=1#top')
    assert.equal(plan.proposed.navigation[0].links[0].children[0].href,'https://new-public.example.test/newsletter')
    assert.equal(plan.proposed.navigation[0].links[0].children[1].href,'./post/?x=1#p')
    assert.deepEqual(plan.menu_checks,[
      {href:'./article?q=1#top',status:'missing'},
      {href:'./post/?x=1#p',status:'missing'},
      {href:'https://new-public.example.test/newsletter',status:'unchecked'},
    ])
    assert.equal(plan.proposed.title,'Chosen title')
    const changed={revision_id:randomUUID(),expected_head:plan.expected_head,settings:{...plan.current,description:'Destination only'}}
    assert.equal((await http(target,'public_settings_save',changed)).status,'saved')
    const stale={revision_id:randomUUID(),expected_head:plan.expected_head,settings:plan.proposed}
    assert.equal((await call(target,'public_settings_save',stale)).status,'head_conflict')
    console.log('PASS: server copy of archived revision, grant denial, nested links, destination image isolation and stale settings')

    const button=(root,name)=>root.getByRole('button',{name,exact:true})
    const dialog=page.locator('dialog[open]').first()
    const open=async()=>{
      await button(page.locator('article[data-site="'+target+'"]'),'Reuse from another site').click()
      await dialog.getByRole('combobox',{name:'Source site',exact:true}).selectOption(source)
    }
    await page.goto(process.env.CONTROL_URL)
    await open()
    await dialog.getByRole('combobox',{name:'Theme name',exact:true}).selectOption(theme_id)
    await dialog.getByRole('combobox',{name:'Saved revision',exact:true}).selectOption(revision_id)
    await dialog.getByText('Journal source',{exact:true}).waitFor()
    await dialog.locator('summary').filter({hasText:'Compare with current revision'}).click()
    await dialog.locator('.cm-mergeView').waitFor()
    const intercept=url=>url.searchParams.get('action')==='theme-copy'
    let applied=false,original
    await page.route(intercept,async route=>{
      original=route.request().postDataJSON().draft_json
      const response=await route.fetch()
      applied=response.ok()
      await route.abort()
    })
    try{
      await button(dialog,'Copy as new theme draft').click()
      await button(dialog,'Retry exact request').waitFor()
      assert.ok(applied)
    }finally{await page.unroute(intercept)}
    await page.reload()
    await button(page.locator('article[data-site="'+target+'"]'),'Reuse from another site').click()
    // A denial on a later attempt cannot resolve the first outcome.
    await page.route(intercept,route=>route.fulfill({status:404,body:''}))
    try{
      await button(dialog,'Retry exact request').click()
      await dialog.getByRole('alert').waitFor()
      await button(dialog,'Retry exact request').waitFor()
    }finally{await page.unroute(intercept)}
    await page.reload()
    await button(page.locator('article[data-site="'+target+'"]'),'Reuse from another site').click()
    const retried=page.waitForResponse(r=>intercept(new URL(r.url())))
    await button(dialog,'Retry exact request').click()
    const replay=await retried
    assert.equal(replay.request().postDataJSON().draft_json,original)
    assert.equal((await replay.json()).status,'replayed')
    await dialog.getByRole('link',{name:'Open',exact:true}).waitFor()
    await button(dialog,'Close').click()
    const observed=await http(target,'theme_view')
    assert.equal(observed.themes.items.length,before.themes.items.length+3)
    assert.equal(observed.active_revision,before.active_revision)
    assert.equal(observed.intended_revision,before.intended_revision)
    await open()
    await button(dialog,'Public site settings').click()
    await dialog.getByRole('combobox',{name:'Saved revision',exact:true}).selectOption(chosen.revision_id)
    await dialog.getByRole('checkbox',{name:'Site title',exact:true}).check()
    await dialog.getByRole('checkbox',{name:'Site navigation',exact:true}).check()
    const warnings=dialog.locator('[data-menu-target=missing]')
    assert.equal(await warnings.count(),2)
    assert.ok((await warnings.first().textContent()).includes('./article?q=1#top'))
    await button(dialog,'Choose logo').click()
    const picker=page.locator('dialog[open]').last()
    await button(picker,'Choose image').first().click()
    await button(picker,'Insert image').click()
    const href=dialog.locator('input[dir=ltr]').first()
    assert.equal(await href.inputValue(),'./article?q=1#top')
    await href.fill('')
    await button(dialog,'Save settings draft').click()
    await dialog.getByRole('alert').waitFor()
    assert.equal(await href.inputValue(),'')
    await href.fill('./hello#intro')
    assert.equal(await warnings.count(),1)
    assert.equal(await dialog.locator('[data-menu-target=unchecked]').count(),2)
    const concurrent={revision_id:randomUUID(),expected_head:changed.revision_id,
      settings:{...changed.settings,description:'Updated elsewhere',title:'Concurrent title'}}
    assert.equal((await http(target,'public_settings_save',concurrent)).status,'saved')
    await button(dialog,'Save settings draft').click()
    await button(dialog,'Refresh review').click()
    await dialog.getByText('Concurrent title',{exact:true}).waitFor()
    assert.equal(await href.inputValue(),'./hello#intro')
    assert.equal((await http(target,'public_settings_view')).head_revision,concurrent.revision_id)
    await button(dialog,'Save settings draft').click()
    await dialog.getByRole('link',{name:'Open',exact:true}).waitFor()
    const final=await http(target,'public_settings_view')
    assert.equal(final.settings.title,'Chosen title')
    assert.equal(final.settings.description,'Updated elsewhere')
    plan.proposed.navigation[0].links[0].href='./hello#intro'
    assert.deepEqual(final.settings.navigation,plan.proposed.navigation)
    assert.ok(final.settings.logo)
    assert.notEqual(final.settings.logo.mediaId,sourceImage.media_id)
    assert.equal(final.active_revision,dest.active_revision)
    assert.equal(final.intended_revision,dest.intended_revision)
    assert.deepEqual((await http(source,'public_settings_view')).settings,later.settings)
    console.log('PASS: Control exact retry after lost copy and denied retry, selective settings, preserved edits after validation and concurrent save, destination picker and no automatic publication')
  }finally{await client.close()}
}
