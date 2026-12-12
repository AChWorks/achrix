// SPDX-License-Identifier: MPL-2.0
import {Link} from '@inertiajs/react'
import {lazy,Suspense,useRef,useState} from 'react'
import type {Translate} from '../language'
import {action,address,request,known,failureMessage,useLeaveGuard,useAlive,RequestFailure,type Workspace,type Review} from './Editorial'

const Code=lazy(()=>import('./ThemeCode'))
const Diff=lazy(()=>import('./ThemeDiff'))
const slots=['head.html','header.html','body.html','footer.html','site.css','site.js'] as const
type Slot=typeof slots[number]
type Asset={kind:string;digest:string;byte_count:number}
type Source={name:string;description:string;sources:Record<Slot,string>;assets:Record<string,Asset>;settings:Record<string,string|boolean|number>;external_resources:Record<string,string[]>}
type Revision={id:string;theme_id:string;parent_revision:string|null;actor_key:string;source:Source;digest:string;created_at:string}
type Summary={theme_id:string;head_revision:string;name:string;created_at:string}
type History={id:string;parent_revision:string|null;name:string;actor_key:string;created_at:string}
type Page<T>={items:T[];next:string|null}
export type ThemeView={themes:Page<Summary>;head_revision:string|null;revision:Revision|null;builtin:Source|null;intended_revision:string|null;active_revision:string|null;preview_address:string|null;history:Page<History>}
type Save={theme_id:string;revision_id:string;expected_head:string|null;source:Source}
type Saved={status:'saved'|'replayed'|'head_conflict'|'operation_conflict';theme_id:string;revision_id:string}
type Preview={url:string;theme_revision:string|null;content_revision:string|null;expires_at:string}
type Content={id:string;title:string;head_revision:string;kind:string}
const panel='rounded-xl border border-slate-200 bg-white p-5 shadow-sm space-y-4'
const primary='inline-flex min-h-11 items-center justify-center rounded-lg bg-slate-800 px-4 py-2 text-sm font-medium text-white hover:bg-slate-700 disabled:opacity-50'
const secondary='inline-flex min-h-11 items-center justify-center rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm font-medium text-slate-800 hover:bg-slate-100 disabled:opacity-50'
const input='w-full rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm'
const pretty=(x:unknown)=>JSON.stringify(x,null,2)
function readMap(value:string){const obj:unknown=JSON.parse(value);if(!obj||typeof obj!=='object'||Array.isArray(obj))throw new Error('invalid');return obj as Record<string,unknown>}
function sourceValue(draft:Source,settings:string,resources:string):Source{
  const values=readMap(settings),origins=readMap(resources)
  if(Object.values(values).some(v=>!['string','boolean','number'].includes(typeof v)))throw new Error('invalid')
  if(Object.entries(origins).some(([k,v])=>!['script','style','image','font','connect','media','frame','form'].includes(k)||!Array.isArray(v)||v.some(o=>typeof o!=='string')))throw new Error('invalid')
  return {...draft,settings:values as Source['settings'],external_resources:origins as Source['external_resources']}
}
export default function Themes({p,t}:{p:{theme_view?:ThemeView;editorial_context?:Workspace;locale:string};t:Translate}){
  const ctx=p.editorial_context!,alive=useAlive(),initial=p.theme_view!
  const [view,setView]=useState(initial),[draft,setDraft]=useState<Source>(()=>initial.revision?.source||initial.builtin!)
  const [settings,setSettings]=useState(()=>pretty(draft.settings)),[resources,setResources]=useState(()=>pretty(draft.external_resources))
  const [themeId,setThemeId]=useState(initial.revision?.theme_id||''),[selected,setSelected]=useState(initial.revision?.id||null),[head,setHead]=useState(initial.head_revision)
  const [editorEpoch,setEditorEpoch]=useState(0)
  const [editing,setEditing]=useState(!!initial.revision),[tab,setTab]=useState<Slot|'assets'|'settings'>('body.html')
  const [busy,setBusy]=useState(false),[message,setMessage]=useState(''),[diagnostic,setDiagnostic]=useState('')
  const [pending,setPending]=useState<Save|null>(null),[importPending,setImportPending]=useState<{file:File;theme:string;revision:string}|null>(null)
  const [compare,setCompare]=useState<Revision|null>(null),[conflict,setConflict]=useState<ThemeView|null>(null)
  const [assetPath,setAssetPath]=useState('assets/'),[assetFile,setAssetFile]=useState<File|null>(null)
  const [importFile,setImportFile]=useState<File|null>(null)
  const [preview,setPreview]=useState<Preview|null>(null),[privateContent,setPrivateContent]=useState(false),[external,setExternal]=useState(false)
  const [kind,setKind]=useState<'posts'|'pages'>('posts'),[contents,setContents]=useState<Page<Content>|null>(null),[content,setContent]=useState<Content|null>(null)
  const original=useRef(pretty(draft)),originalSettings=useRef(settings),originalResources=useRef(resources)
  const dirty=pretty(draft)!==original.current||settings!==originalSettings.current||resources!==originalResources.current
  const blocked=busy||!!pending||!!importPending,readonly=!editing||blocked
  useLeaveGuard(dirty||!!pending||!!importPending,t)
  function fail(error:unknown,fallback='request_failed'){
    if(!alive.current)return
    setMessage(failureMessage(error,fallback))
    setDiagnostic(error instanceof RequestFailure?error.diagnostic||'':'')
  }
  function resetFeedback(){setMessage('');setDiagnostic('')}
  function install(next:ThemeView){
    const value=next.revision?.source||next.builtin!
    setEditorEpoch(epoch=>epoch+1);setView(next);setDraft(value);setSettings(pretty(value.settings));setResources(pretty(value.external_resources));setThemeId(next.revision?.theme_id||'');setSelected(next.revision?.id||null);setHead(next.head_revision);setEditing(!!next.revision)
    original.current=pretty(value);originalSettings.current=pretty(value.settings);originalResources.current=pretty(value.external_resources)
    setCompare(null);setConflict(null);setPreview(null)
  }
  const fetchView=(theme?:string|null,revision?:string|null,history_after?:string|null,after?:string|null)=>request<ThemeView>(action(ctx,'theme-view',{theme,revision,history_after,after}),ctx)
  async function load(theme?:string|null,revision?:string|null){
    if(dirty&&!window.confirm(t('discard_unsaved')))return
    setBusy(true);resetFeedback();try{const next=await fetchView(theme,revision);if(alive.current)install(next)}catch(e){fail(e)}finally{if(alive.current)setBusy(false)}
  }
  function create(){
    if(dirty&&!window.confirm(t('discard_unsaved')))return
    const saved=view.revision?.source||view.builtin!
    const value={...saved,name:saved.name+' — '+t('theme_copy')}
    setView(old=>({...old,history:{items:[],next:null}}));setSettings(pretty(value.settings));setResources(pretty(value.external_resources))
    setEditorEpoch(epoch=>epoch+1);setThemeId(crypto.randomUUID());setSelected(null);setHead(null);setDraft(value);setEditing(true);setPreview(null);setCompare(null);setConflict(null)
  }
  async function send(exact:Save){
    const retrying=!!pending;let acknowledged=false
    setPending(exact);setBusy(true);resetFeedback()
    try{
      const result=await request<Saved>(action(ctx,'theme-save'),ctx,exact)
      if(!alive.current)return
      if(result.theme_id!==exact.theme_id||result.revision_id!==exact.revision_id)throw new Error('uncertain')
      if(result.status==='saved'||result.status==='replayed'){
        acknowledged=true
        const next=await fetchView(result.theme_id,result.revision_id)
        if(alive.current){install(next);setPending(null);setMessage('theme_saved')}
      }else if(result.status==='head_conflict'){
        setPending(null);setMessage('theme_conflict')
        const next=await fetchView(exact.theme_id)
        if(alive.current){setConflict(next);setCompare(next.revision)}
      }else if(result.status==='operation_conflict'){setPending(null);setMessage('theme_conflict')}
    }catch(e){
      if(known(e)&&!retrying&&!acknowledged){setPending(null);fail(e,'theme_rejected')}else fail(e,'theme_uncertain')
    }finally{if(alive.current)setBusy(false)}
  }
  function save(){
    try{void send({theme_id:themeId||crypto.randomUUID(),revision_id:crypto.randomUUID(),expected_head:head,source:sourceValue(draft,settings,resources)})}
    catch{setMessage('theme_invalid_settings')}
  }
  async function upload(){
    if(!assetFile)return
    setBusy(true);resetFeedback()
    try{const form=new FormData();form.append('path',assetPath);form.append('file',assetFile)
      const asset=await request<Asset>(action(ctx,'theme-asset-upload'),ctx,form)
      if(alive.current){setDraft(old=>({...old,assets:{...old.assets,[assetPath]:asset}}));setAssetFile(null);setMessage('theme_asset_uploaded')}
    }catch(e){fail(e,'theme_rejected')}finally{if(alive.current)setBusy(false)}
  }
  async function importBundle(exact:{file:File;theme:string;revision:string}){
    const retrying=!!importPending;let acknowledged=false
    setImportPending(exact);setBusy(true);resetFeedback()
    try{const form=new FormData();form.append('file',exact.file);form.append('theme_id',exact.theme);form.append('revision_id',exact.revision)
      const result=await request<Saved>(action(ctx,'theme-import'),ctx,form)
      if(!alive.current)return
      if(result.theme_id!==exact.theme||result.revision_id!==exact.revision)throw new Error('uncertain')
      if(result.status==='saved'||result.status==='replayed'){
        acknowledged=true
        const next=await fetchView(result.theme_id,result.revision_id)
        if(alive.current){install(next);setImportPending(null);setImportFile(null);setMessage('theme_saved')}
      }else{setImportPending(null);setMessage('theme_conflict')}
    }catch(e){if(known(e)&&!retrying&&!acknowledged){setImportPending(null);fail(e,'theme_rejected')}else fail(e,'theme_uncertain')}finally{if(alive.current)setBusy(false)}
  }
  async function compareHead(){setBusy(true);resetFeedback();try{const next=await fetchView(themeId);if(alive.current){setCompare(next.revision);if(next.head_revision!==head)setConflict(next)}}catch(e){fail(e)}finally{if(alive.current)setBusy(false)}}
  async function select(){
    setBusy(true);resetFeedback()
    try{const review=await request<Review>(action(ctx,'publication-review'),ctx)
      await request(action(ctx,'theme-select'),ctx,{revision_id:selected,expected_intent:review.intent_version,expected_generation:review.active_generation})
      if(alive.current){setView(old=>({...old,intended_revision:selected}));setMessage('publication_intent_saved')}
    }catch(e){fail(e,'publication_review_required')}finally{if(alive.current)setBusy(false)}
  }
  async function listContent(nextKind:'posts'|'pages',after?:string){
    setBusy(true);resetFeedback()
    try{const next=await request<Page<Content>>(action(ctx,'theme-preview-content',{view:nextKind,after}),ctx)
      if(alive.current){setContents(old=>({items:after?[...(old?.items||[]),...next.items]:next.items,next:next.next}));setKind(nextKind);if(!after)setContent(null)}
    }catch(e){fail(e)}finally{if(alive.current)setBusy(false)}
  }
  async function preparePreview(){
    setBusy(true);setPreview(null);resetFeedback()
    try{const result=await request<Preview>(action(ctx,'theme-preview'),ctx,{revision_id:selected,content_id:privateContent?content?.id:null,content_revision:privateContent?content?.head_revision:null,allow_external:external})
      if(alive.current)setPreview(result)
    }catch(e){fail(e,'theme_preview_unavailable')}finally{if(alive.current)setBusy(false)}
  }
  async function more(history:boolean){
    setBusy(true);try{const next=await fetchView(themeId||null,selected,history?view.history.next:null,history?null:view.themes.next)
      if(alive.current)setView(old=>history?{...old,history:{items:[...old.history.items,...next.history.items],next:next.history.next}}:{...old,themes:{items:[...old.themes.items,...next.themes.items],next:next.themes.next}})
    }catch(e){fail(e)}finally{if(alive.current)setBusy(false)}
  }
  return <div className="space-y-5">
    <section className={panel}>
      <p className="text-sm text-slate-600">{t('theme_help')}</p>
      <dl className="grid gap-2 text-sm sm:grid-cols-2"><div><dt>{t('theme_active')}</dt><dd dir="ltr" className="break-all font-mono text-xs">{view.active_revision||t('theme_builtin')}</dd></div><div><dt>{t('settings_intended')}</dt><dd dir="ltr" className="break-all font-mono text-xs">{view.intended_revision||t('theme_builtin')}</dd></div></dl>
      <div className="flex flex-wrap gap-2"><button className={secondary} disabled={blocked} onClick={()=>void load()}>{t('theme_builtin')}</button>{view.themes.items.map(item=><button key={item.theme_id} type="button" aria-pressed={themeId===item.theme_id} className={secondary} disabled={blocked} onClick={()=>void load(item.theme_id)}><bdi>{item.name}</bdi></button>)}{view.themes.next&&<button className={secondary} disabled={blocked} onClick={()=>void more(false)}>{t('next_page')}</button>}</div>
      <div className="flex flex-wrap items-end gap-2"><button className={secondary} disabled={blocked} onClick={create}>{t('theme_create_copy')}</button><label className="space-y-1 text-sm"><span className="block">{t('theme_import')}</span><input type="file" accept=".zip,application/zip" disabled={blocked} onChange={e=>setImportFile(e.target.files?.[0]||null)}/></label><button className={secondary} disabled={blocked||!importFile} onClick={()=>{if(!dirty||window.confirm(t('discard_unsaved')))void importBundle({file:importFile!,theme:crypto.randomUUID(),revision:crypto.randomUUID()})}}>{t('theme_import_draft')}</button>{importPending&&<button className={primary} disabled={busy} onClick={()=>void importBundle(importPending)}>{t('retry_exact')}</button>}</div>
    </section>
    {message&&<p role="status" className="rounded-lg border border-slate-200 bg-white p-3 text-sm">{t(message)}</p>}
    {diagnostic&&<pre role="alert" dir="ltr" className="overflow-auto whitespace-pre-wrap break-all rounded-lg border border-red-200 bg-red-50 p-3 text-sm text-red-900">{t(diagnostic)}</pre>}
    <section className={panel}>
      <div className="flex flex-wrap items-center justify-between gap-2"><h2 className="font-semibold" dir="auto">{draft.name}</h2><span className="text-xs text-slate-500 break-all"><bdi>{selected||t('theme_builtin')}</bdi>{dirty&&' · '+t('theme_unsaved')}</span></div>
      <div className="grid gap-3 sm:grid-cols-2"><label className="space-y-1 text-sm"><span>{t('theme_name')}</span><input className={input} dir="auto" disabled={readonly} value={draft.name} onChange={e=>setDraft(old=>({...old,name:e.target.value}))}/></label><label className="space-y-1 text-sm"><span>{t('description')}</span><input className={input} dir="auto" disabled={readonly} value={draft.description} onChange={e=>setDraft(old=>({...old,description:e.target.value}))}/></label></div>
      <nav className="flex flex-wrap gap-1" aria-label={t('theme_files')}>{[...slots,'assets','settings'].map(file=><button key={file} type="button" aria-pressed={tab===file} className={secondary+' '+(tab===file?'bg-slate-100 font-semibold':'')} onClick={()=>setTab(file as typeof tab)}>{file==='assets'?t('theme_assets'):file==='settings'?t('settings'):<bdi>{file}</bdi>}</button>)}</nav>
      {tab==='assets'?<div className="space-y-3"><p className="text-sm">{t('theme_asset_help')}</p>{Object.entries(draft.assets).map(([path,asset])=><div key={path} className="flex flex-wrap items-center justify-between gap-2 rounded border border-slate-200 p-3"><div className="min-w-0"><p dir="ltr" className="break-all text-sm font-medium">{path}</p><p dir="ltr" className="break-all text-xs text-slate-500">{asset.kind} · {asset.byte_count} B · {asset.digest}</p></div><button className={secondary} disabled={readonly} onClick={()=>setDraft(old=>({...old,assets:Object.fromEntries(Object.entries(old.assets).filter(([key])=>key!==path))}))}>{t('remove')}</button></div>)}<label className="block space-y-1 text-sm">{t('theme_asset_path')}<input dir="ltr" className={input} disabled={readonly} value={assetPath} onChange={e=>setAssetPath(e.target.value)}/></label><input aria-label={t('theme_asset_file')} type="file" disabled={readonly} onChange={e=>setAssetFile(e.target.files?.[0]||null)}/><button className={secondary} disabled={readonly||!assetFile} onClick={()=>void upload()}>{t('theme_asset_upload')}</button></div>:tab==='settings'?<div className="grid gap-4 lg:grid-cols-2"><label className="space-y-2 text-sm"><span className="font-medium">{t('theme_typed_settings')}</span><p className="text-slate-600">{t('theme_settings_help')}</p><textarea dir="ltr" rows={10} className={input+' font-mono'} disabled={readonly} value={settings} onChange={e=>setSettings(e.target.value)}/></label><label className="space-y-2 text-sm"><span className="font-medium">{t('theme_external')}</span><p className="text-slate-600">{t('theme_external_help')}</p><textarea dir="ltr" rows={10} className={input+' font-mono'} disabled={readonly} value={resources} onChange={e=>setResources(e.target.value)}/></label></div>:<Suspense fallback={<p role="status">{t('loading_editorial')}</p>}><Code key={JSON.stringify([themeId,selected,editorEpoch,tab])} file={tab} value={draft.sources[tab]} readonly={readonly} label={tab} change={value=>setDraft(old=>({...old,sources:{...old.sources,[tab]:value}}))}/></Suspense>}
      <details className="rounded border border-slate-200 p-3 text-sm"><summary className="cursor-pointer font-medium">{t('theme_bindings')}</summary><p className="mt-2">{t('theme_binding_help')}</p><pre dir="ltr" className="mt-2 overflow-auto whitespace-pre-wrap">{'site.title · site.description · site.language · site.direction · site.base_address · site.home · site.home_label · site.sitemap · site.navigation\npage.kind · page.title · page.description · page.language · page.direction · page.canonical · page.content_id · page.revision_id · page.published_at · page.modified_at\nentries[].title · entries[].url · entries[].description · entries[].kind · entries[].published_at · entries[].modified_at\nsettings.key · assets["assets/file.css"]\n{{ body }}'}</pre></details>
      <div className="flex flex-wrap gap-2">
        {pending?<button className={primary} disabled={busy} onClick={()=>void send(pending)}>{t('retry_exact')}</button>:<button className={primary} disabled={readonly||!themeId||!draft.name.trim()||!!conflict} onClick={save}>{selected&&selected!==head?t('restore_revision'):t('save_draft')}</button>}
        {(!editing||selected)&&<a className={secondary} href={action(ctx,'theme-export',{revision:selected})}>{t('theme_export')}</a>}
        {themeId&&selected&&<button className={secondary} disabled={blocked} onClick={()=>void compareHead()}>{t('compare_current')}</button>}
        {ctx.can_publish&&(!editing||selected)&&<button className={secondary} disabled={blocked||dirty} onClick={()=>void select()}>{t('select_revision')}</button>}
        {ctx.can_publish&&<Link href={address(ctx,{view:'publication'})} className={secondary}>{t('review_publication')}</Link>}
      </div>
      {conflict&&<div className="rounded border border-amber-200 bg-amber-50 p-3 space-y-2"><p className="text-sm">{t('theme_conflict')}</p><div className="flex flex-wrap gap-2"><button className={secondary} disabled={blocked} onClick={()=>{if(window.confirm(t('use_current_confirm')))install(conflict)}}>{t('use_current')}</button><button className={secondary} disabled={blocked} onClick={()=>{if(window.confirm(t('reconcile_confirm'))){setHead(conflict.head_revision);setConflict(null);setMessage('manual_reconciliation')}}}>{t('reconcile_manually')}</button></div></div>}
      {compare&&<div className="space-y-2"><h3 className="font-medium text-sm">{t('compare_current')}</h3><div className="grid grid-cols-2 gap-2 text-xs"><span>{t('comparison_yours')}</span><span>{t('comparison_current')}</span></div>{slots.includes(tab as Slot)?<Suspense fallback={<p>{t('loading_editorial')}</p>}><Diff file={tab} left={draft.sources[tab as Slot]} right={compare.source.sources[tab as Slot]} leftLabel={t('comparison_yours')} rightLabel={t('comparison_current')}/></Suspense>:<div className="grid gap-2 sm:grid-cols-2">{[tab==='settings'?settings+'\n'+resources:pretty(draft.assets),tab==='settings'?pretty(compare.source.settings)+'\n'+pretty(compare.source.external_resources):pretty(compare.source.assets)].map((value,i)=><pre key={i} dir="ltr" className="min-w-0 overflow-auto rounded bg-slate-50 p-3 text-xs">{value}</pre>)}</div>}<button className={secondary} onClick={()=>setCompare(null)}>{t('close')}</button></div>}
    </section>
    {themeId&&view.history.items.length>0&&<section className={panel}><h2 className="font-semibold">{t('history')}</h2><div className="divide-y divide-slate-200">{view.history.items.map(item=><div key={item.id} className="flex flex-wrap items-center justify-between gap-2 py-3"><div className="min-w-0"><p dir="auto">{item.name}</p><p dir="ltr" className="break-all text-xs text-slate-500">{item.id} · {item.created_at}</p></div><button className={secondary} disabled={blocked} onClick={()=>void load(themeId,item.id)}>{t('theme_open_revision')}</button></div>)}</div>{view.history.next&&<button className={secondary} disabled={blocked} onClick={()=>void more(true)}>{t('next_page')}</button>}</section>}
    {(!editing||selected)&&<section className={panel}><h2 className="font-semibold">{t('theme_preview')}</h2><p className="text-sm">{t('theme_preview_help')}</p><p dir="ltr" className="break-all text-xs">{view.preview_address||t('theme_isolated_profile_required')}</p>
      {ctx.can_read&&<label className="flex gap-2 items-center text-sm"><input type="checkbox" checked={privateContent} onChange={e=>{setPrivateContent(e.target.checked);setPreview(null);if(e.target.checked)void listContent(kind)}}/>{t('theme_private_snapshot')}</label>}
      {privateContent&&<div className="space-y-2"><div className="flex gap-2">{(['posts','pages'] as const).map(k=><button key={k} className={secondary} aria-pressed={kind===k} disabled={busy} onClick={()=>void listContent(k)}>{t(k)}</button>)}</div>{contents?.items.map(item=><label key={item.id} className="flex items-center gap-2 rounded border border-slate-200 p-2 text-sm"><input type="radio" name="preview-content" checked={content?.id===item.id} onChange={()=>{setContent(item);setPreview(null)}}/><span dir="auto">{item.title}<span className="block break-all text-xs" dir="ltr">{item.head_revision}</span></span></label>)}{contents?.next&&<button className={secondary} disabled={busy} onClick={()=>void listContent(kind,contents.next!)}>{t('next_page')}</button>}</div>}
      <label className="flex gap-2 items-center text-sm"><input type="checkbox" checked={external} onChange={e=>{setExternal(e.target.checked);setPreview(null)}}/>{t('theme_preview_external')}</label><p className="text-sm text-slate-600">{t('theme_preview_privacy')}</p>
      <button className={primary} disabled={blocked||dirty||!view.preview_address||(privateContent&&!content)} onClick={()=>void preparePreview()}>{t('theme_prepare_preview')}</button>
      {preview&&<div className="space-y-2 rounded border border-slate-200 p-3"><dl className="text-xs break-all space-y-1"><dt>{t('theme_revision')}</dt><dd dir="ltr">{preview.theme_revision||t('theme_builtin')}</dd><dt>{t('theme_content_revision')}</dt><dd dir="ltr">{preview.content_revision||t('theme_sample')}</dd><dt>{t('theme_preview_expires')}</dt><dd dir="ltr">{preview.expires_at}</dd></dl><a className={primary} href={preview.url} target="_blank" rel="noopener noreferrer">{t('theme_open_preview')}</a></div>}
    </section>}
  </div>
}
