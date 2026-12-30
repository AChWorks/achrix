// SPDX-License-Identifier: MPL-2.0
// Read the exact immutable files selected by the disposable publication root.
const assert=require('node:assert/strict')
const {randomUUID:uuid}=require('node:crypto')
const {artifact}=require('./smart_media.cjs')
const live=path=>artifact(new URL(path,process.env.PUBLIC_URL)).bytes.toString()

module.exports=async({call,http,draft,source})=>{
  const before=await http('publication_review',{})
  const slug='science-'+uuid()
  const term=async kind=>({term_id:(await call('taxonomy_save',{kind,name:'دانش '+kind,slug:slug+kind,
    operation_id:uuid(),term_id:uuid(),expected_head:null})).term_id})
  const terms=[{...await term('category'),is_primary:true},await term('tag')]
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
  const head=await publish(a)
  const {builtin}=await call('theme_view',{})
  const card='<a href="{{ card.url }}">{{ card.title }}|{{ card.byline }}|{{ card.reading_minutes }}|{% if card.thumbnail %}{{ card.thumbnail.alt }}{% endif %}</a>'
  const loop=name=>'{% for card in sections.'+name+' %}{% include "parts/card.html" %}{% endfor %}'
  const home='<main dir="rtl">{{ listing.header }}<h2>مجله</h2>'+['picks','news','topic','tagged'].map(name=>'<div id="'+name+'">'+loop(name)+'</div>').join('')+'{{ listing.navigation }}</main>'
  const post='<main>{{ body }}<aside>'+loop('similar')+'</aside></main>'
  const revision_id=uuid()
  const input={theme_id:uuid(),revision_id,expected_head:null,source:{...builtin,name:'مجله',sources:{...builtin.sources,
    layouts:{home,post,'404':'<main class="lost">{{ body }}</main>'},parts:{'card.html':card}},
    settings:{picks:{source:'selected',items:[b.route,'/absent',a.route]},news:{source:'latest',count:14},
      topic:{source:'category',term:slug+'category'},tagged:{source:'tag',term:slug+'tag'},similar:{source:'related',count:2}}}}
  assert.equal((await call('theme_save',input)).status,'saved')
  const preview=await http('theme_preview',{revision_id,sample:'home',allow_external:false})
  assert.match(await (await fetch(preview.url)).text(),/مجله/)
  assert.doesNotMatch(live('/'),/id="picks"/)
  const select=async revision_id=>{
    const {conditions}=await call('theme_publish_review',{revision_id})
    assert.equal((await http('theme_publish',{conditions,revision_id,operation_id:uuid()})).state,'confirmed')
  }
  await select(revision_id)
  assert.match(live('/'),/ستاره\|نویسنده\|1\|تصویر/)
  const pending={...a,expected_head:head,title:'پیش‌نویس خصوصی',operation_id:uuid()}
  await call('draft_save',{draft:pending})
  const other=await publish(b)
  const html=live('/')
  for(const section of ['picks','topic','tagged','news']){
    const group=html.split('id="'+section+'">')[1].split('</div>')[0]
    assert.ok(group.includes(a.title)&&group.indexOf(b.title)>=0&&group.indexOf(b.title)<group.indexOf(a.title),section)
  }
  assert.ok(live(a.route).includes(b.title)&&live(b.route).includes(a.title))
  for(const route of ['/',a.route,b.route])assert.ok(!live(route).includes(pending.title))
  await publish({...b,terms:[],expected_head:other})
  assert.ok(!live(a.route).includes(b.title)&&!live(b.route).includes(a.title))
  assert.ok(!live('/').split('id="topic">')[1].split('</div>')[0].includes(b.title))
  await select(before.active_theme||'builtin')
  assert.doesNotMatch(live('/'),/id="picks"/)
  console.log('PASS: Persian magazine preview, ordered live cards, reciprocal related changes, draft isolation and restore')
}
