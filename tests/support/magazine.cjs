// SPDX-License-Identifier: MPL-2.0
// Read the exact immutable files selected by the disposable publication root.
const assert=require('node:assert/strict')
const {randomUUID:uuid}=require('node:crypto')
const {artifact}=require('./smart_media.cjs')
const live=path=>artifact(new URL(path,process.env.PUBLIC_URL)).bytes.toString()

module.exports=async({call,http,draft,source,mediaProbe})=>{
  const before=await http('publication_review',{})
  const slug='دانش-'+uuid()
  const term=async(kind,suffix,parent_id=null)=>({term_id:(await call('taxonomy_save',{kind,name:'دانش '+suffix,slug:slug+suffix,
    operation_id:uuid(),term_id:uuid(),expected_head:null,parent_id})).term_id})
  const parent=await term('category','دسته')
  const terms=[{...await term('category','فرزند',parent.term_id),is_primary:true},await term('tag','برچسب')]
  const review=await http('taxonomy_publish_review',{})
  assert.equal((await call('taxonomy_publish',{operation_id:uuid(),conditions:review.conditions,taxonomy_digest:review.taxonomy_digest})).state,'confirmed')
  const story=title=>({...draft,route:'/story-'+uuid(),title,terms,content_id:uuid(),
    document:{...draft.document,attrs:{byline:'نویسنده',featuredImage:{mediaId:source.media_id,sourceRevision:source.source_id,alt:'تصویر'}}}})
  const a=story('ستاره'),b=story('سیاره')
  async function publish(item){
    const {receipt}=await http('draft_save',{draft:{...item,operation_id:uuid()}})
    const target={content_id:item.content_id,revision_id:receipt.revision_id}
    const conditions=await call('content_publish_review',target)
    assert.equal((await http('content_publish',{...target,conditions,operation_id:uuid()})).state,'confirmed')
    return receipt.revision_id
  }
  const oldest={...story('دنباله‌دار'),terms:[terms[0]]}
  const first=await publish(oldest)
  if(mediaProbe.network){
    a.document.attrs.featuredImage.mediaId=mediaProbe.ref.media_id
    a.document.attrs.featuredImage.sourceRevision=mediaProbe.ref.source_id
  }
  const cover={media_id:uuid(),source_id:uuid(),expected_head:null,filename:'selected.png',base64:(await http('media_image',source)).base64}
  await call('media_upload',cover)
  const ref={media_id:cover.media_id,source_id:cover.source_id}
  await http('media_prepare',ref)
  const special={...story('مرور تصویر'),terms:[],document:{...a.document,attrs:{featuredImage:{mediaId:ref.media_id,sourceRevision:ref.source_id.toUpperCase(),alt:'preview-cover'}}}}
  await publish(special)
  const realCards=await call('theme_preview',{collection_path:'/',allow_external:false})
  const previewHtml=await (await fetch(realCards.url)).text()
  const url=Array.from(previewHtml.matchAll(/<img[^>]*src="([^"]+)"/g),m=>m[1]).find(u=>u.includes(ref.source_id))
  assert.ok(url && url.includes('/covers/'))
  assert.equal((await fetch(url)).status,200)
  assert.equal((await fetch(url.replace(ref.source_id,uuid()))).status,404)
  const head=await publish(a)
  const {builtin}=await call('theme_view',{})
  const card='<a href="{{ card.url }}">{{ card.title }}|{{ card.byline }}|{{ card.reading_minutes }}|{% if card.thumbnail %}{{ card.thumbnail.alt }}|{{ card.thumbnail.picture.variants|length }}{% endif %}</a>'
  const loop=name=>'{% for card in sections.'+name+' %}{% include "parts/card.html" %}{% endfor %}'
  const home='<main dir="rtl">{{ listing.header }}<h2>مجله</h2>'+['picks','news','topic','tagged','encoded'].map(name=>'<div id="'+name+'">'+loop(name)+'</div>').join('')+'{{ listing.navigation }}</main>'
  const post='<main>{{ body }}<aside>'+loop('similar')+'</aside></main>'
  const revision_id=uuid()
  const input={theme_id:uuid(),revision_id,expected_head:null,source:{...builtin,name:'مجله',sources:{...builtin.sources,
    layouts:{home,post,'404':'<main class="lost">{{ body }}</main>'},parts:{'card.html':card}},
    settings:{picks:{source:'selected',items:[b.route,'/absent',a.route]},news:{source:'latest',count:14},
      topic:{source:'category',term:slug+'دسته'},tagged:{source:'tag',term:slug+'برچسب'},
      encoded:{source:'category',term:encodeURIComponent(slug+'دسته')},similar:{source:'related',count:1}}}}
  assert.equal((await call('theme_save',input)).status,'saved')
  const preview=await http('theme_preview',{revision_id,sample:'home',allow_external:false})
  assert.match(await (await fetch(preview.url)).text(),/مجله/)
  assert.doesNotMatch(live('/'),/id="picks"/)
  assert.equal(preview.mode,'sample')
  const real=await http('theme_preview',{revision_id,collection_path:'/',allow_external:false})
  assert.equal(real.mode,'selected_collections')
  const selectedHtml=await (await fetch(real.url)).text()
  assert.match(selectedHtml,/ستاره\|نویسنده\|1\|تصویر/)
  assert.doesNotMatch(selectedHtml,/سیاره/)
  assert.doesNotMatch(live('/'),/id="picks"/)
  const select=async revision_id=>{
    const {conditions}=await call('theme_publish_review',{revision_id})
    assert.equal((await http('theme_publish',{conditions,revision_id,operation_id:uuid()})).state,'confirmed')
  }
  await select(revision_id)
  assert.match(live('/'),/ستاره\|نویسنده\|1\|تصویر/)
  for(const key of ['topic','tagged','encoded'])assert.ok(live('/').split('id="'+key+'">')[1].split('</div>')[0].includes(a.title))
  const pending={...a,expected_head:head,title:'پیش‌نویس خصوصی',operation_id:uuid()}
  await call('draft_save',{draft:pending})
  const other=await publish(b)
  // A page edit touches neither post, so this pass must resolve retained cards.
  await publish({...draft,kind:'page',title:'صفحه',route:'/magazine-'+uuid(),content_id:uuid()})
  const html=live('/')
  for(const section of ['picks','topic','tagged','encoded','news']){
    const group=html.split('id="'+section+'">')[1].split('</div>')[0]
    assert.ok(group.includes(a.title)&&group.indexOf(b.title)>=0&&group.indexOf(b.title)<group.indexOf(a.title),section)
  }
  assert.ok(live(a.route).includes(b.title)&&live(b.route).includes(a.title))
  for(const route of ['/',a.route,b.route])assert.ok(!live(route).includes(pending.title))
  await publish({...b,terms:[],expected_head:other})
  assert.ok(!live(a.route).includes(b.title)&&!live(b.route).includes(a.title))
  assert.ok(!live('/').split('id="topic">')[1].split('</div>')[0].includes(b.title))
  if(mediaProbe.network){
    const newest={...story('کهکشان'),terms:[terms[1]]}
    await publish(newest)
    const variantCount=path=>{
      const value=live(path).match(/ستاره\|نویسنده\|1\|تصویر\|(\d+)/)
      assert.ok(value,path)
      return Number(value[1])
    }
    const count=variantCount('/')
    assert.ok(count>0&&live(a.route).includes(newest.title))
    assert.equal(variantCount(newest.route),count)
    const prior=await call('media_profile',{})
    const fallback=await http('media_profile_save',{profile:mediaProbe.without,expected_revision:prior.revision})
    try{
      await call('media_regenerate',mediaProbe.ref)
      assert.equal((await mediaProbe.ready(mediaProbe.ref)).length,1)
      const retained=await call('theme_preview',{collection_path:'/',allow_external:false})
      const cards=await (await fetch(retained.url)).text()
      const variants=Array.from(cards.matchAll(/https?:[^"\s,]+\.(?:webp|avif)/g),m=>m[0]).filter(x=>x.includes('/covers/'+mediaProbe.ref.source_id+'/'))
      assert.ok(variants.length>0)
      for(const link of new Set(variants))assert.equal((await fetch(link)).status,200)
      const previous=live(a.route)
      await publish({...oldest,title:'ویرایش قدیمی',expected_head:first})
      assert.equal(live(a.route),previous)
      for(const path of ['/',oldest.route,newest.route])assert.equal(variantCount(path),count)
      const next=await call('draft_save',{draft:pending})
      await publish({...a,expected_head:next.receipt.revision_id})
      for(const path of ['/',oldest.route,newest.route])assert.equal(variantCount(path),0)
    }finally{
      await http('media_profile_save',{profile:prior.profile,expected_revision:fallback.revision})
    }
    console.log('PASS: secondary related owners retain exact featured variants until explicit publication')
  }
  await select(before.active_theme||'builtin')
  assert.doesNotMatch(live('/'),/id="picks"/)
  console.log('PASS: Persian magazine preview, ordered live cards, reciprocal related changes, draft isolation and restore')
}
