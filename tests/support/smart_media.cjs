// SPDX-License-Identifier: MPL-2.0
// Only for the isolated TLS + PostgreSQL fixture. Exercise the active static
// generation in Chromium without changing its public callback origin.
const assert=require('node:assert/strict')
const {randomUUID,createHash}=require('node:crypto')
const {setTimeout:pause}=require('node:timers/promises')
const fs=require('node:fs')
const path=require('node:path')

function artifact(url){
  assert.equal(url.origin,process.env.PUBLIC_URL)
  const hash=createHash('sha256').update(url.pathname).digest('hex')
  const base=path.join(process.env.FIXTURE_DIR,'kind-public','current',hash.slice(0,2),hash.slice(2,4),hash)
  const ext=['html','css','js','jpeg','webp','avif','png','svg','woff2'].find(x=>fs.existsSync(base+'.'+x))
  assert.ok(ext,'No live bytes at '+url.pathname)
  return {ext,bytes:fs.readFileSync(base+'.'+ext)}
}
async function render(browser,url,width){
  const view=await browser.newPage({viewport:{width,height:800}})
  const received=[]
  try{
    await view.addInitScript(()=>{
      window.largestPaint=0
      new PerformanceObserver(list=>{window.largestPaint=list.getEntries().at(-1).startTime})
        .observe({type:'largest-contentful-paint',buffered:true})
    })
    await view.route('**/*',async route=>{
      const u=new URL(route.request().url())
      if(u.origin!==url.origin||u.pathname==='/favicon.ico')return route.abort()
      const {ext,bytes}=artifact(u)
      const type={html:'text/html; charset=utf-8',css:'text/css',js:'text/javascript',svg:'image/svg+xml',woff2:'font/woff2'}[ext]||'image/'+ext
      if(type.startsWith('image/'))received.push({ext,size:bytes.length})
      await route.fulfill({body:bytes,contentType:type})
    })
    await view.goto(url.href)
    const img=view.locator('picture img[alt="درخت"]').first()
    await img.evaluate(image=>image.decode())
    assert.equal(await img.getAttribute('loading'),'eager')
    assert.equal(await img.getAttribute('fetchpriority'),'high')
    await view.waitForFunction(()=>window.largestPaint>0,null,{timeout:8000})
    const picked=await img.evaluate(el=>({url:el.currentSrc,paint:window.largestPaint}))
    const {bytes,ext}=artifact(new URL(picked.url))
    assert.ok(['webp','avif'].includes(ext))
    assert.ok(received.some(x=>x.size===bytes.length))
    console.log('Media viewport',width,ext,bytes.length,'bytes, fixture LCP',Math.round(picked.paint),'ms')
    return bytes.length
  }finally{await view.close()}
}

module.exports=async({page,browser,base,network,site_id,call,http,request,argsFor,draft})=>{
  const settings=await call('media_profile',{})
  assert.deepEqual(await http('media_profile',{}),settings)
  const selected=network?'&site='+site_id:''
  await page.goto(base+'?view=settings'+selected)
  await page.getByRole('button',{name:'Images',exact:true}).click()
  const form=page.locator('form').filter({hasText:'Automatic image optimization'})
  const widths=form.locator('input:not([type])')
  await widths.fill('۳۲۰، ۹۰۰، ۳۲۰')
  await form.getByRole('button',{name:'Save image settings'}).click()
  await form.getByText('Image settings saved.').waitFor()
  const custom=await call('media_profile',{})
  assert.deepEqual(custom.profile.widths,[320,900])
  assert.equal((await request('media_profile_save',argsFor({expected_revision:settings.revision,profile:settings.profile}))).status,409)
  const upload=async(format,base64)=>{
    const data={media_id:randomUUID(),source_id:randomUUID(),filename:'smart-'+randomUUID()+'.'+format,expected_head:null,base64}
    const ref={media_id:data.media_id,source_id:data.source_id}
    const item=await call('media_upload',data)
    assert.equal(item.format,format)
    assert.equal((await http('media_original',ref)).base64,base64)
    return {ref,item}
  }
  const ready=async ref=>{
    for(let i=0;i<360;i++){
      const {receipt}=await call('media_receipt',ref)
      if(!receipt.optimizing){
        assert.equal(receipt.optimization_failed,false)
        assert.equal(receipt.processing_error,null)
        return receipt.outputs
      }
      await pause(500)
    }
    assert.fail('Media optimization did not finish')
  }
  const svg=body=>Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 15 12">'+body+'</svg>').toString('base64')
  const originalVector=svg('<metadata>private</metadata><style>rect:nth-child(3){fill:red}</style>'+
    '<rect id="animation-logo" data-private-note="draft123" width="9" height="12"/>')
  const vector=await upload('svg',originalVector)
  assert.equal(vector.item.width,15)
  const preview=await page.request.get(base+'?action=media-image'+selected+'&media='+vector.ref.media_id+'&source='+vector.ref.source_id)
  assert.equal(preview.status(),200)
  assert.match(preview.headers()['content-security-policy'],/sandbox/)
  assert.doesNotMatch(await preview.text(),/private|draft123/)
  const sample=await browser.newPage()
  try{
    const pixel=base64=>sample.evaluate(async encoded=>{
      const img=new Image(15,12)
      img.src='data:image/svg+xml;base64,'+encoded
      await img.decode()
      const canvas=document.createElement('canvas')
      const ctx=canvas.getContext('2d')
      ctx.drawImage(img,0,0,15,12)
      return Array.from(ctx.getImageData(3,3,1,1).data)
    },base64)
    assert.deepEqual(await pixel(originalVector),[255,0,0,255])
    assert.deepEqual(await pixel((await preview.body()).toString('base64')),await pixel(originalVector))
    const adjacent=svg('<style>metadata:empty + rect{fill:red}/*notes*/</style>'+
      '<metadata>private</metadata><rect width="10" height="10" style="opacity:1/*notes*/"/>')
    const sanitized=await upload('svg',adjacent)
    const image=await call('media_image',sanitized.ref)
    assert.deepEqual(await pixel(adjacent),[0,0,0,255])
    assert.deepEqual(await pixel(image.base64),await pixel(adjacent))
    assert.doesNotMatch(Buffer.from(image.base64,'base64').toString(),/notes|private/)
    const dependent=svg('<style>metadata.someClass + rect{fill:red}</style>'+
      '<metadata class="someClass">draft</metadata><rect width="10" height="10"/>')
    assert.deepEqual(await pixel(dependent),[255,0,0,255])
    const unavailable=await upload('svg',dependent)
    assert.equal(unavailable.item.processing_error,'media_svg_unavailable')
    assert.deepEqual(unavailable.item.outputs,[])
    const paint=svg(`<defs><linearGradient id="g"><stop stop-color="blue"/></linearGradient></defs>
      <style>rect[fill="url('#g')"]{fill:red}</style><rect fill="url('#g')" width="10" height="10"/>`)
    const colored=await upload('svg',paint)
    assert.deepEqual(await pixel(paint),[255,0,0,255])
    assert.deepEqual(await pixel((await call('media_image',colored.ref)).base64),await pixel(paint))
    const styled=svg('<style>rect[style="opacity:1/*notes*/"]{fill:red}</style>'+
      '<rect style="opacity:1/*notes*/" width="10" height="10"/>')
    assert.deepEqual(await pixel(styled),[255,0,0,255])
    assert.equal((await upload('svg',styled)).item.processing_error,'media_svg_unavailable')
    console.log('PASS: SVG selector fidelity and metadata privacy in Chromium')
  }finally{await sample.close()}
  for(const body of ['<animate attributeName="x"/>','<use href="external.svg#x"/>']){
    const {item}=await upload('svg',svg(body))
    assert.equal(item.processing_error,'media_svg_unavailable')
    assert.deepEqual(item.outputs,[])
  }
  const canvas=async(format,w)=>page.evaluate(({format,w})=>{
    const c=document.createElement('canvas')
    c.width=w;c.height=w/2
    const g=c.getContext('2d')
    for(let x=0;x<w;x++){
      g.fillStyle='hsl('+x/3+' 73% 51%)';g.fillRect(x,0,1,c.height)
      g.fillStyle='rgba(0,0,0,0.3)';g.fillRect(x,0,1,c.height*(.4+.23*Math.sin(x/23)))
    }
    return c.toDataURL('image/'+format,0.96).split(',')[1]
  },{format,w})
  const jpeg=await canvas('jpeg',640)
  const {ref,item}=await upload('jpeg',jpeg)
  assert.equal(item.width,640)
  const rows=await ready(ref)
  assert.ok(rows.every(r=>[320,640].includes(r.width)&&r.height===r.width/2))
  for(const format of ['webp','avif','jpeg'])assert.ok(rows.some(r=>r.format===format),JSON.stringify(rows))
  const other=await upload('jpeg',jpeg)
  assert.deepEqual(await ready(other.ref),rows)
  const feature={mediaId:ref.media_id,sourceRevision:ref.source_id,alt:'درخت'}
  const post={...draft,operation_id:randomUUID(),content_id:randomUUID(),route:'/smart-'+randomUUID(),
    document:{...draft.document,attrs:{featuredImage:feature},content:[...draft.document.content,
      {type:'mediaReference',attrs:{mediaId:vector.ref.media_id,sourceRevision:vector.ref.source_id,alt:'Logo'}}]}}
  const saved=await call('draft_save',{draft:post})
  const target={content_id:post.content_id,revision_id:saved.receipt.revision_id}
  const result=await call('content_publish',{...target,conditions:await http('content_publish_review',target),operation_id:randomUUID()})
  assert.equal(result.state,'confirmed')
  const url=new URL(post.route,process.env.PUBLIC_URL)
  const live=artifact(url).bytes
  const html=live.toString()
  assert.match(html,/<picture>/)
  assert.match(html,/type="image\/avif"/)
  assert.match(html,/type="image\/webp"/)
  assert.match(html,/ 320w/)
  assert.doesNotMatch(html,/ 900w/)
  const svgPath=html.match(/src="([^"]+\.svg)"/)[1]
  const rendered=artifact(new URL(svgPath,url))
  assert.equal(rendered.ext,'svg')
  assert.doesNotMatch(rendered.bytes.toString(),/private/)
  const small=await render(browser,url,350)
  const large=await render(browser,url,1360)
  assert.ok(small<=large&&large<rows.find(r=>r.width===640&&r.format==='jpeg').byte_count)
  const without={widths:[],webp_quality:null,avif_quality:null}
  const changed=await http('media_profile_save',{profile:without,expected_revision:custom.revision})
  await page.goto(base+'?view=media'+selected)
  const tile=page.getByRole('article',{name:other.item.filename,exact:true})
  await tile.locator('summary').first().click()
  await tile.getByText(/AVIF ·/).first().waitFor()
  const response=page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='media-regenerate')
  await tile.getByRole('button',{name:'Regenerate',exact:true}).click()
  assert.equal((await response).status(),200)
  assert.equal((await ready(other.ref)).length,1)
  await call('media_regenerate',ref)
  const fallback=await ready(ref)
  assert.equal(fallback.length,1)
  assert.equal(fallback[0].format,'jpeg')
  assert.deepEqual(artifact(url).bytes,live)
  const avif=html.match(/<source[^>]*type="image\/avif"[^>]*srcset="([^ "]+)/)[1]
  for(const format of ['avif','webp','png']){
    const data=format==='avif'?artifact(new URL(avif,url)).bytes.toString('base64'):await canvas(format,128)
    const added=await upload(format,data)
    assert.equal((await ready(added.ref))[0].format,'png')
  }
  let revision=changed.revision
  if(network){
    // A stale destination for the older request must not block a second
    // source. Replace just its directory entry, never write a shared inode.
    assert.match(process.env.FIXTURE_DIR,/^\/[^\n]+\/tmp\.[a-zA-Z0-9]+$/)
    const marker=path.join(process.env.FIXTURE_DIR,'kind-private','media','.optimization-pending')
    for(let i=0;i<100&&fs.existsSync(marker);i++)await pause(100)
    assert.ok(!fs.existsSync(marker))
    // Reconstruct the state after losing just the filesystem hint. Keep the
    // service idle until the authenticated client retries the exact source.
    assert.match(process.env.FIXTURE_PREFIX,/^achrixt_[0-9a-f]{12}$/)
    assert.match(ref.source_id,/^[a-f0-9-]{36}$/)
    const result=require('node:child_process').execFileSync('psql',['-XAtq','-v','ON_ERROR_STOP=1',
      '-d',process.env.FIXTURE_PREFIX+'_kind_site','-c',
      "UPDATE media_sources SET optimization_request=gen_random_uuid() WHERE id='"+ref.source_id+"' RETURNING id"],{encoding:'utf8'})
    assert.equal(result.trim(),ref.source_id)
    assert.equal((await call('media_receipt',ref)).receipt.optimizing,true)
    await http('media_regenerate',ref)
    assert.deepEqual(await ready(ref),fallback)
    console.log('PASS: explicit retry restored missing wake-up hint for a pending request')
    const dir=path.join(process.env.FIXTURE_DIR,'kind-private','media','representations',ref.source_id,'clean-image-v1')
    const variant=path.join(dir,path.basename(new URL(avif,url).pathname))
    const saved=path.join(process.env.FIXTURE_DIR,'isolated-variant.avif')
    revision=(await call('media_profile_save',{profile:custom.profile,expected_revision:revision})).revision
    fs.renameSync(variant,saved)
    try{
      fs.writeFileSync(variant,'unrelated',{flag:'wx'})
      await call('media_regenerate',ref)
      await call('media_regenerate',other.ref)
      assert.deepEqual(await ready(other.ref),rows)
      const failed=(await call('media_receipt',ref)).receipt
      assert.ok(failed.optimization_failed&&!failed.optimizing)
      assert.deepEqual(failed.outputs,fallback)
      assert.equal(fs.readFileSync(variant,'utf8'),'unrelated')
      assert.deepEqual(artifact(url).bytes,live)
    }finally{fs.renameSync(saved,variant)}
    await call('media_regenerate',ref)
    assert.deepEqual(await ready(ref),rows)
    console.log('PASS: failed destination retained fallback, continued queue and exact retry')
  }
  await call('media_profile_save',{profile:settings.profile,expected_revision:revision})
  console.log('PASS: private originals, static SVG, per-site profiles, responsive delivery, reuse and explicit regeneration')
  return {ref,ready,without,network}
}

module.exports.artifact=artifact
