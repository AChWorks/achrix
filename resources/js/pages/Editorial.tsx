// SPDX-License-Identifier: MPL-2.0
import {OtherPublication,publicationScope} from '../components/other-publication'
import {MenuChecks,type MenuCheck} from '../components/menu-checks'
import {useDraftRecovery} from './draft-recovery'
import {useContentBulk} from '../components/content-bulk'
import {SeoDetails,type Seo} from '../components/seo-details'
import {Diagnostics,RedirectList,RoutingFields,type RoutingSettings} from '../components/public-routing'
import {ImageSettings} from '../components/image-settings'
import {MenuEditor,MenuList,type Menu} from '../components/navigation'
import {PostSchedule,PublicationLink} from '../components/post-schedule'
import {ScheduledRevision,type PostStatus} from '../components/schedule-status'
import {PostTerms,AssignmentSummary} from '../components/post-terms'
import {sameAssignments,type Assignment} from '../components/term-selection'
import {type ContentKind, contentForView} from '../components/content-kinds'
import { Updated, PageActions, ContentStatuses, primary, secondary, panel, inputClass as input, Status, Empty, ReviewDialog, WorkspaceFeedback as Feedback } from '../components/admin'
import {Link,router,usePage} from '@inertiajs/react'
import {type ReactNode,Fragment,lazy,Suspense,useEffect,useRef,useState} from 'react'
import {ArrowLeft, Eye, Pencil, Plus, RefreshCw, Check, Send} from 'lucide-react'
import {displayRoute,isCopyRoute,formattedDate,routeInput,routeFromInput,routeValue,suggestSlug,publicUrl,unpublishedContent,type ContentPublication,type SaveReceipt as Receipt,type SaveResult} from '../components/content-state'
import type {JSONContent} from '@tiptap/core'
import type {Translate} from '../language'
const EditorTools=lazy(()=>import('../components/editor-tools'))
const ScheduleCalendar=lazy(()=>import('../components/schedule-calendar'))
const RichDocument=lazy(()=>import('./RichDocument'))
const Media=lazy(()=>import('./Media'))
import {MediaPicker,type PickerUpload,type UploadDraft,type MediaItem} from '../components/media'

import {type ApplyIntent,publicationRecoveryKey,readPublicationRecovery,clearPublicationRecovery,usePublicationRecovery} from './publication-recovery'
import {address,action,request,known,failureMessage,RequestFailure,type Workspace} from '../workspace'
import {useAlive,useLeaveGuard} from '../components/admin-hooks'
import {useHistoryWorkspace,useHistoryRestoration,CurrentHistoryView} from '../components/workspace-memory'
type Page<T>={items:T[];next:string|null}
type Summary={trashed:boolean;id:string;kind:ContentKind;head_revision:string;title:string;route:string;created_at:string;modified_at:string;intended_revision:string|null;active_revision:string|null}
type EditLock={id:string;actor_key:string;acquired_at:string}
type Revision={trashed:boolean;content_id:string;kind:ContentKind;head_revision:string;revision_id:string;parent_revision:string|null;schema_version:number;title:string;description:string;route:string;language:string;direction:'ltr'|'rtl'|'auto';document:JSONContent;terms:Assignment[];actor_key:string;created_at:string;document_error:string|null;edit_lock:EditLock|null;publication:ContentPublication}
type ContentObservation={trashed:boolean;content_id:string;head_revision:string;publication:ContentPublication;edit_lock:EditLock|null}
type History={id:string;parent_revision:string|null;title:string;route:string;created_at:string;actor_key:string}
type Pending={content_id:string;kind:string;active_revision:string|null;intended_revision:string|null;active_route:string|null;proposed_route:string|null;title:string|null}
type Discovery={noindex:boolean;nosnippet:boolean;openai_search_opt_out:boolean;openai_training_opt_out:boolean;anthropic_search_opt_out:boolean;anthropic_training_opt_out:boolean;google_extended_opt_out:boolean}
const identitySlots=['logo','favicon'] as const
type IdentitySlot=typeof identitySlots[number]
type IdentityImage={mediaId:string;sourceRevision:string}
export type PublicSettingsValue=RoutingSettings&Record<IdentitySlot,IdentityImage|null>&{category_prefix:string;tag_prefix:string;title:string;description:string;language:string;direction:'ltr'|'rtl'|'auto';navigation:Menu[];discovery:Discovery}
type SettingsHistory={id:string;parent_revision:string|null;actor_key:string;created_at:string}
type RobotsPlan={origin:string;base_path:string;owner:'site'|'host';excluded_bindings:string[];opt_out_agents:string[];sitemap:string|null}
export type PublicSettingsView={head_revision:string|null;selected_revision:string|null;intended_revision:string|null;active_revision:string|null;settings:PublicSettingsValue;history:Page<SettingsHistory>;draft_robots:RobotsPlan;active_robots:RobotsPlan}
export type Review={menu_checks:MenuCheck[];theme_pending:boolean;intended_theme:string|null;active_theme:string|null;proposed_theme_name:string;previous_theme_name:string;theme_digest:string;intended_theme_id:string|null;proposed_theme_resources:Record<string,string[]>;settings_pending:boolean;intended_settings:string|null;active_settings:string|null;renderer_pending:boolean;origin_pending:boolean;robots:RobotsPlan;dependency_digest:string;proposed_settings:PublicSettingsValue;previous_settings:PublicSettingsValue;affected_articles:number|null;intent_version:string;active_generation:string|null;serving_configured:boolean;pointer_matches:boolean;generation_status:'confirmed'|'unpublished'|'unknown'|'recovery';confirmed_public_address:string|null;public_address:string;prepared_operation:string|null;resume_operation:ApplyIntent|null;pending_count:number;pending:Page<Pending>;focused_content:Pending|null}
export type EditorialProps={page_templates?:Record<string,string>;theme_view?:import("./Themes").ThemeView;public_settings?:PublicSettingsView;editorial_context?:Workspace;content_rows?:Page<Summary>;open_revision?:Revision;revision_history?:Page<History>;new_content_id?:string;new_content_language?:string;new_content_direction?:Draft['direction'];post_schedules?:Record<string,PostStatus>;new_document?:JSONContent;schema_version?:number;media_rows?:Page<MediaItem>;publication_review?:Review}
type Props=EditorialProps&{navigation:{save_settings:string};screen:string;csrf:string;locale:string}
type T=Translate
type RequestProps={p:Props;t:T}
export type Draft={operation_id:string;content_id:string;expected_head:string|null;kind:ContentKind;schema_version:number;title:string;description:string;route:string;language:string;direction:'ltr'|'rtl'|'auto';document:JSONContent;terms?:Assignment[]}


function More({p,next,t,extra={}}:RequestProps&{next:string|null;extra?:Record<string,string>}){return next?<Link className={secondary} href={address(p.editorial_context!,{view:p.screen,...extra,after:next})}>{t('next_page')}</Link>:null}
async function selectIntent(ctx:Workspace,review:Review,content:string,revision:string|null) {
  const result=await request<{intent_version:string}>(action(ctx,'publication-select'),ctx,{
    content_id:content,revision_id:revision,expected_intent:review.intent_version,expected_generation:review.active_generation
  })
  if(typeof result.intent_version!=='string'||!result.intent_version)throw new Error('unknown_publication_intent')
  return result.intent_version
}
function applyRequest(review:Review):ApplyIntent{
  return {operation_id:crypto.randomUUID(),expected_intent:review.intent_version,expected_generation:review.active_generation,expected_dependencies:review.dependency_digest}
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
// Reconciliation edits only the working copy. The expected-head check remains authoritative.
function Comparison({p,t,left,right,leftRevision,replace}:{p:Props;t:T;left:Draft;right:Revision;leftRevision:string|null;replace?:(doc:JSONContent)=>void}){
  const ctx=p.editorial_context!
  const fields=['title','description','route','language','direction','schema_version'] as const
  const canonical=(value:unknown):string=>JSON.stringify(value,(_key,v)=>v&&typeof v==='object'&&!Array.isArray(v)?Object.fromEntries(Object.keys(v).sort().map(k=>[k,v[k]])):v)
  const sameDocument=canonical(left.document)===canonical(right.document)
  const a=left.document.content??[],b=right.document.content??[]
  const differences=Array.from({length:Math.max(a.length,b.length)},(_,i)=>i).filter(i=>canonical(a[i])!==canonical(b[i]))
  function blocks(node:JSONContent,revision:string|null):React.ReactNode {
    if(node.type==='doc'&&node.attrs){
      const {byline,pageTemplate,featuredImage,seo}=node.attrs
      return <div dir={node.attrs.dir||'auto'}>{byline&&<p>{t('editor_byline')} · {byline}</p>}{pageTemplate&&<p>{t('editor_template')} · {pageTemplate}</p>}{featuredImage&&<>{t('editor_featured')}{blocks({type:'mediaReference',attrs:featuredImage},revision)}</>}
        {seo&&<div className="space-y-1 text-sm">
          <strong>{t('seo_section')}</strong>
          {seo.title&&<p dir="auto">{t('seo_title')} · {seo.title}</p>}
          {seo.description&&<p dir="auto">{t('seo_description')} · {seo.description}</p>}
          {seo.canonical&&<p>{t('seo_canonical')} · <bdi dir="ltr">{seo.canonical}</bdi></p>}
          {seo.noindex&&<p>{t('seo_noindex')}</p>}
          {seo.socialImage&&<>{t('seo_image')}{blocks({type:'mediaReference',attrs:seo.socialImage},revision)}</>}
        </div>}
        {blocks({...node,attrs:undefined},revision)}</div>
    }
    if(node.type==='text')return <span>{node.text}</span>
    if(node.type==='hardBreak')return <br/>
    if(node.type==='button')return <span>{node.attrs?.label} · <bdi>{node.attrs?.href}</bdi></span>
    if(node.type==='tableOfContents')return <bdi>{t('block_contents')}</bdi>
    if(node.type==='mediaReference')return <span className="block rounded border border-slate-200 p-2 text-xs" dir="auto">{(revision||ctx.can_select_media)&&<img loading="lazy" alt={String(node.attrs?.alt||'')} src={action(ctx,revision?'revision-image':'media-image',{content:left.content_id,revision,media:String(node.attrs?.mediaId||''),source:String(node.attrs?.sourceRevision||'')})} className="max-h-40 max-w-full object-contain"/>}{t('media')} · {String(node.attrs?.alt||'')}<span className="block break-all"><bdi>{String(node.attrs?.mediaId||'')}</bdi> / <bdi>{String(node.attrs?.sourceRevision||'')}</bdi></span></span>
    return <div className="space-y-1" dir={node.attrs?.dir||'auto'}>{node.content?.map((child,i)=><Fragment key={i}>{blocks(child,revision)}</Fragment>)}</div>
  }
  return <div className="space-y-3">
    <div className="grid gap-2 sm:grid-cols-2">
      <div className="min-w-0 space-y-2"><h3 className="font-medium">{t('comparison_yours')}</h3>{leftRevision&&<a className={secondary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:left.content_id,revision:leftRevision})}>{t('preview_saved')}</a>}</div>
      <div className="min-w-0 space-y-2"><h3 className="font-medium">{t('comparison_current')}</h3><a className={secondary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:right.content_id,revision:right.revision_id})}>{t('preview_saved')}</a></div>
    </div>
    {fields.map(field=><div key={field} className="space-y-1"><p className="text-xs font-medium text-slate-600">{t(field==='route'?'public_route':field==='language'?'content_language':field==='direction'?'content_direction':field)} · {t(left[field]===right[field]?'comparison_same':'comparison_changed')}</p><div className="grid gap-2 sm:grid-cols-2">{[left[field],right[field]].map((value,i)=><p key={i} dir="auto" className="min-w-0 whitespace-pre-wrap break-words rounded bg-slate-50 p-2 text-sm">{field==='route'?displayRoute(String(value)):value}</p>)}</div></div>)}
    {left.kind==='post'&&!sameAssignments(left.terms??[],right.terms??[])&&<>
      <p className="text-xs font-medium text-slate-600">{t('categories')} · {t('tags')} · {t('comparison_changed')}</p>
      <div className="grid gap-2 sm:grid-cols-2">{[left.terms,right.terms].map((terms,i)=>
        <div key={i} className="min-w-0 rounded bg-slate-50 p-2 text-sm"><AssignmentSummary ctx={ctx} t={t} value={terms??[]}/></div>)}</div>
    </>}
    <p className="text-xs font-medium text-slate-600">{t('document')} · {t(sameDocument?'comparison_same':'comparison_changed')}</p>
    {differences.length>0&&<details><summary className="cursor-pointer font-medium">{t('reuse_changed')} ({differences.length})</summary>
      {differences.map(i=><section key={i} className="my-2 space-y-2">
        <p className="text-xs">#{i+1}</p>
        <div className="grid gap-2 sm:grid-cols-2">{[a[i],b[i]].map((node,n)=><div key={n} className="min-w-0 break-words rounded bg-slate-50 p-2">
          {node?<>{blocks(node,n===0?leftRevision:right.revision_id)}<details><summary>{t('details')}</summary><pre className="overflow-auto text-xs" dir="ltr">{JSON.stringify(node,null,2)}</pre></details></>:'—'}
        </div>)}</div>
        {replace&&i<=a.length&&(b[i]||a.length>1)&&<button className={secondary} type="button" onClick={()=>{
          if(!window.confirm(t('reuse_confirm')))return
          const next=[...a];next.splice(i,a[i]?1:0,...(b[i]?[b[i]]:[]))
          replace({...left.document,content:next})
        }}>{t(b[i]?'reuse_take':'reuse_remove')}</button>}
      </section>)}
    </details>}
    <div className="grid gap-2 sm:grid-cols-2">{[left.document,right.document].map((doc,i)=><div key={i} className="min-w-0 space-y-2 break-words rounded bg-slate-50 p-3 text-sm">{blocks(doc,i===0?leftRevision:right.revision_id)}<details><summary>{t('retained_document')}</summary><pre className="max-h-64 overflow-auto whitespace-pre-wrap break-all text-xs" dir="ltr">{JSON.stringify(doc,null,2)}</pre></details></div>)}</div>
  </div>
}
function LanguageField({locale,t,value,disabled,change,site=false}:{
  locale:string;t:T;value:string;disabled:boolean;change:(code:string)=>void;site?:boolean
}){
  const [custom,setCustom]=useState(false)
  const codes=['en','fa']
  const other=custom||!codes.includes(value)
  const names=new Intl.DisplayNames(locale,{type:'language'})
  const id=site?'public-language':'editorial-language'
  return <div className="space-y-1 text-sm">
    <label htmlFor={id}>{t(site?'public_language':'editor_language')}</label>
    <select id={id} className={input} aria-label={t(site?'public_language':'content_language')} disabled={disabled}
      value={other?'other':value} onChange={event=>{
        const code=event.target.value
        setCustom(code==='other')
        if(code!=='other')change(code)
      }}>
      {codes.map(code=><option key={code} value={code}>{names.of(code)}</option>)}
      <option value="other">{t('editor_other_language')}</option>
    </select>
    {other&&<input className={input} aria-label={t('editor_language_code')} dir="ltr" value={value} required disabled={disabled}
      onChange={event=>{setCustom(true);change(event.target.value)}}/>}
  </div>
}
type EditorSnapshot={
  pickerTarget:'inline'|'featured'|'social';unsent:UploadDraft|null;upload:PickerUpload|null;draft:Draft;confirmed:string|null;pending:Draft|null;dirty:boolean;invalid:boolean;
  restoreSource:string|null;conflicted:boolean;routeEdited:boolean;historical:boolean;
  message:string;saveDiagnostic:string
}
function contentFilters(params:URLSearchParams,view:string){
  const values:Record<string,string>={}
  for(const name of ['search','status','block_id','after',...(view==='posts'?['term_id']:[])]){
    const value=params.get(name)
    if(value)values[name]=value
  }
  return values
}
function focusEditorField(id:string){
  const field=document.getElementById(id)
  const details=field?.closest('details')
  if(details)details.open=true
  field?.focus()
  field?.scrollIntoView({block:'center'})
}
function Editor({p,t}:RequestProps){
  const ctx=p.editorial_context!,saved=p.open_revision,alive=useAlive()
  const pageUrl=usePage().url
  const params=new URL(pageUrl,window.location.origin).searchParams
  const revisionParam=params.get('revision')
  const filters=contentFilters(params,p.screen)
  const initial:Draft={operation_id:'',content_id:saved?.content_id||p.new_content_id!,expected_head:saved?.head_revision||null,kind:contentForView(p.screen).kind,schema_version:saved?.schema_version||p.schema_version!,title:saved?.title||'',description:saved?.description||'',route:saved?.route||'',language:saved?.language||p.new_content_language||'en',direction:saved?.direction||p.new_content_direction||'auto',document:saved?.document||p.new_document!,terms:saved?.terms}
  const memory=useHistoryWorkspace<EditorSnapshot>(JSON.stringify(['achrix.editor',ctx.site,ctx.actor_key,p.screen,saved?.content_id||params.get('content')||'new',revisionParam]))
  const restored=memory.restored,historyRestore=useHistoryRestoration()
  const [draft,setDraft]=useState(restored?.draft||initial),[confirmed,setConfirmed]=useState(restored?restored.confirmed:saved?.revision_id||null),[pending,setPending]=useState<Draft|null>(restored?.pending||null),[dirty,setDirty]=useState(restored?.dirty||false),[busy,setBusy]=useState(false),[message,setMessage]=useState(restored&&(restored.pending||restored.conflicted)?restored.message:''),[invalid,setInvalid]=useState(restored?.invalid??!!saved?.document_error)
  // Preserve this very history entry and its mounted workspace, including
  // an open schedule, preview or publication. Replacing only after a receipt
  // also covers recovered operations and locale responses that raced the save.
  useEffect(()=>{
    if(!ctx.can_read||saved||!confirmed||memory.discard.current)return
    const url=new URL(pageUrl,window.location.origin)
    if(url.searchParams.get('new')!=='1'||url.href!==window.location.href)return
    url.searchParams.delete('new')
    url.searchParams.set('content',draft.content_id)
    router.replace({url:url.href,preserveState:true,preserveScroll:true})
  },[ctx.can_read,saved,confirmed,draft.content_id,pageUrl])
  const [upload,setUpload]=useState<PickerUpload|null>(ctx.can_media?restored?.upload??null:null)
  const [unsent,setUnsent]=useState<UploadDraft|null>(ctx.can_media?restored?.unsent??null:null)
  const [previewReady,setPreviewReady]=useState(false)
  const [pickerTarget,setPickerTarget]=useState<EditorSnapshot['pickerTarget']>(restored?.pickerTarget??'inline')
  const [picker,setPicker]=useState(!!unsent),[selection,setSelection]=useState<{item:MediaItem;alt:string}|null>(null)
  const [history,setHistory]=useState(p.revision_history),[current,setCurrent]=useState<Revision|null>(null),[lock,setLock]=useState<EditLock|null>(restored||historyRestore?null:saved?.edit_lock||null),[editorGeneration,setEditorGeneration]=useState(0),[restoreSource,setRestoreSource]=useState<string|null>(restored?.restoreSource||null)
  const [conflicted,setConflicted]=useState(restored?.conflicted||false)
  const [observation,setObservation]=useState<ContentObservation|null>(()=>
    ctx.can_read&&(restored?.confirmed||restored?.pending||historyRestore&&saved)?null:
    {trashed:saved?.trashed??false,content_id:initial.content_id,head_revision:saved?.head_revision||'',publication:saved?.publication||unpublishedContent,edit_lock:saved?.edit_lock||null})
  const [observationFeedback,setObservationFeedback]=useState('')
  const observationSequence=useRef(0)
  const observationInFlight=useRef<number|null>(null)
  const observationRequired=ctx.can_read&&!!(confirmed||pending||saved)
  const historyObserved=useRef<number|null>(null)
  const restoring=observationRequired&&historyRestore!==null&&historyObserved.current!==historyRestore
  const currentObservation=restoring?null:observation
  const trashed=currentObservation?.trashed??saved?.trashed??false
  const publication=currentObservation?.publication
  const [routeEdited,setRouteEdited]=useState(restored?.routeEdited??!!saved)
  const recoveryKey=publicationRecoveryKey(ctx)
  const [retry,setRetry]=useState<ApplyIntent|null>(()=> {
    const retained=readPublicationRecovery(recoveryKey)
    return retained?.direct?.content_id===draft.content_id?retained:null
  })
  const [publishing,setPublishing]=useState(false)
  const [publishedUrl,setPublishedUrl]=useState<string|null>(null)
  const publishingRef=useRef(false)
  const [saveDiagnostic,setSaveDiagnostic]=useState(restored?.saveDiagnostic||'')
  // Opening an explicit current revision establishes an editing workspace.
  // Later observations describe the server, not the user's viewing intent.
  // Keep that intent even for clean explicit entries restored by Back/Forward.
  const [historical,setHistorical]=useState(restored?.historical??(!!saved&&revisionParam!==null&&saved.revision_id!==saved.head_revision))
  memory.latest.current=unsent||upload||dirty||pending||confirmed!==(saved?.revision_id||null)||conflicted||(revisionParam!==null&&!historical)
    ?{pickerTarget,unsent,upload,draft,confirmed,pending,dirty,invalid,restoreSource,conflicted,routeEdited,historical,message,saveDiagnostic}:undefined
  const locked=!restoring&&!!lock&&lock.actor_key!==ctx.actor_key
  const copies=useDraftRecovery(ctx,t,p.locale,draft,routeEdited,!trashed&&ctx.can_edit&&!historical&&!invalid,dirty,
    busy||!!pending||publishing||!!unsent||!!upload||!!retry,confirmed?draft.content_id:null,({draft:copy,route_edited})=>{
      setDraft({...copy,operation_id:''})
      if(!ctx.can_read)setConfirmed(copy.expected_head)
      setRouteEdited(route_edited)
      setDirty(true)
      setEditorGeneration(v=>v+1)
      if(ctx.can_read&&copy.expected_head!==confirmed){
        setConflicted(true)
        setMessage('head_conflict')
        void inspectCurrent()
      }
    })
  const editable=!trashed&&ctx.can_edit&&!historical&&!invalid&&!pending&&!busy&&!locked&&!publishing
  function acceptObservation(value:ContentObservation){
    observationSequence.current++
    observationInFlight.current=null
    setObservation({trashed:value.trashed,content_id:value.content_id,head_revision:value.head_revision,publication:value.publication,edit_lock:value.edit_lock});setLock(value.edit_lock);setObservationFeedback('')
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
    else{setDraft({...draft,operation_id:'',expected_head:current.revision_id,schema_version:current.schema_version,title:current.title,description:current.description,route:current.route,language:current.language,direction:current.direction,document:current.document,terms:current.terms});setInvalid(!!current.document_error);setEditorGeneration(v=>v+1);setDirty(false)}
    if(!keepInput){copies.clear();setHistorical(false);setConfirmed(current.revision_id);setRouteEdited(true);setCurrent(null)}setConflicted(false);setRestoreSource(null);setMessage(keepInput?'manual_reconciliation':'current_loaded')
  }
  useLeaveGuard(!!unsent||!!upload||dirty||!!pending||publishing,t,()=>{memory.discard.current=true})
  useEffect(()=>router.on('finish',()=>{if(alive.current)memory.discard.current=false}),[])
  function change<K extends keyof Draft>(field:K,value:Draft[K]){
    if(field==='route'&&message==='daily_editor_route_owned')setMessage('')
    memory.discard.current=false;setDraft(d=>({...d,[field]:value}));setDirty(true)
  }
  function replaceDocument(doc:JSONContent){
    if(!editable)return
    change('document',doc)
    setEditorGeneration(v=>v+1)
  }
  const attrs=draft.document.attrs||{}
  const featured=attrs.featuredImage
  const templates=Object.entries(p.page_templates||{})
  const unavailable=attrs.pageTemplate&&!templates.some(([key])=>key===attrs.pageTemplate)
  function changeAttribute(name:string,value:unknown){
    const next={...attrs}
    if(value===undefined||value==='')delete next[name]
    else next[name]=value
    change('document',{...draft.document,attrs:next})
  }
  function changeSeo(patch:Seo){
    const next=Object.fromEntries(Object.entries({...attrs.seo,...patch}).filter(([,v])=>v!=null&&v!==''))
    changeAttribute('seo',Object.keys(next).length?next:undefined)
  }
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
        accepted={...exact,kind:value.kind,schema_version:value.schema_version,title:value.title,description:value.description,route:value.route,language:value.language,direction:value.direction,document:value.document,terms:value.terms}
        setInvalid(false);setEditorGeneration(v=>v+1)
      }catch(error){if(alive.current)setMessage(failureMessage(error,'save_uncertain'));return null}
    }
    copies.clear()
    setHistorical(false);setConfirmed(receipt.revision_id);setDraft({...accepted,operation_id:'',expected_head:receipt.revision_id});setDirty(false);setPending(null);setRestoreSource(null);setConflicted(false);setCurrent(null);setMessage('draft_saved');setRouteEdited(true);void refreshHistory();if(ctx.can_read&&!publishingRef.current)void refreshObservation(exact.content_id,true);return receipt
  }
  async function send(exact:Draft,source:string|null=restoreSource):Promise<Receipt|null>{
    const retrying=!!pending
    memory.discard.current=false
    setPending(exact);setRestoreSource(source);setBusy(true);setMessage('');setSaveDiagnostic('')
    try{const result=await request<SaveResult>(action(ctx,source?'content-restore':'content-save'),ctx,source?{operation_id:exact.operation_id,content_id:exact.content_id,revision_id:source,expected_head:exact.expected_head}:exact);if(!alive.current)return null
      if(result.receipt&&(result.status==='saved'||result.status==='replayed'))return await acknowledge(result.receipt,exact,source)
      else if(result.status==='trashed'){setPending(null);setRestoreSource(null);setMessage('content_trashed');if(ctx.can_read)await refreshObservation(exact.content_id,true)}
      else if(result.status==='head_conflict'||result.status==='operation_conflict'||result.status==='locked'){setPending(null);setRestoreSource(null);setConflicted(result.status==='head_conflict'&&ctx.can_read);setMessage(result.status==='locked'?'document_locked':result.status);if(ctx.can_read&&(result.status==='head_conflict'||result.status==='locked'))await inspectCurrent()}
      else setMessage('save_uncertain')
    }catch(error){if(alive.current){if(known(error)&&!retrying){setPending(null);setRestoreSource(null);setMessage('save_rejected');if(error instanceof RequestFailure)setSaveDiagnostic(error.diagnostic||'')}else setMessage(failureMessage(error,'save_uncertain'))}}finally{if(alive.current)setBusy(false)}
    return null
  }
  async function reconcile(){if(!pending)return;setBusy(true);try{const receipt=await request<Receipt|null>(action(ctx,'content-receipt',{op:pending.operation_id}),ctx);if(!alive.current)return;if(receipt)await acknowledge(receipt,pending,restoreSource);else setMessage('save_uncertain')}catch(error){if(alive.current)setMessage(failureMessage(error,'save_uncertain'))}finally{if(alive.current)setBusy(false)}}
  async function publish(){
    if(publishingRef.current)return
    publishingRef.current=true;setPublishing(true);setPublishedUrl(null);setMessage('')
    let operation=retry
    let sent=false
    try{
      if(!operation){
        let revision=confirmed
        if(dirty||!revision){
          const receipt=await send({...draft,operation_id:crypto.randomUUID()},null)
          if(!receipt||!alive.current)return
          revision=receipt.revision_id
          invalidateObservation()
        }
        if(!revision)return
        const review=await request<Omit<ApplyIntent,'operation_id'|'direct'>>(action(ctx,'publication-direct-review',{content:draft.content_id,revision}),ctx)
        if(!alive.current)return
        if(readPublicationRecovery(recoveryKey)){setMessage('editor_pending_request');return}
        operation={operation_id:crypto.randomUUID(),expected_intent:review.expected_intent,expected_generation:review.expected_generation,expected_dependencies:review.expected_dependencies,direct:{content_id:draft.content_id,revision_id:revision}}
      }
      const exact=operation
      const result=await request<{operation_id:string;state:string;public_url?:string|null;rejection?:string}>(action(ctx,'publication-apply'),ctx,exact,()=>{
        if(!alive.current)return false
        const prior=readPublicationRecovery(recoveryKey)
        if(prior&&prior.operation_id!==exact.operation_id)return false
        setRetry(exact)
        try{sessionStorage.setItem(recoveryKey,JSON.stringify(exact))}catch{/* retain in this mounted editor */}
        sent=true
        return true
      })
      if(result.operation_id!==exact.operation_id||!['confirmed','stale','not_started'].includes(result.state))throw new Error('unknown_publication')
      clearPublicationRecovery(recoveryKey,exact)
      if(!alive.current)return
      setRetry(null)
      setPublishedUrl(result.state==='confirmed'?result.public_url??null:null)
      setMessage(result.state==='confirmed'?'publication_confirmed':
        result.state==='not_started'&&result.rejection==='route_already_owned'?'daily_editor_route_owned':'editor_publish_changed')
      await refreshObservation(draft.content_id,true)
    }catch(error){
      const rejected=known(error)&&!retry
      if(operation&&rejected&&sent)clearPublicationRecovery(recoveryKey,operation)
      if(!alive.current)return
      if(rejected)setRetry(null)
      setMessage(failureMessage(error,rejected?'editor_publish_changed':sent||retry?'publication_uncertain':'editor_observation_unavailable'))
      if(rejected)await refreshObservation(draft.content_id,true)
    }finally{publishingRef.current=false;if(alive.current)setPublishing(false)}
  }
  const canSave=!trashed&&ctx.can_edit&&!historical&&!invalid&&!locked&&!conflicted&&!busy&&!pending&&!publishing&&!!draft.title.trim()&&!!draft.route
  const selectionAlreadySaved=!!publication?.intended_revision&&publication.intended_revision!==publication.active_revision
  const publishLabel=publication?.active_revision?'editor_update':'editor_publish'
  const reviewLink=address(ctx,{view:'publication',content:draft.content_id,revision:publication?.intended_revision||confirmed})
  const newerHead=ctx.can_read&&!!currentObservation&&!!confirmed&&currentObservation.head_revision!==draft.expected_head
  const stateLabel=trashed?'content_trash':historical?'saved_revision':!confirmed?'editor_new_draft':publication?.active_revision===confirmed?'published':'editor_saved_draft'
  const suggestedSlug=suggestSlug(draft.title)
  return <div className="space-y-4">
    {copies.controls}
    <PageActions><Link className={secondary} href={address(ctx,{view:p.screen,status:trashed?'trash':null,...filters})}><ArrowLeft size={17} className="rtl:rotate-180" aria-hidden="true"/>{t('back_to_content')}</Link></PageActions>
    {trashed&&<div className="admin-notice">{t('content_trashed')}</div>}
    <div className="admin-editor-actions">
      <div>
        <h2 className="admin-draft-heading">{t(stateLabel)}</h2>
        <p className="admin-muted" role="status">{busy&&pending?t('saving'):copies.status}</p>
      </div>
      <div className="admin-actions">
        {ctx.can_edit&&!trashed&&!historical&&!invalid&&<button type="button" className={ctx.can_publish?secondary:primary} disabled={!canSave} onClick={()=>void send({...draft,operation_id:crypto.randomUUID()},null)}><Check size={16} aria-hidden="true"/>{t('save_draft')}</button>}
        {ctx.can_read&&(!confirmed&&canSave?<button className={secondary} type="button" onClick={async()=>{if(await send({...draft,operation_id:crypto.randomUUID()},null)&&alive.current)setPreviewReady(true)}}><Eye size={16} aria-hidden="true"/>{t('editor_save_preview')}</button>:confirmed?<a className={secondary} target="_blank" rel="noopener" title={t('preview_saved')} href={action(ctx,'content-preview',{content:draft.content_id,revision:confirmed})}>
          <Eye size={16} aria-hidden="true"/>{t('preview_content')}
        </a>:<button className={secondary} type="button" disabled title={t('editor_preview_after_save')}><Eye size={16} aria-hidden="true"/>{t('preview_content')}</button>)}
        {draft.kind==='post'&&ctx.can_publish&&!trashed&&!historical&&!invalid&&<PostSchedule ctx={ctx} t={t} linkedSchedule={saved?params.get('schedules'):null} editor={{
          content:draft.content_id,title:draft.title,revision:confirmed,dirty,
          canSave:canSave&&!newerHead,busy:busy||!!pending||publishing||!!retry||(!confirmed&&!canSave),
          save:async()=>(await send({...draft,operation_id:crypto.randomUUID()},null))?.revision_id??null,
          refresh:()=>void refreshObservation(draft.content_id,true),
        }}/>}
        {ctx.can_publish&&!trashed&&!historical&&!invalid&&<button type="button" className={primary} disabled={retry?busy||publishing:!canSave||(!dirty&&!!confirmed&&publication?.active_revision===confirmed)} onClick={()=>void publish()}><Send size={16} aria-hidden="true"/>{t(publishing?'editor_preparing_publication':retry?'retry_exact':publishLabel)}</button>}
      </div>
    </div>
    {editable&&(!draft.title.trim()||!draft.route)&&<p className="text-sm" role="status">
      <button type="button" className="admin-text-link" onClick={()=>focusEditorField(draft.title.trim()?'editorial-route':'titleinput')}>
        {t(draft.title.trim()?'daily_editor_enter_route':'daily_editor_enter_title')}
      </button>
    </p>}
    {editable&&isCopyRoute(draft.route,draft.content_id)&&<button type="button" className="admin-text-link text-sm" onClick={()=>focusEditorField('editorial-route')}>{t('daily_editor_copy_route')}</button>}
    {ctx.can_read&&<p className="admin-muted text-xs">{t(dirty&&confirmed?'editor_preview_saved_help':'daily_editor_preview')} {ctx.can_theme&&<Link className="admin-text-link" href={address(ctx,{view:'themes'})}>{t('daily_editor_theme_preview')}</Link>}</p>}
    {upload&&(!picker||!editable)&&ctx.can_media&&<div className="admin-notice admin-notice-warning">{t(upload.prepare?'media_preparation_failed':'upload_uncertain')} <button type="button" className="admin-text-link" disabled={!editable} onClick={()=>setPicker(true)}>{t('media_resume_upload')}</button></div>}
    {observationRequired&&(!currentObservation||observationFeedback||invalid)&&<div className="flex flex-wrap items-center gap-2 text-sm">
      {observationFeedback&&<p role="status" className="admin-muted">{t(observationFeedback)}</p>}
      <button className="admin-text-link" type="button" disabled={busy||publishing} onClick={()=>void refreshObservation(draft.content_id,true)}>{t('editor_refresh_status')}</button>
    </div>}
    {newerHead&&<div className="admin-notice flex flex-wrap gap-2 items-center justify-between"><p>{t('editor_newer_head')}</p><button className={secondary} disabled={busy||!!pending||publishing} onClick={()=>void inspectCurrent()}>{t('compare_current')}</button></div>}
    {previewReady&&confirmed&&ctx.can_read&&<ReviewDialog title={t('preview_content')} close={()=>setPreviewReady(false)}>
      <p dir="auto" className="break-words">{draft.title}</p>
      <div className="admin-actions justify-end">
        <button type="button" className={secondary} onClick={()=>setPreviewReady(false)}>{t('close')}</button>
        <a autoFocus className={primary} target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:draft.content_id,revision:confirmed})} onClick={()=>setPreviewReady(false)}>{t('preview_saved')}</a>
      </div>
    </ReviewDialog>}
    {message==='daily_editor_route_owned'?<p role="alert" className="admin-notice admin-notice-warning">
      {t(message)} {editable&&<button type="button" className="admin-text-link" onClick={()=>focusEditorField('editorial-route')}>{t('public_route')}</button>}
    </p>:message!==copies.statusKey&&<Feedback message={message} t={t}/>}
    {message==='publication_confirmed'&&<PublicationLink url={publishedUrl}/>}
    {saveDiagnostic&&<details className="admin-notice"><summary className="cursor-pointer font-medium">{t('details')}</summary><p className="break-all pt-2" dir="auto">{t(saveDiagnostic)}</p></details>}
    {pending&&<div className={panel+' space-y-2'}><p className="text-sm">{t('uncertain_help')}</p><details><summary className="cursor-pointer text-sm">{t('details')}</summary><p className="break-all text-xs" dir="ltr">{pending.operation_id}</p></details><div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void reconcile()}>{t('inspect_receipt')}</button><button className={primary} disabled={busy} onClick={()=>void send(pending)}>{t('retry_exact')}</button></div></div>}
    {ctx.can_publish&&selectionAlreadySaved&&<div className="admin-notice flex flex-wrap items-center justify-between gap-3">
      <p>{t('editor_selected_pending')}</p><Link className={primary} href={reviewLink}>{t('review_publication')}</Link>
    </div>}
    {historical&&<p className="admin-notice">{t('historical_revision')}</p>}
    {locked&&<p role="alert" className="admin-notice admin-notice-warning">{t('document_locked')}</p>}
    {current&&<section className={panel+' space-y-3'}><h2 className="font-semibold">{t('compare_current')}</h2><p className="admin-muted text-sm">{t('editor_saved_at')} <time dateTime={current.created_at}>{formattedDate(current.created_at,p.locale)}</time></p><details><summary className="cursor-pointer text-sm">{t('details')}</summary><p className="text-xs break-all"><bdi>{current.revision_id}</bdi> · <bdi>{current.actor_key}</bdi></p></details><Comparison replace={editable&&!current.document_error?replaceDocument:undefined} p={p} t={t} left={draft} right={current} leftRevision={dirty?null:confirmed}/><div className="flex flex-wrap gap-2">{ctx.can_edit&&<button className={secondary} disabled={busy||!!pending} onClick={()=>useCurrent(false)}>{t('use_current')}</button>}{ctx.can_edit&&!historical&&conflicted&&!current.document_error&&<button className={secondary} disabled={busy||!!pending||locked} onClick={()=>useCurrent(true)}>{t('reconcile_manually')}</button>}{ctx.can_edit&&!trashed&&historical&&!dirty&&!invalid&&!locked&&confirmed&&current.revision_id!==confirmed&&<button className={primary} disabled={busy||!!pending} onClick={()=>{if(window.confirm(t('restore_confirm')))void send({...draft,expected_head:current.revision_id,operation_id:crypto.randomUUID()},confirmed)}}>{t('restore_revision')}</button>}<button className={secondary} onClick={()=>setCurrent(null)}>{t('close')}</button></div></section>}
    <div className="admin-editor-grid">
      {invalid?<section className={panel+' space-y-2'}><p role="alert">{t('unsupported_document')}</p><textarea className={input+' min-h-64 font-mono'} dir="ltr" readOnly value={JSON.stringify(draft.document,null,2)} aria-label={t('retained_document')}/></section>:
      <div className="admin-card admin-writing">
        <input id="titleinput" autoComplete="off" aria-label={t('title')} placeholder={t('editor_add_title')} className="admin-editor-title" dir={draft.title?'auto':undefined} value={draft.title} readOnly={!editable} onChange={e=>changeTitle(e.target.value)}/>
        <Suspense fallback={<p role="status">{t('loading_editorial')}</p>}><RichDocument openPicker={()=>{setPickerTarget('inline');setPicker(true)}} key={editorGeneration} initial={draft.document} editable={editable} direction={draft.direction} context={ctx} revision={confirmed?{content_id:draft.content_id,revision_id:confirmed}:undefined} selected={selection?.item||null} selectedAlt={selection?.alt||''} clearSelection={()=>setSelection(null)} onUpdate={value=>change('document',{...value,attrs:{...draft.document.attrs,...value.attrs}})} onInvalid={()=>setInvalid(true)} t={t}/></Suspense>
        {picker&&editable&&ctx.can_select_media&&<MediaPicker ctx={ctx} unsent={unsent} stage={value=>{memory.discard.current=false;setUnsent(value)}} pending={upload} retain={value=>{memory.discard.current=false;setUpload(value)}} locale={p.locale} t={t} close={()=>setPicker(false)} onSelect={(item,alt)=>{
          const image={mediaId:item.media_id,sourceRevision:item.source_id,alt}
          if(pickerTarget==='featured')changeAttribute('featuredImage',image)
          else if(pickerTarget==='social')changeSeo({socialImage:image})
          else setSelection({item,alt})
          setPicker(false)
        }}/>}
      </div>}
      <details open className={panel+' admin-editor-details'}>
        <summary className="cursor-pointer font-semibold">{t('details')}</summary>
        <div><h3>{t('publication_status')}</h3>
          {currentObservation?<ContentStatuses value={{...currentObservation.publication,head_revision:currentObservation.head_revision}} t={t}/>:<Status tone="warning">{t('editor_observation_unknown')}</Status>}
          {observationRequired&&currentObservation&&!observationFeedback&&<button className="admin-text-link block text-xs mt-2" type="button" disabled={busy||publishing} onClick={()=>void refreshObservation(draft.content_id,true)}>{t('editor_refresh_status')}</button>}
        </div>
        <div className="space-y-2">
          <label htmlFor="editorial-route" className="block text-sm font-medium">{t('public_route')}</label>
          <p className="admin-muted break-all text-xs" dir="ltr">{ctx.public_address.replace(/\/$/,'')}/</p>
          <div className="admin-permalink" dir="ltr"><span aria-hidden="true">/</span><input id="editorial-route" className={input} dir="ltr" value={displayRoute(routeInput(draft.route))} disabled={!editable} autoComplete="off" aria-describedby="editorial-route-help" onChange={e=>{setRouteEdited(true);change('route',routeFromInput(e.target.value,ctx.public_address))}}/></div>
          <p id="editorial-route-help" className="admin-muted text-xs">{t('editor_slug_help')}</p>
          {editable&&suggestedSlug&&routeInput(draft.route)!==suggestedSlug&&<button type="button" className="admin-text-link text-xs" onClick={()=>{setRouteEdited(true);change('route',routeValue(suggestedSlug))}}>{t('editor_suggest_slug')} <bdi dir="ltr">{suggestedSlug}</bdi></button>}
        </div>
        <div className="space-y-1 text-sm"><label htmlFor="editorial-description">{t('editor_summary')}</label><textarea id="editorial-description" className={input} rows={3} dir="auto" value={draft.description} disabled={!editable} onChange={e=>change('description',e.target.value)}/></div>
        {!invalid&&<>
          <div className="space-y-1 text-sm">
            <label htmlFor="editorial-byline">{t('editor_byline')}</label>
            <input id="editorial-byline" className={input} autoComplete="off" dir="auto" disabled={!editable} value={attrs.byline??''} onChange={e=>changeAttribute('byline',e.target.value)}/>
          </div>
          {(featured||ctx.can_select_media&&editable)&&<div className="space-y-2 text-sm">
            <h3>{t('editor_featured')}</h3>
            {featured&&<figure className="space-y-1">
              {(ctx.can_select_media||confirmed)&&<img className="max-h-40 max-w-full rounded object-contain" alt={featured.alt} src={action(ctx,ctx.can_select_media?'media-image':'revision-image',{media:featured.mediaId,source:featured.sourceRevision,...(ctx.can_select_media?{}:{content:draft.content_id,revision:confirmed})})}/>}
              <figcaption dir="auto" className="admin-muted break-words">{featured.alt}</figcaption>
            </figure>}
            <div className="flex flex-wrap gap-2">
              {editable&&ctx.can_select_media&&<button type="button" className={secondary} aria-haspopup="dialog" onClick={()=>{setPickerTarget('featured');setPicker(true)}}>{t(featured?'editor_change_featured':'editor_choose_featured')}</button>}
              {editable&&featured&&<button type="button" className="admin-text-link" onClick={()=>changeAttribute('featuredImage',undefined)}>{t('editor_remove_featured')}</button>}
            </div>
          </div>}
          <SeoDetails ctx={ctx} t={t} draft={draft} revision={confirmed} editable={editable} change={changeSeo}
            chooseImage={()=>{setPickerTarget('social');setPicker(true)}}/>
          {draft.kind==='page'&&(templates.length>0||!!attrs.pageTemplate)&&<div className="space-y-1 text-sm">
            <label htmlFor="editorial-template">{t('editor_template')}</label>
            <select id="editorial-template" className={input} value={attrs.pageTemplate??''} disabled={!editable} onChange={e=>changeAttribute('pageTemplate',e.target.value)}>
              <option value="">{t('editor_default_template')}</option>
              {unavailable&&<option value={attrs.pageTemplate}>{attrs.pageTemplate}</option>}
              {templates.map(([key,label])=><option key={key} value={key}>{label}</option>)}
            </select>
            {unavailable&&editable&&<p className="admin-muted">{t('editor_template_missing')}</p>}
          </div>}
        </>}
        {draft.kind==='post'&&ctx.can_read&&<PostTerms ctx={ctx} t={t} locale={p.locale} editable={editable}
          value={draft.terms??[]} change={terms=>change('terms',terms)}/>}
        <LanguageField locale={p.locale} t={t} value={draft.language} disabled={!editable} change={value=>change('language',value)}/>
        <div className="space-y-1 text-sm"><label htmlFor="editorial-content-direction">{t('content_direction')}</label><select id="editorial-content-direction" className={input} value={draft.direction} disabled={!editable} onChange={e=>change('direction',e.target.value as Draft['direction'])}><option value="auto">{t('direction_auto')}</option><option value="ltr">{t('settings_ltr')}</option><option value="rtl">{t('settings_rtl')}</option></select></div>
        {ctx.can_read&&!invalid&&!trashed&&<Suspense fallback={null}><EditorTools ctx={ctx} t={t} draft={draft} clean={dirty?null:confirmed} editable={editable} replace={replaceDocument}/></Suspense>}
        {confirmed&&<details className="admin-advanced space-y-3" open={locked||undefined}><summary className="cursor-pointer font-semibold">{t('editor_advanced')}</summary>
          <p className="admin-muted break-all text-xs">{t('saved_revision')} · <bdi>{confirmed}</bdi></p>
          {ctx.can_read&&<section className="space-y-2"><h2 className="text-sm font-semibold">{t('editing_lock')}</h2><p className="text-sm">{t(!currentObservation?'editor_observation_unknown':lock?(locked?'document_locked':'own_lock'):'document_unlocked')}</p>{lock&&<p className="break-all text-xs"><bdi>{lock.actor_key}</bdi> · <bdi>{lock.acquired_at}</bdi></p>}<div className="flex flex-wrap gap-2">{!newerHead&&<button type="button" className={secondary} disabled={busy||!!pending||publishing} onClick={()=>void inspectCurrent()}>{t('compare_current')}</button>}{ctx.can_edit&&(!lock||!locked||ctx.can_publish)&&<button type="button" className={secondary} disabled={busy||!!pending||publishing} onClick={()=>{if(!locked||window.confirm(t('recover_lock_confirm')))void changeLock(!lock)}}>{t(lock?'unlock_document':'lock_document')}</button>}</div></section>}
          {ctx.can_publish&&!trashed&&!invalid&&<section className="space-y-2 border-t border-slate-200 pt-3"><h2 className="text-sm font-semibold">{t('publication')}</h2><Intent p={p} t={t} content={draft.content_id} revision={confirmed} changed={acceptObservation} disabled={busy||!!pending||publishing}/></section>}
        </details>}
        {history&&<details className="admin-history"><summary className="cursor-pointer font-semibold">{t('history')}</summary><div className="space-y-2"><div className="divide-y divide-slate-200">{history.items.map(row=><div key={row.id} className="flex flex-wrap items-center justify-between gap-2 py-3"><div className="min-w-0"><p dir="auto" className="break-words text-sm font-medium">{row.title}</p><time dateTime={row.created_at} className="admin-muted text-xs">{formattedDate(row.created_at,p.locale)}</time><details><summary className="cursor-pointer text-xs">{t('details')}</summary><p className="break-all text-xs admin-muted"><bdi>{row.id}</bdi> · <bdi>{row.actor_key}</bdi></p></details></div><Link className={secondary} href={address(ctx,{view:p.screen,...filters,content:draft.content_id,revision:row.id})}>{t('open_revision')}</Link></div>)}</div>{history.next&&<button className={secondary} disabled={busy||!!pending||publishing} onClick={()=>void refreshHistory(history.next!)}>{t('next_page')}</button>}</div></details>}
      </details>
    </div>

  </div>
}
function ContentList({p,t}:RequestProps){
  const [calendar,showCalendar]=useState(false)
  // The site-wide calendar can change while every filtered list row stays identical.
  const [scheduleVersion,refreshCalendar]=useState(0)
  const ctx=p.editorial_context!,rows=p.content_rows
  const params=new URL(usePage().url,window.location.origin).searchParams
  const filters=contentFilters(params,p.screen)
  const {search='',status='',block_id:blockId,term_id:termId}=filters
  const bulk=useContentBulk(ctx,p.screen,rows?.items??[],t,filters,p.post_schedules)
  const timer=useRef<number|undefined>(undefined)
  const searchInput=useRef<HTMLInputElement>(null)
  const statusInput=useRef<HTMLSelectElement>(null)
  useEffect(()=>{
    // Restore filters on history navigation without overwriting newer typing.
    if(searchInput.current&&document.activeElement!==searchInput.current)searchInput.current.value=search
    if(statusInput.current)statusInput.current.value=status
  },[search,status])
  useEffect(()=>router.on('start',()=>window.clearTimeout(timer.current)),[])
  useEffect(()=>()=>window.clearTimeout(timer.current),[])
  function queueSearch(form:HTMLFormElement){
    window.clearTimeout(timer.current)
    timer.current=window.setTimeout(()=>applyFilters(form,true),350)
  }
  function applyFilters(form:HTMLFormElement,typing=false){
    window.clearTimeout(timer.current)
    const values=new FormData(form)
    const term=String(values.get('search')||'').trim()
    const state=String(values.get('status')||'')
    router.visit(address(ctx,{view:p.screen,search:term||null,status:state||null,term_id:termId,block_id:blockId}),{preserveState:true,preserveScroll:true,replace:typing})
  }
  return <section className="admin-card">
    <PageActions>
      {p.screen==='posts'&&ctx.can_publish&&ctx.can_read&&<button className={secondary} type="button" aria-expanded={calendar} onClick={()=>showCalendar(!calendar)}>{t('cal_view')}</button>}
      {p.screen==='posts'&&ctx.can_publish&&<PostSchedule ctx={ctx} t={t} openErrors={params.get('schedules')==='attention'} filters={filters} onChanged={()=>refreshCalendar(v=>v+1)}/>}
      {ctx.can_edit&&<Link className={primary} href={address(ctx,{view:p.screen,...filters,new:'1'})}><Plus size={17} aria-hidden="true"/>{t(contentForView(p.screen).create)}</Link>}</PageActions>
    {calendar&&p.screen==='posts'&&ctx.can_publish&&ctx.can_read&&<Suspense fallback={null}><ScheduleCalendar ctx={ctx} t={t} locale={p.locale} filters={filters} scheduleVersion={scheduleVersion}/></Suspense>}
    {ctx.can_read&&<form role="search" className="admin-filter" onSubmit={event=>{event.preventDefault();applyFilters(event.currentTarget)}}>
      <input ref={searchInput} type="search" dir={search?'auto':undefined} onCompositionStart={()=>window.clearTimeout(timer.current)}
        onCompositionEnd={event=>queueSearch(event.currentTarget.form!)}
        onChange={event=>{
          if(!(event.nativeEvent as InputEvent).isComposing)queueSearch(event.currentTarget.form!)
        }} className={input} name="search" defaultValue={search} aria-label={t('filter_page')} placeholder={t('filter_page')}/>
      <select ref={statusInput} className={input} name="status" defaultValue={status} aria-label={t('status')} onChange={event=>applyFilters(event.currentTarget.form!)}>
        <option value="">{t('all_statuses')}</option>
        <option value="published">{t('published')}</option>
        <option value="draft">{t('draft')}</option>
        <option value="pending">{t('pending_changes')}</option>
        <option value="trash">{t('content_trash')}</option>
      </select>
      <button className="sr-only focus:not-sr-only">{t('content_find')}</button>
      {blockId&&<Link className="admin-text-link" href={address(ctx,{view:p.screen})}>{t('reuse_reset')}</Link>}
      {termId&&<div className="admin-actions text-sm">
        <AssignmentSummary ctx={ctx} t={t} value={[{term_id:termId,is_primary:false}]}/>
        <Link className="admin-text-link" href={address(ctx,{view:p.screen,search:search||null,status:status||null})}>{t('tax_unfilter')}</Link>
      </div>}
      {(search||status||termId)&&<Link className="admin-text-link" href={address(ctx,{view:p.screen})}>{t('content_clear')}</Link>}
    </form>}
    {bulk.toolbar}
    {!ctx.can_read?<Empty>{t('draft_only_help')}</Empty>:rows?.items.length===0?<Empty>{search||status||termId?t('no_page_matches'):<><strong>{t('no_content')}</strong>{ctx.can_edit&&<><span>{t(contentForView(p.screen).first)}</span><Link className={primary} href={address(ctx,{view:p.screen,...filters,new:'1'})}><Plus size={17} aria-hidden="true"/>{t(contentForView(p.screen).create)}<span className="sr-only"> · {t(contentForView(p.screen).first)}</span></Link></>}</>}</Empty>:<div className="admin-table-wrap"><table className="admin-table admin-content-table">
      <thead><tr><th scope="col">{bulk.selectAll}{t('title')}</th><th scope="col">{t('status')}</th><th scope="col">{t('overview_modified')}</th><th scope="col"><span className="sr-only">{t('content_actions')}</span></th></tr></thead>
      <tbody>{rows?.items.map(row=><tr key={row.id}>
        <td>{bulk.checkbox(row)}<Link className="admin-row-link font-semibold" href={address(ctx,{view:p.screen,...filters,content:row.id})}><bdi>{row.title}</bdi></Link><p className="admin-muted text-xs break-all mt-1" dir="ltr">{displayRoute(row.route)}</p>
          {isCopyRoute(row.route,row.id)&&<Status tone="neutral">{t('daily_editor_copy')}</Status>}
        </td>
        <td><ContentStatuses value={row} t={t}/>
          <ScheduledRevision item={p.post_schedules?.[row.id]} head={row.head_revision} t={t}/>
        </td>
        <td className="admin-muted"><Updated value={row.modified_at} locale={p.locale}/></td>
        <td><div className="admin-actions admin-post-actions">
          <Link className="admin-button admin-ghost" href={address(ctx,{view:p.screen,...filters,content:row.id})}>
            {ctx.can_edit&&!row.trashed?<Pencil size={16} aria-hidden="true"/>:<Eye size={16} aria-hidden="true"/>}{t(ctx.can_edit&&!row.trashed?'edit_content':'view_content')}<bdi className="sr-only">{row.title}</bdi>
          </Link>
          <a className="admin-button admin-ghost" target="_blank" rel="noopener" href={action(ctx,'content-preview',{content:row.id,revision:row.head_revision})} title={t('preview_saved')}>
            <Eye size={16} aria-hidden="true"/>{t('daily_preview_saved')}<bdi className="sr-only">{row.title}</bdi>
          </a>
        </div></td>
      </tr>)}</tbody>
    </table></div>}
    {rows?.next&&<div className="admin-card-pad"><More p={p} t={t} next={rows.next} extra={filters}/></div>}
  </section>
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
export function IdentityPreview({image,ctx}:{image:IdentityImage;ctx:Workspace}){
  return <div className="space-y-1">
    {ctx.can_media&&<img className="max-h-16 max-w-full object-contain" loading="lazy" alt="" src={action(ctx,'media-image',{media:image.mediaId,source:image.sourceRevision})}/>}
    <p className="admin-muted break-all text-xs"><bdi>{image.mediaId}</bdi> / <bdi>{image.sourceRevision}</bdi></p>
  </div>
}
export function SettingsChanges({before,after,t,ctx}:{before:PublicSettingsValue;after:PublicSettingsValue;t:T;ctx:Workspace}){
  const images=identitySlots.filter(key=>before[key]?.mediaId!==after[key]?.mediaId||before[key]?.sourceRevision!==after[key]?.sourceRevision)
  const fields=['title','description','language','direction','category_prefix','tag_prefix','not_found_title','not_found_message'] as const
  const changes=fields.filter(key=>before[key]!==after[key])
  const discovery=discoveryKeys.filter(key=>before.discovery[key]!==after.discovery[key])
  const redirectsChanged=JSON.stringify(before.redirects)!==JSON.stringify(after.redirects)
  const countsChanged=before.record_missing!==after.record_missing
  const navChanged=JSON.stringify(before.navigation)!==JSON.stringify(after.navigation)
  return <div className="space-y-2 text-sm">
    {changes.map(key=><div key={key}><p className="font-medium">{t('public_'+key)}</p><div className="grid gap-2 sm:grid-cols-2"><p dir="auto" className="break-words rounded bg-slate-50 p-2">{before[key]||'—'}</p><p dir="auto" className="break-words rounded bg-slate-50 p-2">{after[key]||'—'}</p></div></div>)}
    {navChanged&&<div><p className="font-medium">{t('public_navigation')}</p><div className="grid gap-2 sm:grid-cols-2">{[before.navigation,after.navigation].map((menus,i)=><MenuList key={i} menus={menus} t={t}/>)}</div></div>}
    {images.map(key=><div key={key}>
      <p className="font-medium">{t('public_'+key)}</p>
      <div className="grid gap-2 sm:grid-cols-2">{[before[key],after[key]].map((image,i)=>
        <div key={i} className="min-w-0 rounded bg-slate-50 p-2">{image?<IdentityPreview image={image} ctx={ctx}/>:t('none')}</div>)}</div>
    </div>)}
    {redirectsChanged&&<div><p className="font-medium">{t('public_redirects')}</p><div className="grid gap-2 sm:grid-cols-2">{[before.redirects,after.redirects].map((items,i)=><RedirectList key={i} items={items??[]} t={t}/>)}</div></div>}
    {countsChanged&&<p>{t('public_record_missing')} · {t(before.record_missing?'diagnostics_enabled':'disabled')} → {t(after.record_missing?'diagnostics_enabled':'disabled')}</p>}
    {discovery.map(key=><p key={key}>{t('discovery_'+key)} · {t(before.discovery[key]?'preference_opt_out':'preference_unrestricted')} → {t(after.discovery[key]?'preference_opt_out':'preference_unrestricted')}</p>)}
    {!images.length&&!changes.length&&!discovery.length&&!navChanged&&!redirectsChanged&&!countsChanged&&<p>{t('comparison_same')}</p>}
  </div>
}
type SettingsSave={revision_id:string;expected_head:string|null;settings:PublicSettingsValue}
type SettingsProps=RequestProps&{sessions?:ReactNode;connections?:ReactNode}
function PublicSettings({p,t,sessions,connections}:SettingsProps){
  const ctx=p.editorial_context!,alive=useAlive(),initial=p.public_settings!
  const memory=useHistoryWorkspace<{draft:PublicSettingsValue;pending:SettingsSave|null;group:string;view:PublicSettingsView;upload:PickerUpload|null;unsent:UploadDraft|null;target:IdentitySlot}>(
    JSON.stringify(['achrix.settings',ctx.site,ctx.actor_key,new URL(usePage().url,window.location.origin).searchParams.get('revision')]))
  const restored=memory.restored
  const [target,setTarget]=useState<IdentitySlot>(restored?.target??'logo')
  const [upload,setUpload]=useState<PickerUpload|null>(ctx.can_media?restored?.upload??null:null)
  const [unsent,setUnsent]=useState<UploadDraft|null>(ctx.can_media?restored?.unsent??null:null)
  const [picker,setPicker]=useState(!!unsent)
  const showDiscovery=new URL(usePage().url,window.location.origin).searchParams.get('group')==='discovery'
  const groups=['general','navigation','discovery','images',...(sessions?['sessions']:[]),...(connections?['connections']:[])]
  const [group,setGroup]=useState(restored&&groups.includes(restored.group)?restored.group:(showDiscovery?'discovery':'general'))
  const [view,setView]=useState(restored?.view.selected_revision===initial.selected_revision?initial:restored?.view||initial),[draft,setDraft]=useState(restored?.draft||initial.settings),[pending,setPending]=useState<SettingsSave|null>(restored?.pending||null),[busy,setBusy]=useState(false),[message,setMessage]=useState(''),[conflict,setConflict]=useState<PublicSettingsView|null>(restored&&!restored.pending&&restored.view.head_revision!==initial.head_revision?initial:null)
  const dirty=JSON.stringify(draft)!==JSON.stringify(view.settings)
  const historical=view.selected_revision!==view.head_revision
  const editable=!historical&&!busy&&!pending&&!conflict
  const retained=dirty||!!pending||!!upload||!!unsent
  memory.latest.current=retained?{draft,pending,group,view,upload,unsent,target}:undefined
  const preservedPosts=sessions?[p.navigation.save_settings]:[]
  if(connections){
    const url=new URL(p.navigation.save_settings,window.location.href)
    url.searchParams.set('action','connections')
    preservedPosts.push(url.href)
  }
  useLeaveGuard(retained,t,()=>{memory.discard.current=true},preservedPosts)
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
    }catch(error){
      if(!alive.current)return
      if(known(error)&&!retrying&&!confirmed){
        setPending(null)
        const diagnostic=error instanceof RequestFailure?error.diagnostic:undefined
        if(diagnostic==='invalid_public_redirect'||diagnostic==='invalid_navigation_link'){
          setGroup(diagnostic==='invalid_navigation_link'?'navigation':'discovery')
          setMessage(diagnostic)
        }else setMessage('public_settings_rejected')
      }else setMessage(failureMessage(error,'public_settings_uncertain'))
    }finally{if(alive.current)setBusy(false)}
  }
  async function select(revision:string|null){
    const location=window.location.href
    const current=()=>alive.current&&window.location.href===location
    setBusy(true);setMessage('')
    try{const review=await request<Review>(action(ctx,'publication-review'),ctx)
      if(!current())return
      await request(action(ctx,'public-settings-select'),ctx,{revision_id:revision,expected_intent:review.intent_version,expected_generation:review.active_generation},current)
      if(!current())return
      const next=await fetchView(view.selected_revision);if(alive.current){setView(next);setDraft(next.settings);setMessage('publication_intent_saved')}
    }catch(error){if(alive.current)setMessage(failureMessage(error,'publication_review_required'))}finally{if(alive.current)setBusy(false)}
  }
  const blocked=busy||!!pending
  function setField<K extends keyof PublicSettingsValue>(key:K,value:PublicSettingsValue[K]){setDraft(old=>({...old,[key]:value}))}
  const selected=view.selected_revision===view.intended_revision
  const recorded=view.selected_revision===view.active_revision
  return <div className="admin-card admin-settings">
    <div role="group" aria-label={t('settings')} className="admin-card-head admin-settings-groups">
      {groups.map(name=>
        <button key={name} type="button" className="admin-button" aria-pressed={name===group}
          onClick={()=>setGroup(name)}>{t('settings_'+name)}</button>)}
    </div>
    <div hidden={group!=='sessions'&&group!=='connections'}>
      {(dirty||pending||conflict)&&<p className="admin-notice admin-notice-warning mx-4 mt-4">
        {t('public_settings')} · {t(pending?(busy?'saving':'public_settings_uncertain'):conflict?'compare_current':'unsaved')}
      </p>}
      <div hidden={group!=='sessions'}>{sessions}</div>
      <div hidden={group!=='connections'}>{connections}</div>
    </div>
    <div hidden={group!=='images'}><ImageSettings active={group==='images'} ctx={ctx} t={t}/></div>
    <section hidden={group==='sessions'||group==='images'||group==='connections'} className="admin-card-pad space-y-4">
      <div className="admin-editor-actions">
        <h2 className="text-lg font-semibold">{t('public_settings')}</h2>
        <div className="flex flex-wrap gap-2">
          {dirty&&<Status tone="warning">{t('unsaved')}</Status>}
          {view.selected_revision?<>
            <Status tone={selected?'success':'neutral'}>{t(selected?'settings_intended':'settings_not_selected')}</Status>
            <Status tone={recorded?'success':'neutral'}>{t(recorded?'settings_active':'settings_inactive')}</Status>
          </>:<Status>{t('settings_builtin')}</Status>}
        </div>
      </div>
      <p className="admin-notice admin-notice-info">{t('public_settings_help')}</p>
      {historical&&<p className="admin-notice admin-notice-warning">{t('historical_revision')}</p>}
      <form className="space-y-4" noValidate onSubmit={event=>{
        event.preventDefault()
        if(!editable||!dirty)return
        // All groups save one revision. Reveal the first invalid native
        // control before asking the browser to focus and explain it.
        const invalid=event.currentTarget.querySelector<HTMLInputElement|HTMLTextAreaElement|HTMLSelectElement>('input:invalid,textarea:invalid,select:invalid')
        if(invalid){
          setGroup(invalid.closest('[data-navigation]')?'navigation':invalid.closest('[data-discovery]')?'discovery':'general')
          requestAnimationFrame(()=>invalid.reportValidity())
          return
        }
        void save({revision_id:crypto.randomUUID(),expected_head:view.head_revision,settings:draft})
      }}>
        <fieldset disabled={!editable} className="min-w-0">
          <div hidden={group!=='general'} className="admin-settings-general">
            <label className="block space-y-1 text-sm">{t('public_title')}<input className={input} dir="auto" value={draft.title} onChange={e=>setField('title',e.target.value)}/></label>
            {identitySlots.map(key=><fieldset key={key} className="min-w-0 space-y-2 rounded-lg border border-slate-200 p-3 text-sm">
              <legend className="font-medium">{t('public_'+key)}</legend>
              {draft[key]&&<IdentityPreview image={draft[key]} ctx={ctx}/>}
              <div className="flex flex-wrap gap-2">
                {ctx.can_media&&<button type="button" aria-haspopup="dialog" className={secondary} onClick={()=>{setTarget(key);setPicker(true)}}>{t('public_choose_'+key)}</button>}
                {draft[key]&&<button type="button" className={secondary} onClick={()=>setField(key,null)}>{t('remove')}</button>}
              </div>
            </fieldset>)}
            <label className="block space-y-1 text-sm">{t('public_description')}<textarea className={input} dir="auto" rows={3} value={draft.description} onChange={e=>setField('description',e.target.value)}/></label>
            <label>{t('public_category_prefix')}<input className={input} dir="ltr" value={draft.category_prefix} onChange={e=>setField('category_prefix',routeInput(e.target.value))}/></label>
            <label>{t('public_tag_prefix')}<input className={input} dir="ltr" value={draft.tag_prefix} onChange={e=>setField('tag_prefix',routeInput(e.target.value))}/></label>
            <LanguageField site locale={p.locale} t={t} value={draft.language} disabled={!editable} change={value=>setField('language',value)}/>
            <label className="block space-y-1 text-sm">{t('public_direction')}<select className={input} value={draft.direction} onChange={e=>setField('direction',e.target.value as PublicSettingsValue['direction'])}><option value="ltr">{t('settings_ltr')}</option><option value="rtl">{t('settings_rtl')}</option><option value="auto">{t('direction_auto')}</option></select></label>
          </div>
          <fieldset data-navigation hidden={group!=='navigation'} className="min-w-0 space-y-3">
            <legend className="font-medium">{t('public_navigation')}</legend>
            <MenuEditor menus={draft.navigation} change={menus=>setField('navigation',menus)} t={t}/>
          </fieldset>
          <fieldset data-discovery hidden={group!=='discovery'} className="min-w-0 space-y-2">
            <legend className="font-medium">{t('discovery_settings')}</legend>
            <p className="admin-muted text-sm">{t('discovery_help')}</p>
            {['directives','crawlers'].map(scope=><fieldset key={scope} className="min-w-0">
              <legend className="py-2 text-sm font-semibold">{t('settings_'+scope)}</legend>
              {discoveryKeys.filter(key=>(key==='noindex'||key==='nosnippet')===(scope==='directives')).map(key=>
                <label key={key} className="flex items-start gap-3 border-t border-slate-100 py-3 text-sm">
                  <input className="mt-0.5 size-4 shrink-0 accent-[var(--admin-brand)]" type="checkbox" checked={draft.discovery[key]} onChange={e=>setField('discovery',{...draft.discovery,[key]:e.target.checked})}/>
                  <span>{t('discovery_'+key)}</span>
                </label>)}
            </fieldset>)}
            <RoutingFields draft={draft} setField={(key,value)=>setDraft(old=>({...old,[key]:value}))} t={t}/>
          </fieldset>
        </fieldset>
        {!pending&&!conflict&&<p className="admin-muted text-sm" role="status">{t(dirty?'daily_save':!selected?'daily_select':!recorded?'daily_review':view.selected_revision?'daily_live':'daily_builtin')}</p>}
        <div className="admin-actions">
          {!historical&&<button className={primary} disabled={!editable||!dirty}><Check size={16} aria-hidden="true"/>{t('save_public_settings')}</button>}
          <button type="button" className={secondary} disabled={blocked||dirty||!!conflict||selected} onClick={()=>void select(view.selected_revision)}>{t('select_revision')}</button>
          <Link className={secondary} href={address(ctx,{view:'publication'})}>{t('review_publication')}</Link>
        </div>
      </form>
      {ctx.can_media&&editable&&picker&&<MediaPicker ctx={ctx} t={t} locale={p.locale} decorative
        pending={upload} retain={setUpload} unsent={unsent} stage={setUnsent} close={()=>setPicker(false)}
        onSelect={item=>{setField(target,{mediaId:item.media_id,sourceRevision:item.source_id});setPicker(false)}}/>}
      {ctx.can_media&&!picker&&(upload||unsent)&&<button type="button" className={secondary} disabled={!editable} onClick={()=>setPicker(true)}>{t('media_resume_upload')} · {t('public_'+target)}</button>}
      {busy&&<p role="status" className="admin-muted text-sm">{t(pending?'saving':'loading_editorial')}</p>}
      {pending&&!busy&&<button className={secondary} onClick={()=>void save(pending)}>{t('retry_exact')}</button>}
      {conflict&&<div className="admin-notice admin-notice-warning space-y-2"><h3 className="font-medium">{t('compare_current')}</h3><SettingsChanges ctx={ctx} before={draft} after={conflict.settings} t={t}/><div className="flex flex-wrap gap-2"><button className={secondary} onClick={()=>{if(window.confirm(t('use_current_confirm'))){setView(conflict);setDraft(conflict.settings);setConflict(null)}}}>{t('use_current')}</button><button className={secondary} onClick={()=>{if(window.confirm(t('reconcile_confirm'))){setView(conflict);setConflict(null)}}}>{t('reconcile_manually')}</button></div></div>}
      <Feedback message={message} t={t}/>
      <div hidden={group!=='discovery'} className="space-y-2"><h3 className="font-semibold">{t('robots_saved_scope')}</h3><RobotsSummary value={view.draft_robots} t={t}/><details><summary>{t('robots_active_scope')}</summary><RobotsSummary value={view.active_robots} t={t}/></details></div>
      <div className="flex flex-wrap gap-2"><button className={secondary} disabled={blocked||dirty||!!conflict||view.intended_revision===null} onClick={()=>void select(null)}>{t('settings_select_builtin')}</button></div>
      <details className="text-sm">
        <summary className="cursor-pointer font-semibold">{t('details')}</summary>
        <dl className="mt-2 grid gap-2 rounded-lg bg-slate-50 p-3">
          {([['saved_revision',view.selected_revision],['settings_intended',view.intended_revision],['settings_active',view.active_revision]] as const).map(([label,id])=>
            <div key={label} className="flex flex-wrap justify-between gap-2"><dt className="admin-muted">{t(label)}</dt><dd className="break-all"><bdi>{id||t('settings_builtin')}</bdi></dd></div>)}
        </dl>
      </details>
      <details className="space-y-2 text-sm">
        <summary className="cursor-pointer font-semibold">{t('history')}</summary>
        {historical&&<button className={secondary} disabled={blocked} onClick={()=>void open()}>{t('use_current')}</button>}
        {view.history.items.map(row=><div key={row.id} className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-200 py-2">
          <p className="min-w-0 break-all"><time dateTime={row.created_at}>{formattedDate(row.created_at,p.locale)}</time><br/><span className="admin-muted text-xs"><bdi>{row.id}</bdi> · <bdi>{row.actor_key}</bdi></span></p>
          <button className={secondary} disabled={blocked||view.selected_revision===row.id} onClick={()=>void open(row.id)}>{t('open_revision')}</button>
        </div>)}
        {view.history.next&&<button className={secondary} disabled={blocked} onClick={()=>void open(view.selected_revision,view.history.next!)}>{t('next_page')}</button>}
      </details>
    </section>
  </div>
}
function Publication({p,t}:RequestProps){
  const [confirming,setConfirming]=useState<Review|null>(null)
  const {ctx,review,pending,busy,message,focus,focusRevision,afterCursor,refresh,apply,fresh}=usePublicationRecovery(p,t)
  const selected=review.focused_content
  const focusMatches=!!focusRevision&&selected?.intended_revision===focusRevision
  const focusActive=!!focusRevision&&selected?.active_revision===focusRevision
  const dependencyChanges=review.theme_pending||review.settings_pending||review.renderer_pending||review.origin_pending
  const single=review.pending_count===1&&review.pending.items.length===1&&!review.pending.next&&!afterCursor&&!dependencyChanges&&!review.prepared_operation&&review.pending.items[0].intended_revision!==null&&(!focus||focusMatches&&review.pending.items[0].content_id===focus)?review.pending.items[0]:null
  const applyLabel=single?(single.active_revision?'editor_update_now':'editor_publish_now'):'editor_publish_all'
  const first=review.generation_status==='unpublished'
  const scope=publicationScope(review,t)
  const affected=review.affected_articles!=null&&review.affected_articles>0?t('publication_affected_count',{count:review.affected_articles}):''
  const applyConfirmation=single?t(single.active_revision?'editor_confirm_update':'editor_confirm_publish',{title:single.title||displayRoute(single.proposed_route||'')}):review.pending_count?t('editor_confirm_all',{count:review.pending_count}):t('daily_confirm_site')
  if(!fresh)return <section className={panel+' space-y-3'}>
    <p role="status">{t(busy?'editor_observation_refreshing':'editor_observation_unknown')}</p>
    <Feedback message={message} t={t}/>
    <div className="flex flex-wrap gap-2"><button className={secondary} disabled={busy} onClick={()=>void refresh(undefined,false,true)}>{t('refresh_review')}</button>
      {pending&&<button className={primary} disabled={busy} onClick={()=>void apply(pending)}>{t('retry_exact')}</button>}
    </div>
  </section>
  return <div className="admin-publication">
    <PageActions><button className={secondary} disabled={busy} onClick={()=>void refresh()}><RefreshCw size={17} aria-hidden="true"/>{t('refresh_review')}</button></PageActions>
    <div className="min-w-0 space-y-4">
    <section className="admin-card admin-changes">
      <h2 className="admin-card-head">{t('editor_selected_changes')}</h2>
      <div className="admin-card-pad space-y-4">
        {!review.serving_configured&&<p role="alert" className="text-sm">{t('serving_not_configured')}</p>}
        {review.generation_status==='unknown'&&<p role="alert" className="text-sm">{t('publication_uncertain')}</p>}
        {review.prepared_operation&&<div className="admin-notice admin-notice-warning"><p>{t('overview_publication_recovery')}</p><details><summary className="cursor-pointer text-xs">{t('details')}</summary><p className="break-all text-xs"><bdi>{review.prepared_operation}</bdi></p></details></div>}
        {scope&&<p className="font-medium">{scope}</p>}
        {affected&&<p className="admin-muted text-sm">{affected}</p>}
        {(review.settings_pending||review.menu_checks?.some(m=>m.status==='pending'||m.status==='withdrawing'))&&review.proposed_settings?.navigation&&<MenuChecks checks={review.menu_checks} menus={review.proposed_settings.navigation} t={t}/>}
        {review.pending.items.length===0?(!scope&&<Empty>{t('overview_no_pending')}</Empty>):<div className="divide-y divide-slate-200">
          {review.pending.items.map(item=><div key={item.content_id} className="space-y-2 py-3">
            <div className="flex flex-wrap items-center justify-between gap-2"><p className="font-medium" dir="auto">{item.title||item.active_route||t('withdraw_pending')}</p><Status tone="warning">{t(!item.intended_revision?'withdraw_pending':item.active_revision?'overview_pending_update':'publication_pending')}</Status></div>
            <div className="grid gap-2 sm:grid-cols-2">
              <div className="min-w-0"><p className="admin-muted text-xs">{t('editor_current_public_address')}</p><p className="break-all text-sm" dir="ltr">{item.active_route?displayRoute(review.confirmed_public_address?new URL(review.confirmed_public_address).origin+item.active_route:item.active_route):'—'}</p></div>
              <div className="min-w-0"><p className="admin-muted text-xs">{t('editor_proposed_public_address')}</p><p className="break-all text-sm" dir="ltr">{item.proposed_route?displayRoute(publicUrl(review.public_address,item.proposed_route)):'—'}</p></div>
            </div>
            {ctx.can_read&&item.intended_revision&&<a target="_blank" rel="noopener" className="admin-text-link text-sm" href={action(ctx,'content-preview',{content:item.content_id,revision:item.intended_revision})}>{t('preview_saved')}</a>}
            <details><summary className="cursor-pointer text-xs">{t('details')}</summary><p className="break-all text-xs admin-muted"><bdi>{item.active_revision||'—'}</bdi> → <bdi>{item.intended_revision||'—'}</bdi></p></details>
          </div>)}
        </div>}
        {(afterCursor||review.pending.next)&&<div className="flex flex-wrap items-center gap-2"><p className="admin-muted text-sm">{t('editor_review_page_count',{shown:review.pending.items.length,total:review.pending_count})}</p>{afterCursor&&<button className={secondary} disabled={busy||!!pending} onClick={()=>void refresh()}>{t('editor_first_page')}</button>}{review.pending.next&&<button className={secondary} disabled={busy||!!pending} onClick={()=>void refresh(review.pending.next!)}>{t('next_page')}</button>}</div>}
      </div>
    </section>
    {dependencyChanges&&<section className="admin-card admin-dependencies">
      <h2 className="admin-card-head">{t('settings_publication_changes')}</h2>
      <div className="admin-card-pad space-y-3">{review.settings_pending&&<><details><summary className="cursor-pointer text-xs">{t('saved_revision')}</summary><p className="break-all text-xs"><bdi>{review.active_settings||t('settings_builtin')}</bdi> → <bdi>{review.intended_settings||t('settings_builtin')}</bdi></p></details><SettingsChanges ctx={ctx} before={review.previous_settings} after={review.proposed_settings} t={t}/></>}{review.theme_pending&&<div className="space-y-1 rounded border border-slate-200 p-3"><h3 className="text-sm font-medium">{t('theme_change')}</h3><p dir="auto">{review.active_theme?review.previous_theme_name:t('theme_builtin')} → {review.intended_theme?review.proposed_theme_name:t('theme_builtin')}</p><details><summary className="cursor-pointer text-xs">{t('saved_revision')}</summary><p dir="ltr" className="break-all text-xs">{review.active_theme||t('theme_builtin')} → {review.intended_theme||t('theme_builtin')}</p><p dir="ltr" className="break-all text-xs">{review.theme_digest}</p></details><div className="space-y-1 text-sm"><h4 className="font-medium">{t('theme_external')}</h4>{Object.entries(review.proposed_theme_resources).some(([,origins])=>origins.length)?<dl className="space-y-1">{Object.entries(review.proposed_theme_resources).filter(([,origins])=>origins.length).map(([kind,origins])=><div key={kind}><dt dir="ltr" className="font-mono text-xs">{kind}</dt>{origins.map(origin=><dd key={origin} dir="ltr" className="break-all font-mono text-xs">{origin}</dd>)}</div>)}</dl>:<p>{t('theme_no_external')}</p>}</div><Link className={secondary} href={address(ctx,{view:'themes',theme:review.intended_theme_id??'builtin',revision:review.intended_theme})}>{t(review.intended_theme?'theme_open_revision':'theme_builtin')}</Link></div>}{!first&&review.renderer_pending&&<p className="text-sm">{t('renderer_pending')}</p>}{!first&&review.origin_pending&&<p className="text-sm">{t('origin_pending')}</p>}<details className="text-sm"><summary className="cursor-pointer">robots.txt</summary><RobotsSummary value={review.robots} t={t}/></details></div>
    </section>}
    {ctx.can_taxonomy_publish&&<OtherPublication ctx={ctx} t={t} taxonomy revision={review}/>}
    <Diagnostics key={review.active_generation} ctx={ctx} generation={review.generation_status==='confirmed'?review.active_generation:null} t={t}/>
    </div>
    <section className="admin-card admin-publication-status">
      <h2 className="admin-card-head">{t('publication_status')}</h2>
      <div className="admin-card-pad space-y-4">
        <dl className="admin-facts">
          <div><dt>{t('current_site')}</dt><dd className="break-all" dir="ltr">{review.public_address}</dd></div>
          <div><dt>{t('pending_changes')}</dt><dd>{scope||t('overview_no_pending')}</dd></div>
          <div><dt>{t('overview_recorded_generation')}</dt><dd><Status tone={review.generation_status==='confirmed'?'success':review.generation_status==='unpublished'?'neutral':'warning'}>{t('overview_publication_'+review.generation_status)}</Status></dd></div>
          <div><dt>{t('overview_dependency_theme')}</dt><dd className="break-words"><bdi>{review.intended_theme?review.proposed_theme_name:t('theme_builtin')}</bdi> {review.theme_pending&&<Status tone="warning">{t('overview_pending_update')}</Status>}</dd></div>
        </dl>
        {review.generation_status==='unpublished'&&<p className="admin-notice admin-notice-info">{t('first_publication_help')}</p>}
        {review.generation_status==='confirmed'&&review.confirmed_public_address&&<a href={review.confirmed_public_address} className="admin-text-link" target="_blank" rel="noopener noreferrer">{t('nav_view_site')}</a>}
        {focus&&focusRevision&&<p className={'admin-notice '+(!focusMatches?'admin-notice-warning':'')} role="status">{t(focusMatches?(focusActive?'editor_focus_active':'editor_selected_pending'):'editor_focus_changed')}</p>}
        <details><summary className="cursor-pointer text-sm font-medium">{t('details')}</summary><p className="admin-muted mt-2 break-all text-xs">{t('overview_recorded_generation')} · <bdi>{review.active_generation||t('not_published')}</bdi></p></details>
        <Feedback message={message} t={t}/>
        <div className="space-y-3">
          <p className="admin-muted text-sm">{single?t('editor_apply_single_help'):t('editor_apply_all_help')}</p>
          <div className="admin-actions">
            {pending?<button className={primary} disabled={busy} onClick={()=>void apply(pending)}>{t('retry_exact')}</button>:<button className={primary} disabled={busy||!review.serving_configured||(!review.pending_count&&!dependencyChanges&&!!review.active_generation&&!review.prepared_operation)} onClick={()=>setConfirming(review)}>{t(applyLabel)}</button>}
          </div>
        </div>
      </div>
    </section>
    {confirming===review&&!busy&&!pending&&<ReviewDialog title={t(applyLabel)} close={()=>setConfirming(null)}>
      <p>{applyConfirmation}</p>
      {!single&&<p className="font-medium">{scope}</p>}
      {!single&&affected&&<p>{affected}</p>}
      <p dir="ltr" className="admin-muted break-all">{review.public_address}</p>
      <div className="admin-actions justify-end">
        <button type="button" autoFocus className={secondary} onClick={()=>setConfirming(null)}>{t('editor_cancel')}</button>
        <button type="button" className={primary} onClick={()=>{
          setConfirming(null)
          void apply(applyRequest(review))
        }}>{t(applyLabel)}</button>
      </div>
    </ReviewDialog>}
  </div>

}
export default function Editorial({p,t,sessions,connections}:SettingsProps){
  if(p.screen==='settings'&&p.public_settings)return <CurrentHistoryView t={t}><PublicSettings p={p} t={t} sessions={sessions} connections={connections}/></CurrentHistoryView>
  if(p.screen==='media')return <Suspense fallback={<p role="status">{t('loading_editorial')}</p>}><Media p={p} t={t}/></Suspense>
  if(p.screen==='publication'&&p.publication_review)return <Publication p={p} t={t}/>
  return p.open_revision||p.new_content_id?<Editor p={p} t={t}/>:<CurrentHistoryView t={t}><ContentList p={p} t={t}/></CurrentHistoryView>
}
