// SPDX-License-Identifier: MPL-2.0
import { ContentStatuses, primary, secondary, panel, inputClass as input, Status, Empty, ReviewDialog } from '../components/admin'
import {Link,router,usePage} from '@inertiajs/react'
import {Fragment,lazy,Suspense,useEffect,useRef,useState,type FormEvent} from 'react'
import {Eye, ImagePlus, Plus, Save, Send} from 'lucide-react'
import {formattedDate,routeInput,routeFromInput,routeValue,suggestSlug,publicUrl,unpublishedContent,type ContentPublication} from '../components/content-state'
import type {JSONContent} from '@tiptap/core'
import type {Translate} from '../language'
const RichDocument=lazy(()=>import('./RichDocument'))

import {address,action,request,known,failureMessage,sessionIssue,RequestFailure,type Workspace} from '../workspace'
import {useAlive,useLeaveGuard} from '../components/admin-hooks'
import {useHistoryWorkspace,useHistoryRestoration,CurrentHistoryView} from '../components/workspace-memory'
type Page<T>={items:T[];next:string|null}
type Summary={id:string;kind:'post'|'page';head_revision:string;title:string;route:string;created_at:string;modified_at:string;intended_revision:string|null;active_revision:string|null}
type EditLock={id:string;actor_key:string;acquired_at:string}
type Revision={content_id:string;kind:'post'|'page';head_revision:string;revision_id:string;parent_revision:string|null;schema_version:number;title:string;description:string;route:string;language:string;direction:'ltr'|'rtl'|'auto';document:JSONContent;actor_key:string;created_at:string;document_error:string|null;edit_lock:EditLock|null;publication:ContentPublication}
type ContentObservation={content_id:string;head_revision:string;publication:ContentPublication;edit_lock:EditLock|null}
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
export type Review={theme_pending:boolean;intended_theme:string|null;active_theme:string|null;proposed_theme_name:string;previous_theme_name:string;theme_digest:string;intended_theme_id:string|null;proposed_theme_resources:Record<string,string[]>;settings_pending:boolean;intended_settings:string|null;active_settings:string|null;renderer_pending:boolean;origin_pending:boolean;robots:RobotsPlan;dependency_digest:string;proposed_settings:PublicSettingsValue;previous_settings:PublicSettingsValue;affected_articles:number|null;intent_version:string;active_generation:string|null;serving_configured:boolean;pointer_matches:boolean;generation_status:'confirmed'|'unpublished'|'unknown'|'recovery';confirmed_public_address:string|null;public_address:string;prepared_operation:string|null;resume_operation:ApplyIntent|null;pending_count:number;pending:Page<Pending>;focused_content:Pending|null}
export type EditorialProps={theme_view?:import("./Themes").ThemeView;public_settings?:PublicSettingsView;editorial_context?:Workspace;content_rows?:Page<Summary>;open_revision?:Revision;revision_history?:Page<History>;new_content_id?:string;new_document?:JSONContent;schema_version?:number;media_rows?:Page<MediaItem>;publication_review?:Review}
type Props=EditorialProps&{screen:string;csrf:string;locale:string}
type T=Translate
type RequestProps={p:Props;t:T}
type Draft={operation_id:string;content_id:string;expected_head:string|null;kind:'post'|'page';schema_version:number;title:string;description:string;route:string;language:string;direction:'ltr'|'rtl'|'auto';document:JSONContent}
type Receipt={operation_id:string;content_id:string;revision_id:string}
type SaveResult={status:'saved'|'replayed'|'head_conflict'|'operation_conflict'|'locked';receipt?:Receipt}
type ApplyIntent={operation_id:string;expected_intent:string;expected_generation:string|null;expected_dependencies?:string}

function uploadRejected(error:unknown){return error instanceof RequestFailure&&!sessionIssue(error)&&[400,409,413,422].includes(error.status)}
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
async function selectIntent(ctx:Workspace,review:Review,content:string,revision:string|null) {
  const result=await request<{intent_version:string}>(action(ctx,'publication-select'),ctx,{
    content_id:content,revision_id:revision,expected_intent:review.intent_version,expected_generation:review.active_generation
  })
  if(typeof result.intent_version!=='string')throw new Error('unknown_publication_intent')
}
function Intent({p,t,content,revision,changed,disabled}:RequestProps&{content:string;revision:string;changed:(value:ContentObservation)=>void;disabled:boolean}){
  const ctx=p.editorial_context!,alive=useAlive(),[message,setMessage]=useState(''),[busy,setBusy]=useState(false)
  async function choose(value:string|null){setBusy(true);setMessage('');try{
    const review=await request<Review>(action(ctx,'publication-review'),ctx)
    if(!alive.current)return
    await selectIntent(ctx,review,content,value)
    if(!alive.current)return
    const observed=await request<ContentObservation>(action(ctx,'content-observation',{content}),ctx)
    if(alive.current){changed(observed);setMessage('publication_intent_saved')}
  }catch(error){if(alive.current)setMessage(failureMessage(error,'publication_review_required'))}finally{if(alive.current)setBusy(false)}}
  return <div className="space-y-3"><p className="admin-muted text-sm">{t('intent_help')}</p><div className="flex flex-wrap gap-2"><button type="button" className={secondary} disabled={busy||disabled} onClick={()=>void choose(revision)}>{t('select_revision')}</button><button type="button" className={secondary} disabled={busy||disabled} onClick={()=>void choose(null)}>{t('withdraw_intent')}</button><Link className={secondary} href={address(ctx,{view:'publication'})}>{t('review_publication')}</Link></div><Feedback message={message} t={t}/></div>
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
type EditorSnapshot={
  draft:Draft;confirmed:string|null;pending:Draft|null;dirty:boolean;invalid:boolean;
  restoreSource:string|null;conflicted:boolean;routeEdited:boolean;historical:boolean;
  message:string;saveDiagnostic:string;selectionUncertain:boolean
}
function Editor({p,t}:RequestProps){
  const ctx=p.editorial_context!,saved=p.open_revision,alive=useAlive()
  const revisionParam=new URL(usePage().url,window.location.origin).searchParams.get('revision')
  const initial:Draft={operation_id:'',content_id:saved?.content_id||p.new_content_id!,expected_head:saved?.head_revision||null,kind:p.screen==='posts'?'post':'page',schema_version:saved?.schema_version||p.schema_version!,title:saved?.title||'',description:saved?.description||'',route:saved?.route||'',language:saved?.language||'en',direction:saved?.direction||'auto',document:saved?.document||p.new_document!}
  const memory=useHistoryWorkspace<EditorSnapshot>(JSON.stringify(['achrix.editor',ctx.site,ctx.actor_key,p.screen,saved?.content_id||'new',revisionParam]))
  const restored=memory.restored,historyRestore=useHistoryRestoration()
  const [draft,setDraft]=useState(restored?.draft||initial),[confirmed,setConfirmed]=useState(restored?restored.confirmed:saved?.revision_id||null),[pending,setPending]=useState<Draft|null>(restored?.pending||null),[dirty,setDirty]=useState(restored?.dirty||false),[busy,setBusy]=useState(false),[message,setMessage]=useState(restored&&(restored.pending||restored.conflicted||restored.selectionUncertain)?restored.message:''),[invalid,setInvalid]=useState(restored?.invalid??!!saved?.document_error)
  const [picker,setPicker]=useState(false),[selection,setSelection]=useState<{item:MediaItem;alt:string}|null>(null)
  const [history,setHistory]=useState(p.revision_history),[current,setCurrent]=useState<Revision|null>(null),[lock,setLock]=useState<EditLock|null>(restored||historyRestore?null:saved?.edit_lock||null),[editorGeneration,setEditorGeneration]=useState(0),[restoreSource,setRestoreSource]=useState<string|null>(restored?.restoreSource||null)
  const [conflicted,setConflicted]=useState(restored?.conflicted||false)
  const [observation,setObservation]=useState<ContentObservation|null>(()=>
    ctx.can_read&&(restored?.confirmed||restored?.pending||historyRestore&&saved)?null:
    {content_id:initial.content_id,head_revision:saved?.head_revision||'',publication:saved?.publication||unpublishedContent,edit_lock:saved?.edit_lock||null})
  const [observationFeedback,setObservationFeedback]=useState('')
  const observationSequence=useRef(0)
  const observationInFlight=useRef<number|null>(null)
  const observationRequired=ctx.can_read&&!!(confirmed||pending||saved)
  const historyObserved=useRef<number|null>(null)
  const restoring=observationRequired&&historyRestore!==null&&historyObserved.current!==historyRestore
  const currentObservation=restoring?null:observation
  const publication=currentObservation?.publication
  const [routeEdited,setRouteEdited]=useState(restored?.routeEdited??!!saved)
  const [publicationReview,setPublicationReview]=useState<{saved:Revision;review:Review}|null>(null)
  const [publishing,setPublishing]=useState(false)
  const publishingRef=useRef(false)
  const [saveDiagnostic,setSaveDiagnostic]=useState(restored?.saveDiagnostic||'')
  const [selectionUncertain,setSelectionUncertain]=useState(restored?.selectionUncertain||false)
  const [goReview,setGoReview]=useState<string|null>(null)
  // Opening an explicit current revision establishes an editing workspace.
  // Later observations describe the server, not the user's viewing intent.
  // Keep that intent even for clean explicit entries restored by Back/Forward.
  const [historical,setHistorical]=useState(restored?.historical??(!!saved&&revisionParam!==null&&saved.revision_id!==saved.head_revision))
  memory.latest.current=dirty||pending||confirmed!==(saved?.revision_id||null)||selectionUncertain||conflicted||(revisionParam!==null&&!historical)
    ?{draft,confirmed,pending,dirty,invalid,restoreSource,conflicted,routeEdited,historical,message,saveDiagnostic,selectionUncertain}:undefined
  const locked=!restoring&&!!lock&&lock.actor_key!==ctx.actor_key
  const editable=ctx.can_edit&&!historical&&!invalid&&!pending&&!busy&&!locked&&!publishing&&!publicationReview
  function acceptObservation(value:ContentObservation){
    observationSequence.current++
    observationInFlight.current=null
    setObservation({content_id:value.content_id,head_revision:value.head_revision,publication:value.publication,edit_lock:value.edit_lock});setLock(value.edit_lock);setObservationFeedback('');setSelectionUncertain(false)
    setMessage(old=>old==='publication_intent_saved'||old==='publication_review_required'?'':old)
  }
  function invalidateObservation(){
    observationSequence.current++
    observationInFlight.current=null
    setObservation(null);setObservationFeedback('')
  }
  async function refreshObservation(content=draft.content_id,force=false){
    if(!ctx.can_read||!content||(!force&&observationInFlight.current!==null))return
    const sequence=++observationSequence.current
    observationInFlight.current=sequence
    setObservation(null);setObservationFeedback('editor_observation_refreshing')
    // A historical lock is not a current precondition; the owning server
    // independently enforces any current lock on a subsequent mutation.
    setLock(null)
    try{
      const value=await request<ContentObservation>(action(ctx,'content-observation',{content}),ctx)
      if(!alive.current||sequence!==observationSequence.current)return
      if(value.content_id!==content||!value.head_revision)throw new Error('unexpected_observation')
      acceptObservation(value)
      if(conflicted){
        // Preserve exact local input and the old expected head. A full
        // comparison is needed only for the unresolved conflict.
        const accepted=observationSequence.current
        try{
          const comparison=await request<Revision>(action(ctx,'content-revision',{content}),ctx)
          if(alive.current&&accepted===observationSequence.current&&comparison.content_id===content)setCurrent(comparison)
        }catch(error){if(alive.current&&accepted===observationSequence.current)setMessage(failureMessage(error,'history_unavailable'))}
      }
    }catch(error){
      if(alive.current&&sequence===observationSequence.current){
        setObservation(null);setObservationFeedback(failureMessage(error,'editor_observation_unavailable'))
      }
    }finally{if(observationInFlight.current===sequence)observationInFlight.current=null}
  }
  useEffect(()=>{
    if(historyRestore!==null&&historyObserved.current!==historyRestore){
      // Consume the restoration even for a never-saved draft. Its first
      // successful save will obtain a new observation through acknowledge().
      historyObserved.current=historyRestore
      if(observationRequired){
        void refreshObservation(draft.content_id,true)
        void refreshHistory()
      }
      return
    }
    if(observationRequired&&restored&&!observation&&!observationFeedback&&historyRestore===null){
      void refreshObservation()
      void refreshHistory()
    }
  },[historyRestore,observationRequired])
  // Recheck when a user returns from another tab. Do not poll, reload the
  // editor, replace its document, advance expected_head or retry mutations.
  useEffect(()=>{
    if(!observationRequired)return
    const visible=()=>{if(document.visibilityState==='visible'&&!publishingRef.current&&!busy)void refreshObservation()}
    document.addEventListener('visibilitychange',visible)
    return ()=>document.removeEventListener('visibilitychange',visible)
  },[observationRequired,draft.content_id,busy,conflicted])
  async function refreshHistory(after?:string){
    if(!ctx.can_read)return
    try{const result=await request<Page<History>>(action(ctx,'content-history',{content:draft.content_id,after}),ctx);if(alive.current)setHistory(result)}catch(error){if(alive.current)setMessage(failureMessage(error,'history_unavailable'))}
  }
  async function inspectCurrent(){
    setBusy(true)
    try{const value=await request<Revision>(action(ctx,'content-revision',{content:draft.content_id}),ctx);if(alive.current){setCurrent(value);acceptObservation(value)}}catch(error){if(alive.current)setMessage(failureMessage(error,'history_unavailable'))}finally{if(alive.current)setBusy(false)}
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
    else{setDraft({...draft,operation_id:'',expected_head:current.revision_id,schema_version:current.schema_version,title:current.title,description:current.description,route:current.route,language:current.language,direction:current.direction,document:current.document});setInvalid(!!current.document_error);setEditorGeneration(v=>v+1);setDirty(false)}
    if(!keepInput){setHistorical(false);setConfirmed(current.revision_id);setRouteEdited(true);setCurrent(null)}setConflicted(false);setRestoreSource(null);setMessage(keepInput?'manual_reconciliation':'current_loaded')
  }
  useLeaveGuard(dirty||!!pending||publishing,t,()=>{memory.discard.current=true})
  useEffect(()=>router.on('finish',()=>{if(alive.current)memory.discard.current=false}),[])
  useEffect(()=>{
    if(goReview&&!publishing&&!dirty&&!pending){
      setGoReview(null)
      router.visit(goReview)
    }
  },[goReview,publishing,dirty,pending])
  function change<K extends keyof Draft>(field:K,value:Draft[K]){memory.discard.current=false;setDraft(d=>({...d,[field]:value}));setDirty(true)}
  function changeTitle(value:string){
    memory.discard.current=false
    setDraft(d=>({...d,title:value,...(!routeEdited&&!d.expected_head?{route:routeValue(suggestSlug(value))}:{})}))
    setDirty(true)
  }
  async function acknowledge(receipt:Receipt,exact:Draft,source:string|null):Promise<Receipt|null>{
    if(receipt.operation_id!==exact.operation_id||receipt.content_id!==exact.content_id||!receipt.revision_id){setMessage('save_uncertain');return null}
    let accepted=exact
    if(source){
      // Restore copies the server's immutable source, not the browser draft.
      // Confirm the actual receipt revision before claiming a clean workspace.
      // A failed read leaves the same pending request available for recovery.
      try{
        const value=await request<Revision>(action(ctx,'content-revision',{content:exact.content_id,revision:receipt.revision_id}),ctx)
        if(!alive.current)return null
        if(value.content_id!==exact.content_id||value.revision_id!==receipt.revision_id||value.document_error)throw new Error('unexpected_revision')
        accepted={...exact,kind:value.kind,schema_version:value.schema_version,title:value.title,description:value.description,route:value.route,language:value.language,direction:value.direction,document:value.document}
        setInvalid(false);setEditorGeneration(v=>v+1)
      }catch(error){if(alive.current)setMessage(failureMessage(error,'save_uncertain'));return null}
    }
    setHistorical(false);setConfirmed(receipt.revision_id);setDraft({...accepted,operation_id:'',expected_head:receipt.revision_id});setDirty(false);setPending(null);setRestoreSource(null);setConflicted(false);setCurrent(null);setMessage('draft_saved');setRouteEdited(true);void refreshHistory();if(ctx.can_read&&!publishingRef.current)void refreshObservation(exact.content_id,true);return receipt
  }
  async function send(exact:Draft,source:string|null=restoreSource):Promise<Receipt|null>{
    const retrying=!!pending
    memory.discard.current=false
    setPending(exact);setRestoreSource(source);setBusy(true);setMessage('');setSaveDiagnostic('')
    try{const result=await request<SaveResult>(action(ctx,source?'content-restore':'content-save'),ctx,source?{operation_id:exact.operation_id,content_id:exact.content_id,revision_id:source,expected_head:exact.expected_head}:exact);if(!alive.current)return null
      if(result.receipt&&(result.status==='saved'||result.status==='replayed'))return await acknowledge(result.receipt,exact,source)
      else if(result.status==='head_conflict'||result.status==='operation_conflict'||result.status==='locked'){setPending(null);setRestoreSource(null);setConflicted(result.status==='head_conflict'&&ctx.can_read);setMessage(result.status==='locked'?'document_locked':result.status);if(ctx.can_read&&(result.status==='head_conflict'||result.status==='locked'))await inspectCurrent()}
      else setMessage('save_uncertain')
    }catch(error){if(alive.current){if(known(error)&&!retrying){setPending(null);setRestoreSource(null);setMessage('save_rejected');if(error instanceof RequestFailure)setSaveDiagnostic(error.diagnostic||'')}else setMessage(failureMessage(error,'save_uncertain'))}}finally{if(alive.current)setBusy(false)}
    return null
  }
  async function reconcile(){if(!pending)return;setBusy(true);try{const receipt=await request<Receipt|null>(action(ctx,'content-receipt',{op:pending.operation_id}),ctx);if(!alive.current)return;if(receipt)await acknowledge(receipt,pending,restoreSource);else setMessage('save_uncertain')}catch(error){if(alive.current)setMessage(failureMessage(error,'save_uncertain'))}finally{if(alive.current)setBusy(false)}}
  async function preparePublication(){
    if(publishingRef.current)return
    publishingRef.current=true;setPublishing(true);setSelectionUncertain(false);setMessage('')
    try {
      let revision=confirmed
      if(dirty||!revision){
        const receipt=await send({...draft,operation_id:crypto.randomUUID()},null)
        if(!receipt||!alive.current)return
        revision=receipt.revision_id
        invalidateObservation()
      }
      if(!revision)return
      const exact=await request<Revision>(action(ctx,'content-revision',{content:draft.content_id,revision}),ctx)
      if(!alive.current)return
      if(exact.content_id!==draft.content_id||exact.revision_id!==revision||exact.document_error)throw new Error('unexpected_revision')
      acceptObservation(exact)
      const review=await request<Review>(action(ctx,'publication-review',{content:exact.content_id}),ctx)
      if(alive.current){
        const observed=review.focused_content
        const publication=observed?{active_revision:observed.active_revision,intended_revision:observed.intended_revision,active_route:observed.active_route}:unpublishedContent
        acceptObservation({...exact,publication});setPublicationReview({saved:{...exact,publication},review})
      }
    }catch(error){if(alive.current)setMessage(failureMessage(error,'publication_review_required'))}
    finally{publishingRef.current=false;if(alive.current)setPublishing(false)}
  }
  async function confirmPublication(){
    if(!publicationReview||publishingRef.current)return
    const exact=publicationReview
    publishingRef.current=true;setPublishing(true);setMessage('');setSelectionUncertain(true)
    try{
      await selectIntent(ctx,exact.review,exact.saved.content_id,exact.saved.revision_id)
      if(!alive.current)return
      // The current site-wide review is fetched on the Publication page.
      // Retain the selected revision if navigation is cancelled/interrupted.
      acceptObservation({...exact.saved,publication:{...exact.saved.publication,intended_revision:exact.saved.revision_id}})
      setPublicationReview(null);setMessage('publication_intent_saved')
      setSelectionUncertain(false)
      setGoReview(address(ctx,{view:'publication',content:exact.saved.content_id,revision:exact.saved.revision_id}))
    }catch(error){
      if(alive.current){setPublicationReview(null);invalidateObservation();setSelectionUncertain(true);setMessage(failureMessage(error,'publication_review_required'))}
    }finally{publishingRef.current=false;if(alive.current)setPublishing(false)}
  }
  const canSave=ctx.can_edit&&!historical&&!invalid&&!locked&&!conflicted&&!busy&&!pending&&!publishing&&!!draft.title.trim()&&!!draft.route
  const selectionAlreadySaved=!!publication?.intended_revision&&publication.intended_revision!==publication.active_revision
  const publishLabel=publication?.active_revision?'editor_update':!publication&&confirmed?'review_publication':'editor_publish'
  const reviewLink=address(ctx,{view:'publication',content:draft.content_id,revision:selectionUncertain?confirmed:publication?.intended_revision||confirmed})
  const newerHead=!!currentObservation&&!!confirmed&&currentObservation.head_revision!==draft.expected_head
  const suggestedSlug=suggestSlug(draft.title)
  return <div className="space-y-4">
    <div className="admin-editor-actions">
      <div className="flex flex-wrap items-center gap-2">
        <Link className={secondary} href={address(ctx,{view:p.screen})}>{t('back_to_content')}</Link>
        {currentObservation?<ContentStatuses value={{...currentObservation.publication,head_revision:currentObservation.head_revision}} t={t}/>:<Status tone="warning">{t('editor_observation_unknown')}</Status>}
        {dirty&&<Status tone="warning">{t('unsaved')}</Status>}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {confirmed&&ctx.can_read?<a className={secondary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:draft.content_id,revision:confirmed})}><Eye size={16} aria-hidden="true"/>{t('preview_saved')}</a>:ctx.can_read&&<span className="admin-muted text-xs">{t('editor_preview_after_save')}</span>}
        {ctx.can_edit&&!historical&&!invalid&&<button type="button" className={ctx.can_publish?secondary:primary} disabled={!canSave} onClick={()=>void send({...draft,operation_id:crypto.randomUUID()},null)}><Save size={16} aria-hidden="true"/>{t('save_draft')}</button>}
        {ctx.can_publish&&!historical&&!invalid&&<button type="button" className={primary} disabled={!canSave} onClick={()=>void preparePublication()}><Send size={16} aria-hidden="true"/>{t(publishing?'editor_preparing_publication':publishLabel)}</button>}
      </div>
    </div>
    {observationRequired&&<div className="flex flex-wrap items-center gap-2 text-sm">
      {observationFeedback&&<p role="status" className="admin-muted">{t(observationFeedback)}</p>}
      <button className="admin-text-link" type="button" disabled={busy||publishing} onClick={()=>void refreshObservation(draft.content_id,true)}>{t('editor_refresh_status')}</button>
    </div>}
    {newerHead&&<div className="admin-notice flex flex-wrap gap-2 items-center justify-between"><p>{t('editor_newer_head')}</p><button className={secondary} disabled={busy||!!pending||publishing} onClick={()=>void inspectCurrent()}>{t('compare_current')}</button></div>}
    {dirty&&confirmed&&ctx.can_read&&<p className="admin-muted text-xs">{t('editor_preview_saved_help')}</p>}
    <Feedback message={message} t={t}/>
    {saveDiagnostic&&<details className="admin-notice"><summary className="cursor-pointer font-medium">{t('details')}</summary><p className="break-all pt-2" dir="auto">{t(saveDiagnostic)}</p></details>}
    {pending&&<div className={panel+' space-y-2'}><p className="text-sm">{t('uncertain_help')}</p><details><summary className="cursor-pointer text-sm">{t('details')}</summary><p className="break-all text-xs" dir="ltr">{pending.operation_id}</p></details><div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void reconcile()}>{t('inspect_receipt')}</button><button className={primary} disabled={busy} onClick={()=>void send(pending)}>{t('retry_exact')}</button></div></div>}
    {ctx.can_publish&&(selectionAlreadySaved||selectionUncertain)&&<div className="admin-notice flex flex-wrap items-center justify-between gap-3">
      <p>{t(selectionUncertain?'editor_selection_unconfirmed':'editor_selected_pending')}</p><Link className={primary} href={reviewLink}>{t('review_publication')}</Link>
    </div>}
    {historical&&<p className="admin-notice">{t('historical_revision')}</p>}
    {locked&&<p role="alert" className="admin-notice admin-notice-warning">{t('document_locked')}</p>}
    {publicationReview&&<ReviewDialog title={t('editor_review_selection')} busy={publishing} close={()=>setPublicationReview(null)}>
      <p className="admin-muted text-sm">{t('editor_select_explanation')}</p>
      <div className="admin-notice space-y-2"><p className="font-semibold break-words" dir="auto">{publicationReview.saved.title}</p>
        <p className="text-xs admin-muted">{t('editor_saved_at')} <time dateTime={publicationReview.saved.created_at}>{formattedDate(publicationReview.saved.created_at,p.locale)}</time></p>
        {publicationReview.saved.publication.active_route&&<div><p className="text-xs admin-muted">{t('editor_current_public_address')}</p><p className="break-all text-sm" dir="ltr">{publicationReview.review.confirmed_public_address?new URL(publicationReview.review.confirmed_public_address).origin+publicationReview.saved.publication.active_route:publicationReview.saved.publication.active_route}</p></div>}
        <p className="text-xs admin-muted">{t('editor_proposed_public_address')}</p>
        <p className="break-all text-sm" dir="ltr">{publicUrl(publicationReview.review.public_address,publicationReview.saved.route)}</p>
        <details><summary className="cursor-pointer text-xs">{t('saved_revision')}</summary><bdi className="break-all text-xs">{publicationReview.saved.revision_id}</bdi></details>
      </div>
      <div className="flex flex-wrap justify-end gap-2"><button type="button" className={secondary} autoFocus disabled={publishing} onClick={()=>setPublicationReview(null)}>{t('editor_cancel')}</button><button type="button" className={primary} disabled={publishing} onClick={()=>void confirmPublication()}>{t('editor_select_for_review')}</button></div>
    </ReviewDialog>}
    {current&&<section className={panel+' space-y-3'}><h2 className="font-semibold">{t('compare_current')}</h2><p className="admin-muted text-sm">{t('editor_saved_at')} <time dateTime={current.created_at}>{formattedDate(current.created_at,p.locale)}</time></p><details><summary className="cursor-pointer text-sm">{t('details')}</summary><p className="text-xs break-all"><bdi>{current.revision_id}</bdi> · <bdi>{current.actor_key}</bdi></p></details><Comparison p={p} t={t} left={draft} right={current} leftRevision={dirty?null:confirmed}/><div className="flex flex-wrap gap-2">{ctx.can_edit&&<button className={secondary} disabled={busy||!!pending} onClick={()=>useCurrent(false)}>{t('use_current')}</button>}{ctx.can_edit&&!historical&&conflicted&&!current.document_error&&<button className={secondary} disabled={busy||!!pending||locked} onClick={()=>useCurrent(true)}>{t('reconcile_manually')}</button>}{ctx.can_edit&&historical&&!dirty&&!invalid&&!locked&&confirmed&&current.revision_id!==confirmed&&<button className={primary} disabled={busy||!!pending} onClick={()=>{if(window.confirm(t('restore_confirm')))void send({...draft,expected_head:current.revision_id,operation_id:crypto.randomUUID()},confirmed)}}>{t('restore_revision')}</button>}<button className={secondary} onClick={()=>setCurrent(null)}>{t('close')}</button></div></section>}
    {invalid?<section className={panel+' space-y-2'}><p role="alert">{t('unsupported_document')}</p><textarea className={input+' min-h-64 font-mono'} dir="ltr" readOnly value={JSON.stringify(draft.document,null,2)} aria-label={t('retained_document')}/></section>:
    <div className="admin-editor-grid">
      <div className="min-w-0 space-y-3">
        <label className="block space-y-1 text-sm font-medium">{t('title')}<input className={input+' admin-editor-title'} dir="auto" value={draft.title} disabled={!editable} onChange={e=>changeTitle(e.target.value)}/></label>
        <Suspense fallback={<p role="status">{t('loading_editorial')}</p>}><RichDocument key={editorGeneration} initial={draft.document} editable={editable} direction={draft.direction} context={ctx} revision={confirmed?{content_id:draft.content_id,revision_id:confirmed}:undefined} selected={selection?.item||null} selectedAlt={selection?.alt||''} clearSelection={()=>setSelection(null)} onUpdate={value=>change('document',value)} onInvalid={()=>setInvalid(true)} t={t}/></Suspense>
        {editable&&ctx.can_media&&<button type="button" className={secondary} onClick={()=>setPicker(v=>!v)}><ImagePlus size={17} aria-hidden="true"/>{t('insert_media')}</button>}
        {picker&&editable&&<Picker p={p} t={t} close={()=>setPicker(false)} onSelect={(item,alt)=>{setSelection({item,alt});setPicker(false)}}/>}
      </div>
      <details open className={panel+' h-fit space-y-4'}><summary className="cursor-pointer font-semibold">{t('details')}</summary>
        <div className="space-y-2">
          <label htmlFor="editorial-route" className="block text-sm font-medium">{t('public_route')}</label>
          <p className="admin-muted break-all text-xs" dir="ltr">{ctx.public_address.replace(/\/$/,'')}</p>
          <div className="admin-permalink" dir="ltr"><span aria-hidden="true">/</span><input id="editorial-route" className={input} dir="ltr" value={routeInput(draft.route)} disabled={!editable} placeholder="article" aria-describedby="editorial-route-help" onChange={e=>{setRouteEdited(true);change('route',routeFromInput(e.target.value,ctx.public_address))}}/></div>
          <p id="editorial-route-help" className="admin-muted text-xs">{t('editor_slug_help')}</p>
          {editable&&suggestedSlug&&routeInput(draft.route)!==suggestedSlug&&<button type="button" className="admin-text-link text-xs" onClick={()=>{setRouteEdited(true);change('route',routeValue(suggestedSlug))}}>{t('editor_suggest_slug')} <bdi dir="ltr">{suggestedSlug}</bdi></button>}
        </div>
        <div className="space-y-1 text-sm"><label htmlFor="editorial-description">{t('description')}</label><textarea id="editorial-description" className={input} rows={4} dir="auto" value={draft.description} disabled={!editable} onChange={e=>change('description',e.target.value)}/></div>
        <label className="block space-y-1 text-sm">{t('content_language')}<input className={input} dir="ltr" value={draft.language} disabled={!editable} onChange={e=>change('language',e.target.value)}/></label>
        <div className="space-y-1 text-sm"><label htmlFor="editorial-content-direction">{t('content_direction')}</label><select id="editorial-content-direction" className={input} value={draft.direction} disabled={!editable} onChange={e=>change('direction',e.target.value as Draft['direction'])}><option value="auto">{t('direction_auto')}</option><option value="ltr">LTR</option><option value="rtl">RTL</option></select></div>
      </details>
    </div>}
    {confirmed&&<details className={panel+' space-y-3'} open={locked||undefined}><summary className="cursor-pointer font-semibold">{t('editor_advanced')}</summary>
      <p className="admin-muted break-all text-xs">{t('saved_revision')} · <bdi>{confirmed}</bdi></p>
      {ctx.can_read&&<section className="space-y-2"><h2 className="text-sm font-semibold">{t('editing_lock')}</h2><p className="text-sm">{t(!currentObservation?'editor_observation_unknown':lock?(locked?'document_locked':'own_lock'):'document_unlocked')}</p>{lock&&<p className="break-all text-xs"><bdi>{lock.actor_key}</bdi> · <bdi>{lock.acquired_at}</bdi></p>}<div className="flex flex-wrap gap-2">{!newerHead&&<button type="button" className={secondary} disabled={busy||!!pending||publishing} onClick={()=>void inspectCurrent()}>{t('compare_current')}</button>}{ctx.can_edit&&(!lock||!locked||ctx.can_publish)&&<button type="button" className={secondary} disabled={busy||!!pending||publishing} onClick={()=>{if(!locked||window.confirm(t('recover_lock_confirm')))void changeLock(!lock)}}>{t(lock?'unlock_document':'lock_document')}</button>}</div></section>}
      {ctx.can_publish&&!invalid&&<section className="space-y-2 border-t border-slate-200 pt-3"><h2 className="text-sm font-semibold">{t('publication')}</h2><Intent p={p} t={t} content={draft.content_id} revision={confirmed} changed={acceptObservation} disabled={busy||!!pending||publishing}/></section>}
    </details>}
    {history&&<details className="admin-card"><summary className="admin-card-head cursor-pointer font-semibold">{t('history')}</summary><div className="admin-card-pad space-y-2"><div className="divide-y divide-slate-200">{history.items.map(row=><div key={row.id} className="flex flex-wrap items-center justify-between gap-2 py-3"><div className="min-w-0"><p dir="auto" className="break-words text-sm font-medium">{row.title}</p><time dateTime={row.created_at} className="admin-muted text-xs">{formattedDate(row.created_at,p.locale)}</time><details><summary className="cursor-pointer text-xs">{t('details')}</summary><p className="break-all text-xs admin-muted"><bdi>{row.id}</bdi> · <bdi>{row.actor_key}</bdi></p></details></div><Link className={secondary} href={address(ctx,{view:p.screen,content:draft.content_id,revision:row.id})}>{t('open_revision')}</Link></div>)}</div>{history.next&&<button className={secondary} disabled={busy||!!pending||publishing} onClick={()=>void refreshHistory(history.next!)}>{t('next_page')}</button>}</div></details>}
  </div>
}
function ContentList({p,t}:RequestProps){
  const ctx=p.editorial_context!,rows=p.content_rows
  return <section className="admin-card">
    <header className="admin-card-head"><p className="admin-muted text-sm">{t(p.screen==='posts'?'editor_posts_intro':'editor_pages_intro')}</p>{ctx.can_edit&&<Link className={primary} href={address(ctx,{view:p.screen,new:'1'})}><Plus size={17} aria-hidden="true"/>{t(p.screen==='posts'?'overview_new_post':'overview_new_page')}</Link>}</header>
    {!ctx.can_read?<Empty>{t('draft_only_help')}</Empty>:rows?.items.length===0?<Empty>{t('no_content')}</Empty>:<div className="admin-table-wrap"><table className="admin-table admin-content-table">
      <thead><tr><th scope="col">{t('title')}</th><th scope="col">{t('status')}</th><th scope="col">{t('overview_modified')}</th></tr></thead>
      <tbody>{rows?.items.map(row=><tr key={row.id}>
        <td><Link className="admin-text-link break-words font-semibold" href={address(ctx,{view:p.screen,content:row.id})}><bdi>{row.title}</bdi></Link><p className="admin-muted text-xs break-all mt-1" dir="ltr">{row.route}</p></td>
        <td><ContentStatuses value={row} t={t}/></td>
        <td className="admin-muted"><time dateTime={row.modified_at}>{formattedDate(row.modified_at,p.locale)}</time></td>
      </tr>)}</tbody>
    </table></div>}
    {rows?.next&&<div className="admin-card-pad"><More p={p} t={t} next={rows.next}/></div>}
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
  const historyRestore=useHistoryRestoration()
  const ctx=p.editorial_context!,key=publicationRecoveryKey(ctx),alive=useAlive(),[review,setReview]=useState(p.publication_review!),[pending,setPending]=useState<ApplyIntent|null>(()=>readPublicationRecovery(key)||p.publication_review!.resume_operation),[busy,setBusy]=useState(false),[message,setMessage]=useState('')
  const [reviewFresh,setReviewFresh]=useState(historyRestore===null)
  const observedRestore=useRef<number|null>(null)
  const params=new URL(usePage().url,window.location.origin).searchParams
  const focus=params.get('content'),focusRevision=params.get('revision')
  const selected=review.focused_content
  const focusMatches=!!focusRevision&&selected?.intended_revision===focusRevision
  const focusActive=!!focusRevision&&selected?.active_revision===focusRevision
  const dependencyChanges=review.theme_pending||review.settings_pending||review.renderer_pending||review.origin_pending
  const [afterCursor,setAfterCursor]=useState<string|null>(null)
  const single=review.pending_count===1&&review.pending.items.length===1&&!review.pending.next&&!afterCursor&&!dependencyChanges&&!review.prepared_operation&&review.pending.items[0].intended_revision!==null&&(!focus||focusMatches&&review.pending.items[0].content_id===focus)?review.pending.items[0]:null
  const applyLabel=single?(single.active_revision?'editor_update_now':'editor_publish_now'):'editor_publish_all'
  const applyConfirmation=single?t(single.active_revision?'editor_confirm_update':'editor_confirm_publish',{title:single.title||single.proposed_route||''}):t('editor_confirm_all',{count:review.pending_count})
  function remember(exact:ApplyIntent|null){
    setPending(exact)
    try{if(exact)sessionStorage.setItem(key,JSON.stringify(exact));else sessionStorage.removeItem(key)}catch{/* The current workspace retains the request. */}
  }
  useLeaveGuard(!!pending,t)
  async function refresh(after?:string,settled=false,restoring=false){
    setBusy(true);if(restoring)setReviewFresh(false)
    try{
      const next=await request<Review>(action(ctx,'publication-review',{after,content:focus}),ctx)
      if(alive.current){
        setReview(next);setAfterCursor(after||null);setReviewFresh(true)
        if(restoring){
          // Reuse an exact locally retained operation, never a stale
          // server resume snapshot embedded in the browser history.
          const retained=readPublicationRecovery(key)
          if(retained)setPending(retained)
          else remember(next.resume_operation)
        }else if((settled||!pending)&&next.resume_operation)remember(next.resume_operation)
      }
    }catch(error){if(alive.current){setReviewFresh(false);setMessage(failureMessage(error,'editor_observation_unavailable'))}}
    finally{if(alive.current)setBusy(false)}
  }
  useEffect(()=>{
    if(historyRestore!==null&&observedRestore.current!==historyRestore){
      observedRestore.current=historyRestore
      setMessage('');void refresh(undefined,false,true)
    }
  },[historyRestore])
  async function apply(exact:ApplyIntent){const retrying=!!pending;remember(exact);setBusy(true);try{const result=await request<{operation_id:string;generation:string|null;state:string}>(action(ctx,'publication-apply'),ctx,exact)
    if(!alive.current)return
    if(result.operation_id!==exact.operation_id)throw new Error('unknown_publication')
    if(result.state==='confirmed'||result.state==='stale'||result.state==='not_started'){remember(null);setMessage(result.state==='confirmed'?'publication_confirmed':'publication_review_required');await refresh(undefined,true)}
    else setMessage('publication_uncertain')
  }catch(error){if(alive.current){if(known(error)&&!retrying){remember(null);setMessage('publication_review_required');await refresh(undefined,true)}else setMessage(failureMessage(error,'publication_uncertain'))}}finally{if(alive.current)setBusy(false)}}
  if(!reviewFresh||historyRestore!==null&&observedRestore.current!==historyRestore)return <section className={panel+' space-y-3'}>
    <p role="status">{t(busy?'editor_observation_refreshing':'editor_observation_unknown')}</p>
    <Feedback message={message} t={t}/>
    <div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void refresh(undefined,false,true)}>{t('refresh_review')}</button>
      {readPublicationRecovery(key)&&pending&&<button className={primary} disabled={busy} onClick={()=>void apply(pending)}>{t('retry_exact')}</button>}
    </div>
  </section>
  return <div className="space-y-4">
    <section className={panel+' space-y-3'}>
      <p className="admin-muted text-sm">{t('publication_help')}</p>
      <div className="flex flex-wrap items-center justify-between gap-3"><Status tone={review.generation_status==='confirmed'?'success':review.generation_status==='unpublished'?'neutral':'warning'}>{t('overview_publication_'+review.generation_status)}</Status><p className="text-sm"><strong className="text-xl tabular-nums">{new Intl.NumberFormat(p.locale).format(review.pending_count)}</strong> {t('pending_changes')}</p></div>
      {focus&&focusRevision&&<p className={'admin-notice '+(!focusMatches?'admin-notice-warning':'')} role="status">{t(focusMatches?(focusActive?'editor_focus_active':'editor_selected_pending'):'editor_focus_changed')}</p>}
      <details><summary className="cursor-pointer text-sm font-medium">{t('details')}</summary><p className="admin-muted mt-2 break-all text-xs">{t('overview_recorded_generation')} · <bdi>{review.active_generation||t('not_published')}</bdi></p></details>
    </section>
    <section className={panel+' space-y-4'}>
    {(review.theme_pending||review.settings_pending||review.renderer_pending||review.origin_pending)&&<section className="space-y-3 rounded-lg border border-slate-200 p-3"><h2 className="font-semibold">{t('settings_publication_changes')}</h2>{review.settings_pending&&<><details><summary className="cursor-pointer text-xs">{t('saved_revision')}</summary><p className="break-all text-xs"><bdi>{review.active_settings||t('settings_builtin')}</bdi> → <bdi>{review.intended_settings||t('settings_builtin')}</bdi></p></details><SettingsChanges before={review.previous_settings} after={review.proposed_settings} t={t}/></>}{review.theme_pending&&<div className="space-y-1 rounded border border-slate-200 p-3"><h3 className="text-sm font-medium">{t('theme_change')}</h3><p dir="auto">{review.previous_theme_name} → {review.proposed_theme_name}</p><details><summary className="cursor-pointer text-xs">{t('saved_revision')}</summary><p dir="ltr" className="break-all text-xs">{review.active_theme||t('theme_builtin')} → {review.intended_theme||t('theme_builtin')}</p><p dir="ltr" className="break-all text-xs">{review.theme_digest}</p></details><div className="space-y-1 text-sm"><h4 className="font-medium">{t('theme_external')}</h4>{Object.entries(review.proposed_theme_resources).some(([,origins])=>origins.length)?<dl className="space-y-1">{Object.entries(review.proposed_theme_resources).filter(([,origins])=>origins.length).map(([kind,origins])=><div key={kind}><dt dir="ltr" className="font-mono text-xs">{kind}</dt>{origins.map(origin=><dd key={origin} dir="ltr" className="break-all font-mono text-xs">{origin}</dd>)}</div>)}</dl>:<p>{t('theme_no_external')}</p>}</div><Link className={secondary} href={address(ctx,{view:'themes',theme:review.intended_theme_id,revision:review.intended_theme})}>{t(review.intended_theme?'theme_open_revision':'theme_builtin')}</Link></div>}{review.renderer_pending&&<p className="text-sm">{t('renderer_pending')}</p>}{review.origin_pending&&<p className="text-sm">{t('origin_pending')}</p>}{review.affected_articles!==null&&<p className="text-sm">{t('publication_affected_count',{count:review.affected_articles})}</p>}<RobotsSummary value={review.robots} t={t}/></section>}
    {!review.serving_configured&&<p role="alert" className="text-sm">{t('serving_not_configured')}</p>}
    {review.generation_status==='unknown'&&<p role="alert" className="text-sm">{t('publication_uncertain')}</p>}
    {review.prepared_operation&&<div className="admin-notice admin-notice-warning"><p>{t('overview_publication_recovery')}</p><details><summary className="cursor-pointer text-xs">{t('details')}</summary><p className="break-all text-xs"><bdi>{review.prepared_operation}</bdi></p></details></div>}
    <h2 className="font-semibold">{t('editor_selected_changes')}</h2>
    {review.pending.items.length===0?<Empty>{t('overview_no_pending')}</Empty>:<div className="divide-y divide-slate-200">
      {review.pending.items.map(item=><div key={item.content_id} className="space-y-2 py-3">
        <div className="flex flex-wrap items-center justify-between gap-2"><p className="font-medium break-words" dir="auto">{item.title||item.active_route||t('withdraw_pending')}</p><Status tone="warning">{t(!item.intended_revision?'withdraw_pending':item.active_revision?'overview_pending_update':'publication_pending')}</Status></div>
        <div className="grid gap-2 sm:grid-cols-2">
          <div className="min-w-0"><p className="admin-muted text-xs">{t('editor_current_public_address')}</p><p className="break-all text-sm" dir="ltr">{item.active_route?(review.confirmed_public_address?new URL(review.confirmed_public_address).origin+item.active_route:item.active_route):'—'}</p></div>
          <div className="min-w-0"><p className="admin-muted text-xs">{t('editor_proposed_public_address')}</p><p className="break-all text-sm" dir="ltr">{item.proposed_route?publicUrl(review.public_address,item.proposed_route):'—'}</p></div>
        </div>
        <details><summary className="cursor-pointer text-xs">{t('details')}</summary><p className="break-all text-xs admin-muted"><bdi>{item.active_revision||'—'}</bdi> → <bdi>{item.intended_revision||'—'}</bdi></p></details>
      </div>)}
    </div>}
    {(afterCursor||review.pending.next)&&<div className="flex flex-wrap items-center gap-2"><p className="admin-muted text-sm">{t('editor_review_page_count',{shown:review.pending.items.length,total:review.pending_count})}</p>{afterCursor&&<button className={secondary} disabled={busy||!!pending} onClick={()=>void refresh()}>{t('editor_first_page')}</button>}{review.pending.next&&<button className={secondary} disabled={busy||!!pending} onClick={()=>void refresh(review.pending.next!)}>{t('next_page')}</button>}</div>}
    <Feedback message={message} t={t}/>
    <div className="admin-notice space-y-3">
      <p className="text-sm">{single?t('editor_apply_single_help'):t('editor_apply_all_help')}</p>
      <div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void refresh()}>{t('refresh_review')}</button>
        {pending?<button className={primary} disabled={busy} onClick={()=>void apply(pending)}>{t('retry_exact')}</button>:<button className={primary} disabled={busy||!review.serving_configured||(!review.pending_count&&!dependencyChanges&&!!review.active_generation&&!review.prepared_operation)} onClick={()=>{if(window.confirm(applyConfirmation))void apply({operation_id:crypto.randomUUID(),expected_intent:review.intent_version,expected_generation:review.active_generation,expected_dependencies:review.dependency_digest})}}>{t(applyLabel)}</button>}
      </div>
    </div>
    </section>
  </div>

}
export default function Editorial({p,t}:RequestProps){
  if(p.screen==='settings'&&p.public_settings)return <PublicSettings p={p} t={t}/>
  if(p.screen==='media')return <Media p={p} t={t}/>
  if(p.screen==='publication'&&p.publication_review)return <Publication p={p} t={t}/>
  return p.open_revision||p.new_content_id?<Editor p={p} t={t}/>:<CurrentHistoryView t={t}><ContentList p={p} t={t}/></CurrentHistoryView>
}
