// SPDX-License-Identifier: MPL-2.0
import {Link,router} from '@inertiajs/react'
import {Fragment,lazy,Suspense,useEffect,useRef,useState,type FormEvent} from 'react'
import type {JSONContent} from '@tiptap/core'
import type {Translate} from '../language'
const RichDocument=lazy(()=>import('./RichDocument'))

export type Workspace={site:string;actor_key:string;public_address:string;management_address:string;selected_site?:string|null;can_read:boolean;can_edit:boolean;can_media:boolean;can_publish:boolean;can_theme:boolean}
type Page<T>={items:T[];next:string|null}
type Summary={id:string;kind:'post'|'page';head_revision:string;title:string;route:string;created_at:string;modified_at:string;intended_revision?:string|null;active_revision?:string|null}
type EditLock={id:string;actor_key:string;acquired_at:string}
type Revision={content_id:string;kind:'post'|'page';head_revision:string;revision_id:string;parent_revision:string|null;schema_version:number;title:string;description:string;route:string;language:string;direction:'ltr'|'rtl'|'auto';document:JSONContent;actor_key:string;created_at:string;document_error:string|null;edit_lock:EditLock|null}
type History={id:string;parent_revision:string|null;title:string;route:string;created_at:string;actor_key:string}
export type MediaItem={media_id:string;source_id:string;filename:string;format:string;byte_count:number;created_at:string;processing_error:string|null;width:number|null;height:number|null}
type MediaHistory={head_revision:string;versions:Page<MediaItem>}
type Usage={content_id:string;expected_head:string;title:string;kind:'post'|'page';route:string;active_revision:string|null;lock_owner:string|null}
type UsageSelection={operation_id:string;content_id:string;expected_head:string}
type UsageRequest={media_id:string;from_source:string;to_source:string;selections:UsageSelection[]}
type UsageResult={content_id:string;outcome:SaveResult|null;status:string}
type Pending={content_id:string;kind:string;active_revision:string|null;intended_revision:string|null;active_route:string|null;proposed_route:string|null;title:string|null}
type Discovery={noindex:boolean;nosnippet:boolean;openai_search_opt_out:boolean;openai_training_opt_out:boolean;anthropic_search_opt_out:boolean;anthropic_training_opt_out:boolean;google_extended_opt_out:boolean}
type PublicSettingsValue={title:string;description:string;language:string;direction:'ltr'|'rtl'|'auto';navigation:{label:string;href:string}[];discovery:Discovery}
type SettingsHistory={id:string;parent_revision:string|null;actor_key:string;created_at:string}
type RobotsPlan={origin:string;base_path:string;owner:'site'|'host';excluded_bindings:string[];opt_out_agents:string[];sitemap:string|null}
type PublicSettingsView={head_revision:string|null;selected_revision:string|null;intended_revision:string|null;active_revision:string|null;settings:PublicSettingsValue;history:Page<SettingsHistory>;draft_robots:RobotsPlan;active_robots:RobotsPlan}
export type Review={theme_pending:boolean;intended_theme:string|null;active_theme:string|null;proposed_theme_name:string;previous_theme_name:string;theme_digest:string;intended_theme_id:string|null;proposed_theme_resources:Record<string,string[]>;settings_pending:boolean;intended_settings:string|null;active_settings:string|null;renderer_pending:boolean;origin_pending:boolean;robots:RobotsPlan;dependency_digest:string;proposed_settings:PublicSettingsValue;previous_settings:PublicSettingsValue;affected_articles:number|null;intent_version:string;active_generation:string|null;serving_configured:boolean;pointer_matches:boolean;prepared_operation:string|null;resume_operation:ApplyIntent|null;pending_count:number;pending:Page<Pending>}
export type EditorialProps={theme_view?:import("./Themes").ThemeView;public_settings?:PublicSettingsView;editorial_context?:Workspace;content_rows?:Page<Summary>;open_revision?:Revision;revision_history?:Page<History>;new_content_id?:string;new_document?:JSONContent;schema_version?:number;media_rows?:Page<MediaItem>;publication_review?:Review}
type Props=EditorialProps&{screen:string;csrf:string;locale:string}
type T=Translate
type RequestProps={p:Props;t:T}
type Draft={operation_id:string;content_id:string;expected_head:string|null;kind:'post'|'page';schema_version:number;title:string;description:string;route:string;language:string;direction:'ltr'|'rtl'|'auto';document:JSONContent}
type Receipt={operation_id:string;content_id:string;revision_id:string}
type SaveResult={status:'saved'|'replayed'|'head_conflict'|'operation_conflict'|'locked';receipt?:Receipt}
type ApplyIntent={operation_id:string;expected_intent:string;expected_generation:string|null;expected_dependencies?:string}
const primary='inline-flex min-h-11 items-center justify-center rounded-lg bg-slate-800 px-4 py-2 text-sm font-medium text-white hover:bg-slate-700 disabled:opacity-50'
const secondary='inline-flex min-h-10 items-center justify-center rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm font-medium text-slate-800 hover:bg-slate-100 disabled:opacity-50'
const input='w-full rounded-lg border border-slate-300 bg-white px-3 py-2 text-sm shadow-sm'
const panel='rounded-xl border border-slate-200 bg-white p-5 shadow-sm'
export function address(ctx:Workspace,parameters:Record<string,string|null|undefined>){
  const url=new URL(ctx.management_address);if(ctx.selected_site)url.searchParams.set('site',ctx.selected_site)
  for(const [k,v] of Object.entries(parameters))if(v!=null)url.searchParams.set(k,v)
  return url.toString()
}
export function action(ctx:Workspace,name:string,parameters:Record<string,string|null|undefined>={}){return address(ctx,{action:name,...parameters})}
export class RequestFailure extends Error{constructor(public status:number,public sessionChanged=false,public diagnostic?:string){super('request_failed')}}
export async function request<T>(url:string,ctx:Workspace,body?:FormData|object):Promise<T>{
  // Reuse the native session, obtain its fresh CSRF token without remounting
  // the retained workspace, and bind every subsequent mutation to the same
  // expected site/actor. The server independently checks both requests.
  const headers:Record<string,string>={Accept:'application/json','X-AChrix-Workspace-Actor':ctx.actor_key,'X-AChrix-Workspace-Site':ctx.site}
  if(body){
    const session=await request<{csrf:string}>(action(ctx,'workspace-session'),ctx)
    if(typeof session.csrf!=='string'||!session.csrf)throw new Error('unexpected_session')
    headers['X-CSRF-TOKEN']=session.csrf
    if(!(body instanceof FormData))headers['Content-Type']='application/json'
  }
  const response=await fetch(url,{method:body?'POST':'GET',credentials:'same-origin',redirect:'error',cache:'no-store',headers,body:body instanceof FormData?body:body?JSON.stringify({draft_json:JSON.stringify(body)}):undefined})
  if(!response.ok){
    let diagnostic:string|undefined
    if(response.status===422){try{const value=await response.json();if(typeof value.message==='string')diagnostic=value.message}catch{/* No trusted structured diagnostic. */}}
    throw new RequestFailure(response.status,response.headers.get('x-achrix-session-transition')==='unconfirmed',diagnostic)
  }
  if(!response.headers.get('content-type')?.includes('application/json'))throw new Error('unexpected_response')
  return response.json() as Promise<T>
}
function sessionIssue(error:unknown){return error instanceof RequestFailure&&(error.sessionChanged||[401,412,419].includes(error.status))}
export function failureMessage(error:unknown,fallback:string){return sessionIssue(error)?'session_expired':fallback}
export function known(error:unknown){return error instanceof RequestFailure&&!sessionIssue(error)&&[400,403,404,409,413,422].includes(error.status)}
function uploadRejected(error:unknown){return error instanceof RequestFailure&&!sessionIssue(error)&&[400,409,413,422].includes(error.status)}
export function useAlive(){
  const alive=useRef(false);useEffect(()=>{alive.current=true;return()=>{alive.current=false}},[]);return alive
}
export function useLeaveGuard(active:boolean,t:T){
  const guard=useRef(active);guard.current=active
  const text=useRef(t('discard_unsaved'));text.current=t('discard_unsaved')
  useEffect(()=>{const unload=(event:BeforeUnloadEvent)=>{if(guard.current){event.preventDefault();event.returnValue=''}};window.addEventListener('beforeunload',unload)
    const remove=router.on('before',event=>{if(!guard.current)return;const target=event.detail.visit.url.toString();if(target===window.location.href)return; if(!window.confirm(text.current))return false})
    return()=>{window.removeEventListener('beforeunload',unload);remove()}
  },[])
}
function Feedback({message,t}:{message:string;t:T}){return message?<p role="status" className="rounded-lg border border-slate-200 bg-slate-50 p-3 text-sm">{t(message)}</p>:null}
function More({p,next,t,extra={}}:RequestProps&{next:string|null;extra?:Record<string,string>}){return next?<Link className={secondary} href={address(p.editorial_context!,{view:p.screen,after:next,...extra})}>{t('next_page')}</Link>:null}
function mediaUrl(ctx:Workspace,item:MediaItem,kind='media-image'){return action(ctx,kind,{media:item.media_id,source:item.source_id})}
function MediaCard({ctx,item,t,choose,version}:{ctx:Workspace;item:MediaItem;t:T;choose?:()=>void;version?:boolean}){
  return <div className="min-w-0 space-y-2 rounded-lg border border-slate-200 p-3">
    {item.width!==null&&<img loading="lazy" alt="" src={mediaUrl(ctx,item)} className="h-32 w-full rounded-md bg-slate-100 object-contain"/>}
    <p dir="auto" className="break-all text-sm font-medium">{item.filename}</p>
    <p className="text-xs text-slate-500">{item.width!==null?item.width+' × '+item.height:t(item.processing_error||'media_pending')} · {new Intl.NumberFormat().format(item.byte_count)} B</p>
    {version&&<p className="break-all text-xs text-slate-500"><bdi>{item.source_id}</bdi> · {item.created_at}</p>}
    {choose?<button type="button" className={secondary} disabled={item.width===null} onClick={choose}>{t('select_media')}</button>:<a className={secondary} href={mediaUrl(ctx,item,'media-original')}>{t('download_original')}</a>}
  </div>
}
function Picker({p,t,onSelect,close}:RequestProps&{onSelect:(item:MediaItem,alt:string)=>void;close:()=>void}){
  const ctx=p.editorial_context!,alive=useAlive()
  const [rows,setRows]=useState<Page<MediaItem>|null>(null),[selected,setSelected]=useState<MediaItem|null>(null),[alt,setAlt]=useState(''),[error,setError]=useState('')
  const [busy,setBusy]=useState(false),[versions,setVersions]=useState<MediaHistory|null>(null),[asset,setAsset]=useState<string|null>(null)
  async function load(after?:string){setBusy(true);try{const page=await request<Page<MediaItem>>(action(ctx,'media-ready-list',{after}),ctx);if(alive.current)setRows(old=>({items:after?[...(old?.items||[]),...page.items]:page.items,next:page.next}))}catch(error){if(alive.current)setError(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}}
  async function loadVersions(media:string,after?:string){setBusy(true);try{const value=await request<MediaHistory>(action(ctx,'media-history',{media,after}),ctx);if(alive.current){setAsset(media);setVersions(old=>({...value,versions:{items:after?[...(old?.versions.items||[]),...value.versions.items]:value.versions.items,next:value.versions.next}}))}}catch(error){if(alive.current)setError(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}}
  useEffect(()=>{void load()},[])
  return <section className={panel+' space-y-3'} aria-label={t('select_media')}>
    <div className="flex flex-wrap items-center justify-between gap-2"><h2 className="font-semibold">{t('select_media')}</h2><button className={secondary} type="button" onClick={close}>{t('close')}</button></div>
    <Feedback message={error} t={t}/>
    {busy&&!rows&&<p role="status">{t('loading_editorial')}</p>}
    {versions?<><button type="button" className={secondary} onClick={()=>{setVersions(null);setAsset(null)}}>{t('back_to_media')}</button><div className="grid grid-cols-2 gap-3 sm:grid-cols-3">{versions.versions.items.map(item=><div key={item.source_id}><MediaCard ctx={ctx} item={item} t={t} version choose={()=>setSelected(item)}/>{item.source_id===versions.head_revision&&<p className="text-xs">{t('current_media_head')}</p>}</div>)}</div>{versions.versions.next&&asset&&<button type="button" disabled={busy} className={secondary} onClick={()=>void loadVersions(asset,versions.versions.next!)}>{t('next_page')}</button>}</>:<><div className="grid grid-cols-2 gap-3 sm:grid-cols-3">{rows?.items.map(item=><div key={item.media_id} className="space-y-2"><MediaCard ctx={ctx} item={item} t={t} choose={()=>setSelected(item)}/><button type="button" className={secondary} disabled={busy} onClick={()=>void loadVersions(item.media_id)}>{t('media_versions')}</button></div>)}</div>
    {rows&&!rows.items.length&&<p className="text-sm">{t('no_ready_media')}</p>}
    {rows?.next&&<button type="button" disabled={busy} className={secondary} onClick={()=>void load(rows.next!)}>{t('next_page')}</button>}</>}
    {selected&&<form className="space-y-3 border-t border-slate-200 pt-3" onSubmit={e=>{e.preventDefault();onSelect(selected,alt)}}><p dir="auto" className="break-all font-medium">{selected.filename}</p><label className="block space-y-1 text-sm">{t('alt_text')}<input className={input} dir="auto" value={alt} onChange={e=>setAlt(e.target.value)}/></label><p className="text-xs text-slate-500">{t('alt_help')}</p><button className={primary}>{t('insert_media')}</button></form>}
  </section>
}
function Intent({p,t,content,revision}:RequestProps&{content:string;revision:string}){
  const ctx=p.editorial_context!,alive=useAlive(),[message,setMessage]=useState(''),[busy,setBusy]=useState(false)
  async function choose(value:string|null){setBusy(true);try{
    const review=await request<Review>(action(ctx,'publication-review'),ctx)
    if(!alive.current)return
    await request(action(ctx,'publication-select'),ctx,{content_id:content,revision_id:value,expected_intent:review.intent_version,expected_generation:review.active_generation})
    if(alive.current)setMessage('publication_intent_saved')
  }catch(error){if(alive.current)setMessage(failureMessage(error,'publication_review_required'))}finally{if(alive.current)setBusy(false)}}
  return <section className={panel+' space-y-3'}><h2 className="font-semibold">{t('publication')}</h2><p className="text-sm text-slate-600">{t('intent_help')}</p><div className="flex flex-wrap gap-2"><button type="button" className={secondary} disabled={busy} onClick={()=>void choose(revision)}>{t('select_revision')}</button><button type="button" className={secondary} disabled={busy} onClick={()=>void choose(null)}>{t('withdraw_intent')}</button><Link className={secondary} href={address(ctx,{view:'publication'})}>{t('review_publication')}</Link></div><Feedback message={message} t={t}/></section>
}
// Comparison is read-only and works with the exact structured snapshots.
function Comparison({p,t,left,right,leftRevision}:{p:Props;t:T;left:Draft;right:Revision;leftRevision:string|null}){
  const ctx=p.editorial_context!
  const fields=['title','description','route','language','direction','schema_version'] as const
  const canonical=(value:unknown):string=>JSON.stringify(value,(_key,v)=>v&&typeof v==='object'&&!Array.isArray(v)?Object.fromEntries(Object.keys(v).sort().map(k=>[k,v[k]])):v)
  const sameDocument=canonical(left.document)===canonical(right.document)
  function blocks(node:JSONContent,revision:string|null):React.ReactNode {
    if(node.type==='text')return <span>{node.text}</span>
    if(node.type==='hardBreak')return <br/>
    if(node.type==='mediaReference')return <span className="block rounded border border-slate-200 p-2 text-xs" dir="auto">{(revision||ctx.can_media)&&<img loading="lazy" alt={String(node.attrs?.alt||'')} src={action(ctx,revision?'revision-image':'media-image',{content:left.content_id,revision,media:String(node.attrs?.mediaId||''),source:String(node.attrs?.sourceRevision||'')})} className="max-h-40 max-w-full object-contain"/>}{t('media')} · {String(node.attrs?.alt||'')}<span className="block break-all"><bdi>{String(node.attrs?.mediaId||'')}</bdi> / <bdi>{String(node.attrs?.sourceRevision||'')}</bdi></span></span>
    return <div className="space-y-1" dir={node.attrs?.dir||'auto'}>{node.content?.map((child,i)=><Fragment key={i}>{blocks(child,revision)}</Fragment>)}</div>
  }
  return <div className="space-y-3">
    <div className="grid gap-2 sm:grid-cols-2">
      <div className="min-w-0 space-y-2"><h3 className="font-medium">{t('comparison_yours')}</h3>{leftRevision&&<a className={secondary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:left.content_id,revision:leftRevision})}>{t('preview_saved')}</a>}</div>
      <div className="min-w-0 space-y-2"><h3 className="font-medium">{t('comparison_current')}</h3><a className={secondary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:right.content_id,revision:right.revision_id})}>{t('preview_saved')}</a></div>
    </div>
    {fields.map(field=><div key={field} className="space-y-1"><p className="text-xs font-medium text-slate-600">{t(field==='route'?'public_route':field==='language'?'content_language':field==='direction'?'content_direction':field)} · {t(left[field]===right[field]?'comparison_same':'comparison_changed')}</p><div className="grid gap-2 sm:grid-cols-2">{[left[field],right[field]].map((value,i)=><p key={i} dir="auto" className="min-w-0 whitespace-pre-wrap break-words rounded bg-slate-50 p-2 text-sm">{value}</p>)}</div></div>)}
    <p className="text-xs font-medium text-slate-600">{t('document')} · {t(sameDocument?'comparison_same':'comparison_changed')}</p>
    <div className="grid gap-2 sm:grid-cols-2">{[left.document,right.document].map((doc,i)=><div key={i} className="min-w-0 space-y-2 break-words rounded bg-slate-50 p-3 text-sm">{blocks(doc,i===0?leftRevision:right.revision_id)}<details><summary>{t('retained_document')}</summary><pre className="max-h-64 overflow-auto whitespace-pre-wrap break-all text-xs" dir="ltr">{JSON.stringify(doc,null,2)}</pre></details></div>)}</div>
  </div>
}
function Editor({p,t}:RequestProps){
  const ctx=p.editorial_context!,saved=p.open_revision,alive=useAlive()
  const initial:Draft={operation_id:'',content_id:saved?.content_id||p.new_content_id!,expected_head:saved?.head_revision||null,kind:p.screen==='posts'?'post':'page',schema_version:saved?.schema_version||p.schema_version!,title:saved?.title||'',description:saved?.description||'',route:saved?.route||'',language:saved?.language||'en',direction:saved?.direction||'auto',document:saved?.document||p.new_document!}
  const [draft,setDraft]=useState(initial),[confirmed,setConfirmed]=useState(saved?.revision_id||null),[pending,setPending]=useState<Draft|null>(null),[dirty,setDirty]=useState(false),[busy,setBusy]=useState(false),[message,setMessage]=useState(''),[invalid,setInvalid]=useState(!!saved?.document_error)
  const [picker,setPicker]=useState(false),[selection,setSelection]=useState<{item:MediaItem;alt:string}|null>(null)
  const [history,setHistory]=useState(p.revision_history),[current,setCurrent]=useState<Revision|null>(null),[lock,setLock]=useState<EditLock|null>(saved?.edit_lock||null),[editorGeneration,setEditorGeneration]=useState(0),[restoreSource,setRestoreSource]=useState<string|null>(null)
  const [conflicted,setConflicted]=useState(false)
  const old=!!saved&&confirmed===saved.revision_id&&saved.revision_id!==saved.head_revision
  const locked=!!lock&&lock.actor_key!==ctx.actor_key
  const editable=ctx.can_edit&&!old&&!invalid&&!pending&&!busy&&!locked
  async function refreshHistory(after?:string){
    if(!ctx.can_read)return
    try{const result=await request<Page<History>>(action(ctx,'content-history',{content:draft.content_id,after}),ctx);if(alive.current)setHistory(result)}catch(error){if(alive.current)setMessage(failureMessage(error,'history_unavailable'))}
  }
  async function inspectCurrent(){
    setBusy(true)
    try{const value=await request<Revision>(action(ctx,'content-revision',{content:draft.content_id}),ctx);if(alive.current){setCurrent(value);setLock(value.edit_lock)}}catch(error){if(alive.current)setMessage(failureMessage(error,'history_unavailable'))}finally{if(alive.current)setBusy(false)}
  }
  async function changeLock(acquire:boolean){
    const id=acquire?crypto.randomUUID():lock?.id
    if(!id)return
    setBusy(true);setMessage('')
    try{const result=await request<{status:string;edit_lock:EditLock|null}>(action(ctx,'content-lock'),ctx,{content_id:draft.content_id,lock_id:id,acquire});if(alive.current){setLock(result.edit_lock);setMessage(result.status==='conflict'?'lock_conflict':'lock_state_updated')}}catch(error){if(alive.current)setMessage(failureMessage(error,'lock_uncertain'))}finally{if(alive.current)setBusy(false)}
  }
  function useCurrent(keepInput:boolean){
    if(!current||!window.confirm(t(keepInput?'reconcile_confirm':'use_current_confirm')))return
    if(keepInput){setDraft(d=>({...d,expected_head:current.revision_id}));setDirty(true)}
    else{setDraft({...initial,expected_head:current.revision_id,schema_version:current.schema_version,title:current.title,description:current.description,route:current.route,language:current.language,direction:current.direction,document:current.document});setInvalid(!!current.document_error);setEditorGeneration(v=>v+1);setDirty(false)}
    if(!keepInput){setConfirmed(current.revision_id);setCurrent(null)}setConflicted(false);setRestoreSource(null);setMessage(keepInput?'manual_reconciliation':'current_loaded')
  }
  useLeaveGuard(dirty||!!pending,t)
  function change<K extends keyof Draft>(field:K,value:Draft[K]){setDraft(d=>({...d,[field]:value}));setDirty(true)}
  function acknowledge(receipt:Receipt,exact:Draft){
    if(receipt.operation_id!==exact.operation_id||receipt.content_id!==exact.content_id||!receipt.revision_id){setMessage('save_uncertain');return}
    setConfirmed(receipt.revision_id);setDraft({...exact,operation_id:'',expected_head:receipt.revision_id});setDirty(false);setPending(null);setRestoreSource(null);setConflicted(false);setCurrent(null);setMessage('draft_saved');void refreshHistory()
  }
  async function send(exact:Draft,source:string|null=restoreSource){
    const retrying=!!pending
    setPending(exact);setRestoreSource(source);setBusy(true);setMessage('')
    try{const result=await request<SaveResult>(action(ctx,source?'content-restore':'content-save'),ctx,source?{operation_id:exact.operation_id,content_id:exact.content_id,revision_id:source,expected_head:exact.expected_head}:exact);if(!alive.current)return
      if(result.receipt&&(result.status==='saved'||result.status==='replayed'))acknowledge(result.receipt,exact)
      else if(result.status==='head_conflict'||result.status==='operation_conflict'||result.status==='locked'){setPending(null);setRestoreSource(null);setConflicted(result.status==='head_conflict'&&ctx.can_read);setMessage(result.status==='locked'?'document_locked':result.status);if(ctx.can_read&&(result.status==='head_conflict'||result.status==='locked'))await inspectCurrent()}
      else setMessage('save_uncertain')
    }catch(error){if(alive.current){if(known(error)&&!retrying){setPending(null);setRestoreSource(null);setMessage('save_rejected')}else setMessage(failureMessage(error,'save_uncertain'))}}finally{if(alive.current)setBusy(false)}
  }
  async function reconcile(){if(!pending)return;setBusy(true);try{const receipt=await request<Receipt|null>(action(ctx,'content-receipt',{op:pending.operation_id}),ctx);if(!alive.current)return;if(receipt)acknowledge(receipt,pending);else setMessage('save_uncertain')}catch(error){if(alive.current)setMessage(failureMessage(error,'save_uncertain'))}finally{if(alive.current)setBusy(false)}}
  return <div className="space-y-4">
    <div className="flex flex-wrap items-center justify-between gap-2"><Link className={secondary} href={address(ctx,{view:p.screen})}>{t('back_to_content')}</Link><div className="flex flex-wrap gap-2">
      {confirmed&&ctx.can_read&&<a className={secondary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:draft.content_id,revision:confirmed})}>{t('preview_saved')}</a>}
      {ctx.can_edit&&!old&&!invalid&&<button type="button" className={primary} disabled={busy||!!pending||locked||conflicted||!draft.title.trim()||!draft.route} onClick={()=>void send({...draft,operation_id:crypto.randomUUID()},null)}>{t('save_draft')}</button>}
    </div></div>
    <Feedback message={message} t={t}/>
    {pending&&<div className={panel+' space-y-2'}><p className="text-sm">{t('uncertain_help')}</p><p className="break-all text-xs" dir="ltr">{pending.operation_id}</p><div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void reconcile()}>{t('inspect_receipt')}</button><button className={primary} disabled={busy} onClick={()=>void send(pending)}>{t('retry_exact')}</button></div></div>}
    <p className="text-xs text-slate-500 break-all">{t('saved_revision')} · <bdi>{confirmed||t('not_saved')}</bdi>{dirty?' · '+t('unsaved'):''}</p>
    {old&&<p className="rounded-lg bg-slate-100 p-3 text-sm">{t('historical_revision')}</p>}
    {ctx.can_read&&confirmed&&<section className={panel+' space-y-2'}><h2 className="font-semibold">{t('editing_lock')}</h2><p className="text-sm">{t(lock?(locked?'document_locked':'own_lock'):'document_unlocked')}</p>{lock&&<p className="break-all text-xs"><bdi>{lock.actor_key}</bdi> · <bdi>{lock.acquired_at}</bdi></p>}<div className="flex flex-wrap gap-2"><button type="button" className={secondary} disabled={busy||!!pending} onClick={()=>void inspectCurrent()}>{t('compare_current')}</button>{ctx.can_edit&&(!lock||!locked||ctx.can_publish)&&<button type="button" className={secondary} disabled={busy||!!pending} onClick={()=>{if(!locked||window.confirm(t('recover_lock_confirm')))void changeLock(!lock)}}>{t(lock?'unlock_document':'lock_document')}</button>}</div></section>}
    {current&&<section className={panel+' space-y-3'}><h2 className="font-semibold">{t('compare_current')}</h2><p className="text-xs break-all"><bdi>{current.revision_id}</bdi> · <bdi>{current.actor_key}</bdi> · <bdi>{current.created_at}</bdi></p><Comparison p={p} t={t} left={draft} right={current} leftRevision={dirty?null:confirmed}/><div className="flex flex-wrap gap-2">{ctx.can_edit&&<button className={secondary} disabled={busy||!!pending} onClick={()=>useCurrent(false)}>{t('use_current')}</button>}{ctx.can_edit&&!old&&conflicted&&!current.document_error&&<button className={secondary} disabled={busy||!!pending||locked} onClick={()=>useCurrent(true)}>{t('reconcile_manually')}</button>}{ctx.can_edit&&old&&!invalid&&!locked&&confirmed&&current.revision_id!==confirmed&&<button className={primary} disabled={busy||!!pending} onClick={()=>{if(window.confirm(t('restore_confirm')))void send({...draft,expected_head:current.revision_id,operation_id:crypto.randomUUID()},confirmed)}}>{t('restore_revision')}</button>}<button className={secondary} onClick={()=>setCurrent(null)}>{t('close')}</button></div></section>}
    {invalid?<section className={panel+' space-y-2'}><p role="alert">{t('unsupported_document')}</p><textarea className={input+' min-h-64 font-mono'} dir="ltr" readOnly value={JSON.stringify(draft.document,null,2)} aria-label={t('retained_document')}/></section>:
    <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_17rem]">
      <div className="min-w-0 space-y-3">
        <label className="block space-y-1 text-sm font-medium">{t('title')}<input className={input+' text-lg'} dir="auto" value={draft.title} disabled={!editable} onChange={e=>change('title',e.target.value)}/></label>
        <Suspense fallback={<p role="status">{t('loading_editorial')}</p>}><RichDocument key={editorGeneration} initial={draft.document} editable={editable} direction={draft.direction} context={ctx} revision={confirmed?{content_id:draft.content_id,revision_id:confirmed}:undefined} selected={selection?.item||null} selectedAlt={selection?.alt||''} clearSelection={()=>setSelection(null)} onUpdate={value=>change('document',value)} onInvalid={()=>setInvalid(true)} t={t}/></Suspense>
        {editable&&ctx.can_media&&<button type="button" className={secondary} onClick={()=>setPicker(v=>!v)}>{t('insert_media')}</button>}
        {picker&&editable&&<Picker p={p} t={t} close={()=>setPicker(false)} onSelect={(item,alt)=>{setSelection({item,alt});setPicker(false)}}/>}
      </div>
      <details open className={panel+' h-fit space-y-4'}><summary className="cursor-pointer font-semibold">{t('details')}</summary>
        <label className="block space-y-1 text-sm">{t('public_route')}<input className={input} dir="ltr" value={draft.route} disabled={!editable} placeholder="/article" onChange={e=>change('route',e.target.value)}/></label>
        <label className="block space-y-1 text-sm">{t('description')}<textarea className={input} rows={4} dir="auto" value={draft.description} disabled={!editable} onChange={e=>change('description',e.target.value)}/></label>
        <label className="block space-y-1 text-sm">{t('content_language')}<input className={input} dir="ltr" value={draft.language} disabled={!editable} onChange={e=>change('language',e.target.value)}/></label>
        <div className="space-y-1 text-sm"><label htmlFor="editorial-content-direction">{t('content_direction')}</label><select id="editorial-content-direction" className={input} value={draft.direction} disabled={!editable} onChange={e=>change('direction',e.target.value as Draft['direction'])}><option value="auto">{t('direction_auto')}</option><option value="ltr">LTR</option><option value="rtl">RTL</option></select></div>
      </details>
    </div>}
    {ctx.can_publish&&confirmed&&!invalid&&<Intent p={p} t={t} content={draft.content_id} revision={confirmed}/>}
    {history&&<section className={panel+' space-y-3'}><h2 className="font-semibold">{t('history')}</h2><div className="divide-y divide-slate-200">{history.items.map(row=><div key={row.id} className="flex flex-wrap items-center justify-between gap-2 py-3"><div className="min-w-0"><p dir="auto" className="break-words text-sm font-medium">{row.title}</p><p className="break-all text-xs text-slate-500"><bdi>{row.id}</bdi> · <bdi>{row.actor_key}</bdi> · {row.created_at}</p></div><Link className={secondary} href={address(ctx,{view:p.screen,content:draft.content_id,revision:row.id})}>{t('open_revision')}</Link></div>)}</div>{history.next&&<button className={secondary} disabled={busy||!!pending} onClick={()=>void refreshHistory(history.next!)}>{t('next_page')}</button>}</section>}
  </div>
}
function ContentList({p,t}:RequestProps){
  const ctx=p.editorial_context!,rows=p.content_rows
  return <section className={panel+' space-y-4'}><div className="flex flex-wrap justify-between gap-2"><h2 className="font-semibold">{t(p.screen)}</h2>{ctx.can_edit&&<Link className={primary} href={address(ctx,{view:p.screen,new:'1'})}>{t('new_draft')}</Link>}</div>
    {ctx.can_read&&rows?.items.length===0&&<p className="text-sm text-slate-600">{t('no_content')}</p>}
    {!ctx.can_read&&<p className="text-sm text-slate-600">{t('draft_only_help')}</p>}
    <div className="divide-y divide-slate-200">{rows?.items.map(row=><div key={row.id} className="flex flex-wrap items-center justify-between gap-3 py-3"><div className="min-w-0"><p dir="auto" className="break-words font-medium">{row.title}</p><p dir="ltr" className="break-all text-xs text-slate-500">{row.route}</p><p className="break-all text-xs text-slate-500">{t('saved_revision')} · <bdi>{row.head_revision}</bdi></p><p className="text-xs">{t(row.active_revision?(row.intended_revision===null?'withdraw_pending':row.active_revision===row.intended_revision?'published':'publication_pending'):(row.intended_revision?'publication_pending':'draft'))}</p></div><Link className={secondary} href={address(ctx,{view:p.screen,content:row.id})}>{t('open_revision')}</Link></div>)}</div>
    {rows&&<More p={p} t={t} next={rows.next}/>}
  </section>
}
type UploadMode='version'|'usages'|'independent'
type UploadRequest={media_id:string;source_id:string;expected_head:string|null;file:File;filename:string;mode:UploadMode;previous:MediaItem|null}
function Media({p,t}:RequestProps){
  const ctx=p.editorial_context!,alive=useAlive()
  const [file,setFile]=useState<File|null>(null),[filename,setFilename]=useState(''),[mode,setMode]=useState<UploadMode>('independent'),[pending,setPending]=useState<UploadRequest|null>(null),[busy,setBusy]=useState(false),[message,setMessage]=useState('')
  const [added,setAdded]=useState<MediaItem[]>([]),[asset,setAsset]=useState<string|null>(null),[history,setHistory]=useState<MediaHistory|null>(null)
  const [review,setReview]=useState<{from:MediaItem;to:MediaItem;rows:Page<Usage>}|null>(null),[selected,setSelected]=useState<UsageSelection[]>([]),[batch,setBatch]=useState<UsageRequest|null>(null),[results,setResults]=useState<UsageResult[]>([])
  useLeaveGuard(!!pending||!!batch,t)
  async function loadHistory(media:string,after?:string){
    const value=await request<MediaHistory>(action(ctx,'media-history',{media,after}),ctx)
    if(!alive.current)return
    setAsset(media);setHistory(old=>({...value,versions:{items:after?[...(old?.versions.items||[]),...value.versions.items]:value.versions.items,next:value.versions.next}}))
    const head=value.versions.items.find(item=>item.source_id===value.head_revision)
    if(head)setAdded(rows=>[head,...rows.filter(row=>row.media_id!==head.media_id)])
    return value
  }
  async function manage(item:MediaItem){setBusy(true);setMessage('');setReview(null);setResults([]);setSelected([]);try{await loadHistory(item.media_id);if(alive.current)setMode('version')}catch(error){if(alive.current)setMessage(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}}
  async function loadUsages(from:MediaItem,to:MediaItem,after?:string){
    const value=await request<Page<Usage>>(action(ctx,'media-usages',{media:from.media_id,source:from.source_id,after}),ctx)
    if(alive.current)setReview(old=>({from,to,rows:{items:after?[...(old?.rows.items||[]),...value.items]:value.items,next:value.next}}))
  }
  async function inspectUsages(from:MediaItem,to:MediaItem){setBusy(true);setMessage('');setSelected([]);setResults([]);try{await loadUsages(from,to)}catch(error){if(alive.current)setMessage(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}}
  async function upload(exact:UploadRequest){
    const retrying=!!pending
    let confirmed=false
    setPending(exact);setBusy(true);setMessage('')
    try{const data=new FormData();data.append('media_id',exact.media_id);data.append('source_id',exact.source_id);data.append('file',exact.file);data.append('filename',exact.filename);if(exact.expected_head)data.append('expected_head',exact.expected_head);const item=await request<MediaItem>(action(ctx,'media-upload'),ctx,data);if(!alive.current)return
      if(item.media_id!==exact.media_id||item.source_id!==exact.source_id)throw new Error('unknown_upload')
      confirmed=true
      const previous=exact.previous
      await loadHistory(item.media_id)
      if(!alive.current)return
      setReview(null);setResults([]);setSelected([])
      if(exact.mode==='usages'&&previous&&item.width!==null)await loadUsages(previous,item)
      if(!alive.current)return
      setPending(null);setFile(null);setFilename('');setMode('version');setMessage(item.width!==null?'media_ready':'media_processing_failed')
    }catch(error){if(alive.current){if(uploadRejected(error)&&!retrying&&!confirmed){setPending(null);setMessage('upload_rejected')}else setMessage(failureMessage(error,'upload_uncertain'))}}finally{if(alive.current)setBusy(false)}
  }
  async function retry(item:MediaItem){setBusy(true);setMessage('');try{await request<MediaItem>(action(ctx,'media-prepare'),ctx,{media_id:item.media_id,source_id:item.source_id});await loadHistory(item.media_id)}catch(error){if(alive.current)setMessage(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}}
  async function update(exact:UsageRequest){setBatch(exact);setBusy(true);setMessage('');try{
    const response=await request<UsageResult[]>(action(ctx,'media-update-usages'),ctx,exact)
    if(!alive.current)return
    if(!Array.isArray(response)||response.length!==exact.selections.length||response.some((row,index)=>row.content_id!==exact.selections[index].content_id||(row.outcome?.receipt&&(row.outcome.receipt.content_id!==row.content_id||row.outcome.receipt.operation_id!==exact.selections[index].operation_id))))throw new Error('uncertain_batch')
    setResults(response);if(response.every(row=>row.status!=='unconfirmed')){setBatch(null);setSelected([])}setMessage('media_usage_results')
  }catch(error){if(alive.current)setMessage(failureMessage(error,'media_usage_uncertain'))}finally{if(alive.current)setBusy(false)}}
  const rows=[...added,...(p.media_rows?.items||[]).filter(row=>!added.some(item=>item.media_id===row.media_id))]
  const head=history?.versions.items.find(item=>item.source_id===history.head_revision)
  const blocked=busy||!!pending||!!batch
  return <div className="space-y-4"><section className={panel+' space-y-3'}><div className="flex flex-wrap items-center justify-between gap-2"><h2 className="font-semibold">{t('upload_media')}</h2>{asset&&<button type="button" className={secondary} disabled={blocked} onClick={()=>{setAsset(null);setHistory(null);setMode('independent');setReview(null);setResults([]);setSelected([])}}>{t('new_media_asset')}</button>}</div><p className="text-sm text-slate-600">{t('media_help')}</p>
    {asset&&head&&<p dir="auto" className="break-all text-sm font-medium">{head.filename} · <bdi>{history?.head_revision}</bdi></p>}
    {asset&&<fieldset className="space-y-2" disabled={blocked}><legend className="font-medium text-sm">{t('media_upload_choice')}</legend>{(['version','usages','independent'] as const).map(value=><label key={value} className="flex items-start gap-2 text-sm"><input type="radio" name="media-mode" checked={mode===value} onChange={()=>setMode(value)}/><span>{t('media_mode_'+value)}<span className="block text-xs text-slate-600">{t('media_mode_'+value+'_help')}</span></span></label>)}</fieldset>}
    <form className="space-y-3" onSubmit={(e:FormEvent)=>{e.preventDefault();if(file&&(mode==='independent'||(asset&&history)))void upload({media_id:mode==='independent'?crypto.randomUUID():asset!,source_id:crypto.randomUUID(),expected_head:mode==='independent'?null:history!.head_revision,file,filename:mode==='independent'?filename:file.name,mode,previous:mode==='usages'?(head||null):null})}}><label className="block space-y-1 text-sm">{t('choose_image')}<input type="file" accept="image/png,image/jpeg" disabled={blocked} className={input} onChange={e=>{const next=e.target.files?.[0]||null;setFile(next);setFilename(next?.name||'')}}/></label>{mode==='independent'&&file&&<label className="block space-y-1 text-sm">{t('media_filename')}<input className={input} dir="auto" required disabled={blocked} value={filename} onChange={e=>setFilename(e.target.value)}/></label>}<button className={primary} disabled={!file||blocked||(mode==='independent'&&!filename.trim())}>{t('upload_media')}</button></form>
    {pending&&<button className={secondary} disabled={busy} onClick={()=>void upload(pending)}>{t('retry_exact')}</button>}<Feedback message={message} t={t}/></section>
    {history&&asset&&<section className={panel+' space-y-3'}><h2 className="font-semibold">{t('media_versions')}</h2><div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">{history.versions.items.map(item=><div key={item.source_id} className="space-y-2"><MediaCard item={item} ctx={ctx} t={t} version/>{item.source_id===history.head_revision&&<p className="text-xs font-medium">{t('current_media_head')}</p>}{item.width===null&&<button className={secondary} disabled={blocked} onClick={()=>void retry(item)}>{t('prepare_media')}</button>}{head&&head.width!==null&&item.source_id!==head.source_id&&<button className={secondary} disabled={blocked} onClick={()=>void inspectUsages(item,head)}>{t('review_media_usages')}</button>}</div>)}</div>{history.versions.next&&<button className={secondary} disabled={blocked} onClick={()=>{setBusy(true);void loadHistory(asset,history.versions.next!).catch(error=>setMessage(failureMessage(error,'request_failed'))).finally(()=>setBusy(false))}}>{t('next_page')}</button>}</section>}
    {review&&<section className={panel+' space-y-3'}><h2 className="font-semibold">{t('review_media_usages')}</h2><p className="text-sm">{t('media_usage_help')}</p><div className="grid gap-2 sm:grid-cols-2"><MediaCard item={review.from} ctx={ctx} t={t} version/><MediaCard item={review.to} ctx={ctx} t={t} version/></div>
      {review.rows.items.map(row=><label key={row.content_id} className="flex items-start gap-2 border-b border-slate-200 py-2"><input type="checkbox" disabled={blocked} checked={selected.some(s=>s.content_id===row.content_id)} onChange={e=>setSelected(old=>e.target.checked?[...old,{content_id:row.content_id,expected_head:row.expected_head,operation_id:crypto.randomUUID()}]:old.filter(s=>s.content_id!==row.content_id))}/><span className="min-w-0 break-words text-sm">{row.title}<span className="block text-xs text-slate-500"><bdi>{row.route}</bdi> · <bdi>{row.expected_head}</bdi>{row.active_revision?' · '+t('published'):''}{row.lock_owner?' · '+t('editing_lock')+' '+row.lock_owner:''}</span></span></label>)}
      {!review.rows.items.length&&<p className="text-sm">{t('no_media_usages')}</p>}{review.rows.next&&<button className={secondary} disabled={blocked} onClick={()=>{setBusy(true);void loadUsages(review.from,review.to,review.rows.next!).catch(error=>setMessage(failureMessage(error,'request_failed'))).finally(()=>setBusy(false))}}>{t('next_page')}</button>}
      <div className="flex flex-wrap gap-2"><button className={primary} disabled={blocked||!selected.length} onClick={()=>{if(window.confirm(t('media_usage_confirm')))void update({media_id:review.from.media_id,from_source:review.from.source_id,to_source:review.to.source_id,selections:selected})}}>{t('update_selected_usages')} ({selected.length})</button><button className={secondary} disabled={blocked} onClick={()=>void inspectUsages(review.from,review.to)}>{t('refresh_review')}</button>{batch&&<button className={secondary} disabled={busy} onClick={()=>void update(batch)}>{t('retry_exact')}</button>}</div>
      {results.map(row=><p key={row.content_id} className="break-all text-sm"><bdi>{row.content_id}</bdi> · {t(row.outcome?.status==='saved'?'draft_saved':row.outcome?.status||row.status)} {row.outcome?.receipt&&<Link className="underline" href={address(ctx,{view:review.rows.items.find(item=>item.content_id===row.content_id)?.kind==='page'?'pages':'posts',content:row.content_id,revision:row.outcome.receipt.revision_id})}>{t('open_revision')}</Link>}</p>)}{results.length>0&&<Link className={secondary} href={address(ctx,{view:'publication'})}>{t('review_publication')}</Link>}</section>}
    <section className={panel+' space-y-3'}><h2 className="font-semibold">{t('media')}</h2>{!rows.length&&<p className="text-sm">{t('no_ready_media')}</p>}<div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">{rows.map(item=><div key={item.media_id} className="space-y-2"><MediaCard item={item} ctx={ctx} t={t}/><button className={secondary} disabled={blocked} onClick={()=>void manage(item)}>{t('media_versions')}</button>{item.width===null&&<button className={secondary} disabled={blocked} onClick={()=>void retry(item)}>{t('prepare_media')}</button>}</div>)}</div>{p.media_rows&&<More p={p} t={t} next={p.media_rows.next}/>}</section></div>
}
const discoveryKeys: (keyof Discovery)[]=['noindex','nosnippet','openai_search_opt_out','openai_training_opt_out','anthropic_search_opt_out','anthropic_training_opt_out','google_extended_opt_out']
function RobotsSummary({value,t}:{value:RobotsPlan;t:T}){
  return <div className="space-y-2 rounded-lg border border-slate-200 bg-slate-50 p-3 text-sm">
    <p className="font-medium">{t(value.owner==='site'?'robots_site_owner':'robots_host_owner')}</p>
    <p className="break-all" dir="ltr">{value.origin}/robots.txt</p>
    <p>{t('robots_scope')} · <bdi className="break-all">{value.base_path}</bdi></p>
    {value.excluded_bindings.length>0&&<p>{t('robots_exclusions')} · <bdi className="break-all">{value.excluded_bindings.join(', ')}</bdi></p>}
    <p>{t('robots_opt_outs')} · <bdi>{value.opt_out_agents.join(', ')||t('none')}</bdi></p>
    {value.sitemap&&<p className="break-all" dir="ltr">{value.sitemap}</p>}
    <p className="text-xs text-slate-600">{t(value.owner==='site'?'robots_site_help':'robots_host_help')}</p>
  </div>
}
function SettingsChanges({before,after,t}:{before:PublicSettingsValue;after:PublicSettingsValue;t:T}){
  const fields=['title','description','language','direction'] as const
  const changes=fields.filter(key=>before[key]!==after[key])
  const discovery=discoveryKeys.filter(key=>before.discovery[key]!==after.discovery[key])
  const navChanged=JSON.stringify(before.navigation)!==JSON.stringify(after.navigation)
  return <div className="space-y-2 text-sm">
    {changes.map(key=><div key={key}><p className="font-medium">{t('public_'+key)}</p><div className="grid gap-2 sm:grid-cols-2"><p dir="auto" className="break-words rounded bg-slate-50 p-2">{before[key]||'—'}</p><p dir="auto" className="break-words rounded bg-slate-50 p-2">{after[key]||'—'}</p></div></div>)}
    {navChanged&&<div><p className="font-medium">{t('public_navigation')}</p><div className="grid gap-2 sm:grid-cols-2">{[before.navigation,after.navigation].map((links,i)=><ul key={i} className="space-y-1 rounded bg-slate-50 p-2">{links.map((link,j)=><li key={j} dir="auto" className="break-all">{link.label} · <bdi>{link.href}</bdi></li>)}{!links.length&&<li>—</li>}</ul>)}</div></div>}
    {discovery.map(key=><p key={key}>{t('discovery_'+key)} · {t(before.discovery[key]?'preference_opt_out':'preference_unrestricted')} → {t(after.discovery[key]?'preference_opt_out':'preference_unrestricted')}</p>)}
    {!changes.length&&!discovery.length&&!navChanged&&<p>{t('comparison_same')}</p>}
  </div>
}
type SettingsSave={revision_id:string;expected_head:string|null;settings:PublicSettingsValue}
function PublicSettings({p,t}:RequestProps){
  const ctx=p.editorial_context!,alive=useAlive()
  const [view,setView]=useState(p.public_settings!),[draft,setDraft]=useState(p.public_settings!.settings),[pending,setPending]=useState<SettingsSave|null>(null),[busy,setBusy]=useState(false),[message,setMessage]=useState(''),[conflict,setConflict]=useState<PublicSettingsView|null>(null)
  const dirty=JSON.stringify(draft)!==JSON.stringify(view.settings)
  const historical=view.selected_revision!==view.head_revision
  const editable=!historical&&!busy&&!pending&&!conflict
  useLeaveGuard(dirty||!!pending,t)
  async function fetchView(revision?:string|null,after?:string){return request<PublicSettingsView>(action(ctx,'public-settings',{revision,after}),ctx)}
  async function open(revision?:string|null,after?:string){
    if(dirty&&!window.confirm(t('discard_unsaved')))return
    setBusy(true);setMessage('')
    try{const next=await fetchView(revision,after);if(alive.current){setView(next);setDraft(next.settings);setConflict(null)}}catch(error){if(alive.current)setMessage(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}
  }
  async function save(exact:SettingsSave){
    const retrying=!!pending
    let confirmed=false
    setPending(exact);setBusy(true);setMessage('')
    try{const result=await request<{status:string;revision_id:string}>(action(ctx,'public-settings-save'),ctx,exact)
      if(!alive.current)return
      if(result.revision_id!==exact.revision_id)throw new Error('unknown_save')
      if(result.status==='saved'||result.status==='replayed'){
        confirmed=true
        const next=await fetchView(result.revision_id)
        if(alive.current){setView(next);setDraft(next.settings);setPending(null);setMessage('public_settings_saved')}
      }else if(result.status==='head_conflict'||result.status==='operation_conflict'){
        setPending(null);setMessage(result.status)
        if(result.status==='head_conflict'){const latest=await fetchView();if(alive.current)setConflict(latest)}
      }else throw new Error('unknown_save')
    }catch(error){if(alive.current){if(known(error)&&!retrying&&!confirmed){setPending(null);setMessage('public_settings_rejected')}else setMessage(failureMessage(error,'public_settings_uncertain'))}}finally{if(alive.current)setBusy(false)}
  }
  async function select(revision:string|null){
    setBusy(true);setMessage('')
    try{const review=await request<Review>(action(ctx,'publication-review'),ctx)
      await request(action(ctx,'public-settings-select'),ctx,{revision_id:revision,expected_intent:review.intent_version,expected_generation:review.active_generation})
      const next=await fetchView(view.selected_revision);if(alive.current){setView(next);setDraft(next.settings);setMessage('publication_intent_saved')}
    }catch(error){if(alive.current)setMessage(failureMessage(error,'publication_review_required'))}finally{if(alive.current)setBusy(false)}
  }
  const blocked=busy||!!pending
  function setField<K extends keyof PublicSettingsValue>(key:K,value:PublicSettingsValue[K]){setDraft(old=>({...old,[key]:value}))}
  function move(index:number,delta:number){const next=[...draft.navigation];[next[index],next[index+delta]]=[next[index+delta],next[index]];setField('navigation',next)}
  return <section className={panel+' space-y-4'}><h2 className="text-lg font-semibold">{t('public_settings')}</h2><p className="text-sm text-slate-600">{t('public_settings_help')}</p>
    <dl className="grid gap-2 rounded-lg bg-slate-50 p-3 text-sm">{([['saved_revision',view.selected_revision],['settings_intended',view.intended_revision],['settings_active',view.active_revision]] as const).map(([label,id])=><div key={label}><dt className="text-slate-600">{t(label)}</dt><dd className="break-all"><bdi>{id||t('settings_builtin')}</bdi></dd></div>)}</dl>
    {historical&&<p className="text-sm">{t('historical_revision')}</p>}
    <form className="space-y-4" onSubmit={e=>{e.preventDefault();if(editable&&dirty)void save({revision_id:crypto.randomUUID(),expected_head:view.head_revision,settings:draft})}}>
    <fieldset disabled={!editable} className="space-y-3">
      <label className="block space-y-1 text-sm">{t('public_title')}<input className={input} dir="auto" value={draft.title} onChange={e=>setField('title',e.target.value)}/></label>
      <label className="block space-y-1 text-sm">{t('public_description')}<textarea className={input} dir="auto" rows={3} value={draft.description} onChange={e=>setField('description',e.target.value)}/></label>
      <div className="grid gap-3 sm:grid-cols-2"><label className="block space-y-1 text-sm">{t('public_language')}<input className={input} dir="ltr" required value={draft.language} onChange={e=>setField('language',e.target.value)}/></label><label className="block space-y-1 text-sm">{t('public_direction')}<select className={input} value={draft.direction} onChange={e=>setField('direction',e.target.value as PublicSettingsValue['direction'])}><option value="ltr">LTR</option><option value="rtl">RTL</option><option value="auto">Auto</option></select></label></div>
      <fieldset className="space-y-2"><legend className="font-medium">{t('public_navigation')}</legend>{draft.navigation.map((link,i)=><div key={i} className="space-y-2 rounded-lg border border-slate-200 p-3"><div className="grid gap-2 sm:grid-cols-2"><label className="block space-y-1 text-sm">{t('nav_label')}<input required dir="auto" className={input} value={link.label} onChange={e=>setField('navigation',draft.navigation.map((l,j)=>j===i?{...l,label:e.target.value}:l))}/></label><label className="block space-y-1 text-sm">{t('nav_href')}<input required dir="ltr" className={input} value={link.href} onChange={e=>setField('navigation',draft.navigation.map((l,j)=>j===i?{...l,href:e.target.value}:l))}/></label></div><div className="flex flex-wrap gap-2"><button type="button" className={secondary} disabled={i===0} onClick={()=>move(i,-1)}>{t('move_up')}</button><button type="button" className={secondary} disabled={i===draft.navigation.length-1} onClick={()=>move(i,1)}>{t('move_down')}</button><button type="button" className={secondary} onClick={()=>setField('navigation',draft.navigation.filter((_,j)=>j!==i))}>{t('remove')}</button></div></div>)}<button type="button" className={secondary} onClick={()=>setField('navigation',[...draft.navigation,{label:'',href:''}])}>{t('nav_add')}</button></fieldset>
      <fieldset className="space-y-2"><legend className="font-medium">{t('discovery_settings')}</legend><p className="text-sm text-slate-600">{t('discovery_help')}</p>{discoveryKeys.map(key=><label key={key} className="flex items-start gap-2 text-sm"><input className="mt-1 size-4 accent-slate-800" type="checkbox" checked={draft.discovery[key]} onChange={e=>setField('discovery',{...draft.discovery,[key]:e.target.checked})}/><span>{t('discovery_'+key)}</span></label>)}</fieldset>
    </fieldset>
    {!historical&&<button className={primary} disabled={!editable||!dirty}>{t('save_public_settings')}</button>}
    </form>
    {pending&&<button className={secondary} disabled={busy} onClick={()=>void save(pending)}>{t('retry_exact')}</button>}
    {conflict&&<div className="space-y-2"><h3 className="font-medium">{t('compare_current')}</h3><SettingsChanges before={draft} after={conflict.settings} t={t}/><div className="flex flex-wrap gap-2"><button className={secondary} onClick={()=>{if(window.confirm(t('use_current_confirm'))){setView(conflict);setDraft(conflict.settings);setConflict(null)}}}>{t('use_current')}</button><button className={secondary} onClick={()=>{if(window.confirm(t('reconcile_confirm'))){setView(conflict);setConflict(null)}}}>{t('reconcile_manually')}</button></div></div>}
    <Feedback message={message} t={t}/>
    <div className="space-y-2"><h3 className="font-semibold">{t('robots_saved_scope')}</h3><RobotsSummary value={view.draft_robots} t={t}/><details><summary>{t('robots_active_scope')}</summary><RobotsSummary value={view.active_robots} t={t}/></details></div>
    <div className="flex flex-wrap gap-2"><button className={secondary} disabled={blocked||dirty||!!conflict||view.selected_revision===view.intended_revision} onClick={()=>void select(view.selected_revision)}>{t('select_revision')}</button><button className={secondary} disabled={blocked||dirty||!!conflict||view.intended_revision===null} onClick={()=>void select(null)}>{t('settings_select_builtin')}</button><Link className={secondary} href={address(ctx,{view:'publication'})}>{t('review_publication')}</Link></div>
    <div className="space-y-2"><h3 className="font-semibold">{t('history')}</h3>{historical&&<button className={secondary} disabled={blocked} onClick={()=>void open()}>{t('use_current')}</button>}{view.history.items.map(row=><div key={row.id} className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-200 py-2"><p className="min-w-0 break-all text-xs"><bdi>{row.id}</bdi> · <bdi>{row.actor_key}</bdi> · <bdi>{row.created_at}</bdi></p><button className={secondary} disabled={blocked||view.selected_revision===row.id} onClick={()=>void open(row.id)}>{t('open_revision')}</button></div>)}{view.history.next&&<button className={secondary} disabled={blocked} onClick={()=>void open(view.selected_revision,view.history.next!)}>{t('next_page')}</button>}</div>
  </section>
}
// Only exact, non-secret request identity is retained across browser reloads.
// This is not an acknowledgement, authorization or stored content.
function publicationRecoveryKey(ctx:Workspace){return JSON.stringify(['achrix.publication',ctx.site,ctx.actor_key])}
function readPublicationRecovery(key:string):ApplyIntent|null{
  try{const value=JSON.parse(sessionStorage.getItem(key)||'null')
    if(value&&typeof value.operation_id==='string'&&typeof value.expected_intent==='string'&&(value.expected_generation===null||typeof value.expected_generation==='string'))
      return {operation_id:value.operation_id,expected_intent:value.expected_intent,expected_generation:value.expected_generation,...(typeof value.expected_dependencies==='string'?{expected_dependencies:value.expected_dependencies}:{})}
  }catch{/* Browser storage is best effort. */}
  return null
}
function Publication({p,t}:RequestProps){
  const ctx=p.editorial_context!,key=publicationRecoveryKey(ctx),alive=useAlive(),[review,setReview]=useState(p.publication_review!),[pending,setPending]=useState<ApplyIntent|null>(()=>readPublicationRecovery(key)||p.publication_review!.resume_operation),[busy,setBusy]=useState(false),[message,setMessage]=useState('')
  function remember(exact:ApplyIntent|null){
    setPending(exact)
    try{if(exact)sessionStorage.setItem(key,JSON.stringify(exact));else sessionStorage.removeItem(key)}catch{/* The current workspace retains the request. */}
  }
  useLeaveGuard(!!pending,t)
  async function refresh(after?:string,settled=false){setBusy(true);try{const next=await request<Review>(action(ctx,'publication-review',{after}),ctx);if(alive.current){setReview(next);if((settled||!pending)&&next.resume_operation)remember(next.resume_operation)}}catch(error){if(alive.current)setMessage(failureMessage(error,'request_failed'))}finally{if(alive.current)setBusy(false)}}
  async function apply(exact:ApplyIntent){const retrying=!!pending;remember(exact);setBusy(true);try{const result=await request<{operation_id:string;generation:string|null;state:string}>(action(ctx,'publication-apply'),ctx,exact)
    if(!alive.current)return
    if(result.operation_id!==exact.operation_id)throw new Error('unknown_publication')
    if(result.state==='confirmed'||result.state==='stale'||result.state==='not_started'){remember(null);setMessage(result.state==='confirmed'?'publication_confirmed':'publication_review_required');await refresh(undefined,true)}
    else setMessage('publication_uncertain')
  }catch(error){if(alive.current){if(known(error)&&!retrying){remember(null);setMessage('publication_review_required');await refresh(undefined,true)}else setMessage(failureMessage(error,'publication_uncertain'))}}finally{if(alive.current)setBusy(false)}}
  return <section className={panel+' space-y-4'}><p className="text-sm text-slate-600">{t('publication_help')}</p><dl className="grid gap-3 rounded-lg bg-slate-50 p-4 text-sm"><div><dt className="text-slate-500">{t('active_generation')}</dt><dd className="break-all"><bdi>{review.active_generation||t('not_published')}</bdi></dd></div><div><dt className="text-slate-500">{t('pending_changes')}</dt><dd className="font-semibold">{new Intl.NumberFormat(p.locale).format(review.pending_count)}</dd></div></dl>
    {(review.theme_pending||review.settings_pending||review.renderer_pending||review.origin_pending)&&<section className="space-y-3 rounded-lg border border-slate-200 p-3"><h2 className="font-semibold">{t('settings_publication_changes')}</h2>{review.settings_pending&&<><p className="break-all text-xs"><bdi>{review.active_settings||t('settings_builtin')}</bdi> → <bdi>{review.intended_settings||t('settings_builtin')}</bdi></p><SettingsChanges before={review.previous_settings} after={review.proposed_settings} t={t}/></>}{review.theme_pending&&<div className="space-y-1 rounded border border-slate-200 p-3"><h3 className="text-sm font-medium">{t('theme_change')}</h3><p dir="auto">{review.previous_theme_name} → {review.proposed_theme_name}</p><p dir="ltr" className="break-all text-xs">{review.active_theme||t('theme_builtin')} → {review.intended_theme||t('theme_builtin')}</p><p dir="ltr" className="break-all text-xs">{review.theme_digest}</p><div className="space-y-1 text-sm"><h4 className="font-medium">{t('theme_external')}</h4>{Object.entries(review.proposed_theme_resources).some(([,origins])=>origins.length)?<dl className="space-y-1">{Object.entries(review.proposed_theme_resources).filter(([,origins])=>origins.length).map(([kind,origins])=><div key={kind}><dt dir="ltr" className="font-mono text-xs">{kind}</dt>{origins.map(origin=><dd key={origin} dir="ltr" className="break-all font-mono text-xs">{origin}</dd>)}</div>)}</dl>:<p>{t('theme_no_external')}</p>}</div><Link className={secondary} href={address(ctx,{view:'themes',theme:review.intended_theme_id,revision:review.intended_theme})}>{t(review.intended_theme?'theme_open_revision':'theme_builtin')}</Link></div>}{review.renderer_pending&&<p className="text-sm">{t('renderer_pending')}</p>}{review.origin_pending&&<p className="text-sm">{t('origin_pending')}</p>}{review.affected_articles!==null&&<p className="text-sm">{t('publication_affected_count',{count:review.affected_articles})}</p>}<RobotsSummary value={review.robots} t={t}/></section>}
    {!review.serving_configured&&<p role="alert" className="text-sm">{t('serving_not_configured')}</p>}
    {!review.pointer_matches&&<p role="alert" className="text-sm">{t('publication_uncertain')}</p>}
    {review.prepared_operation&&<p className="break-all text-sm">{t('prepared_operation')} · <bdi>{review.prepared_operation}</bdi></p>}
    <div className="divide-y divide-slate-200">{review.pending.items.map(item=><div key={item.content_id} className="space-y-1 py-3"><p className="font-medium" dir="auto">{item.title||t('withdraw_pending')}</p><p className="break-all text-sm" dir="ltr">{item.active_route||'—'} → {item.proposed_route||'—'}</p><p className="break-all text-xs text-slate-500"><bdi>{item.active_revision||'—'}</bdi> → <bdi>{item.intended_revision||'—'}</bdi></p></div>)}</div>
    {review.pending.next&&<button className={secondary} disabled={busy||!!pending} onClick={()=>void refresh(review.pending.next!)}>{t('next_page')}</button>}
    <Feedback message={message} t={t}/><div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void refresh()}>{t('refresh_review')}</button>
      {pending?<button className={primary} disabled={busy} onClick={()=>void apply(pending)}>{t('retry_exact')}</button>:<button className={primary} disabled={busy||!review.serving_configured||(!review.pending_count&&!review.theme_pending&&!review.settings_pending&&!review.renderer_pending&&!review.origin_pending&&!!review.active_generation&&!review.prepared_operation)} onClick={()=>{if(window.confirm(t('apply_confirm')))void apply({operation_id:crypto.randomUUID(),expected_intent:review.intent_version,expected_generation:review.active_generation,expected_dependencies:review.dependency_digest})}}>{t('apply_publication')}</button>}</div>
  </section>
}
export default function Editorial({p,t}:RequestProps){
  if(p.screen==='settings'&&p.public_settings)return <PublicSettings p={p} t={t}/>
  if(p.screen==='media')return <Media p={p} t={t}/>
  if(p.screen==='publication'&&p.publication_review)return <Publication p={p} t={t}/>
  return p.open_revision||p.new_content_id?<Editor p={p} t={t}/>:<ContentList p={p} t={t}/>
}
