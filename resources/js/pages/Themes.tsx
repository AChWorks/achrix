// SPDX-License-Identifier: MPL-2.0
import {type ContentView, contentViews} from '../components/content-kinds'
import {Link,router,usePage} from '@inertiajs/react'
import {lazy,Suspense,useEffect,useLayoutEffect,useRef,useState} from 'react'
import {ArrowLeft,Download,Eye,FilePlus,RefreshCw,Save,Upload} from 'lucide-react'
import {Empty,ReviewDialog,Status,WorkspaceFeedback,primary,secondary,panel as sharedPanel,inputClass as input} from '../components/admin'
import {Appearance} from '../components/appearance'
import {TemplateSelector,templatePath,templateText,updateTemplate,type Template} from '../components/theme-templates'
import {ThemeLibrary,ThemeRevisionStatuses,slots,layouts,type Layout,type Slot,type Source,type Asset,type Revision,type Page,type ThemeView} from '../components/themes'
import {formattedDate} from '../components/content-state'
import type {Translate} from '../language'
import {action,address,request,known,failureMessage,RequestFailure,appendCursorRows,type Workspace} from '../workspace'
import {useAlive,useLeaveGuard} from '../components/admin-hooks'
import {useThemeHistoryWorkspace,useHistoryRestoration} from '../components/workspace-memory'
import type {Review} from './Editorial'

export type {ThemeView} from '../components/themes'
const Code=lazy(()=>import('./ThemeCode'))
const Diff=lazy(()=>import('./ThemeDiff'))
const panel=sharedPanel+' space-y-4'
type SaveRequest={theme_id:string;revision_id:string;draft:string}
type ImportRequest={file:File;theme:string;revision:string}
type Saved={status:'saved'|'replayed'|'head_conflict'|'operation_conflict';theme_id:string;revision_id:string}
type Preview={url:string;theme_revision:string|null;content_revision:string|null;expires_at:string}
type Content={id:string;title:string;head_revision:string;kind:string}
type Tab=Slot|'assets'|'settings'|'templates'
type Comparison=Revision & {settings_json:string}
function comparison(view:ThemeView):Comparison|null{
  return view.revision&&{...view.revision,settings_json:view.settings_json}
}
type Snapshot={
  view:ThemeView;draft:Source;settings:string;resources:string;themeId:string;selected:string|null;head:string|null;
  original:string;originalSettings:string;originalResources:string;editing:boolean;workspaceOpen:boolean;tab:Tab;template:Template;sample:Layout;
  pending:SaveRequest|null;importPending:ImportRequest|null;importOpen:boolean;importFile:File|null;assetFile:File|null;assetPath:string;
  message:string;diagnostic:string;conflict:ThemeView|null;compare:Comparison|null;
  external:boolean;
}
type PrivatePreviewSnapshot={privateContent:boolean;kind:ContentView;content:Content|null;contents:Page<Content>|null}
const pretty=(x:unknown)=>JSON.stringify(x,null,2)
function readMap(value:string){const obj:unknown=JSON.parse(value);if(!obj||typeof obj!=='object'||Array.isArray(obj))throw new Error('invalid');return obj as Record<string,unknown>}
function saveRequest(theme_id:string,expected_head:string|null,draft:Source,settings:string,resources:string):SaveRequest{
  const values=readMap(settings),origins=readMap(resources)
  if(Object.values(values).some(v=>!['string','boolean','number'].includes(typeof v)&&!(v&&typeof v==='object'&&'source' in v&&typeof v.source==='string')))throw new Error('invalid')
  if(Object.entries(origins).some(([k,v])=>!['script','style','image','font','connect','media','frame','form'].includes(k)||!Array.isArray(v)||v.some(o=>typeof o!=='string')))throw new Error('invalid')
  // Embed only the validated JSON object itself. Serializing its JS
  // Number values would round large integers before the first request.
  const revision_id=crypto.randomUUID()
  const ids=JSON.stringify({theme_id,revision_id,expected_head})
  const fields=JSON.stringify({...draft,settings:undefined,external_resources:origins})
  return {theme_id,revision_id,draft:ids.slice(0,-1)+',"source":'+fields.slice(0,-1)+',"settings":'+settings+'}}'}
}
function exactView(value:ThemeView,theme:string|null,revision?:string|null){
  if(theme!==null){
    if(value.revision?.theme_id!==theme||!value.head_revision||value.revision?.id!==(revision??value.head_revision))throw new Error('unexpected_theme_revision')
  }else if(value.revision||!value.builtin)throw new Error('unexpected_builtin_theme')
  return value
}
// Inventory and appearance are observations, not the workspace's reviewed
// head or editable source. Refreshing them must never silently rebase a save.
function observe(old:ThemeView,next:ThemeView):ThemeView{
  return {...old,themes:next.themes,active_generation:next.active_generation,active_revision:next.active_revision,
    active_theme_id:next.active_theme_id,active_theme_name:next.active_theme_name,
    intended_revision:next.intended_revision,intended_theme_id:next.intended_theme_id,intended_theme_name:next.intended_theme_name,
    preview_address:next.preview_address}
}

export default function Themes({p,t}:{p:{theme_view?:ThemeView;editorial_context?:Workspace;locale:string};t:Translate}){
  const ctx=p.editorial_context!,alive=useAlive(),initial=p.theme_view!,locale=p.locale
  const query=new URL(usePage().url,window.location.origin).searchParams
  const copying=query.get('new')==='1'
  const source=initial.revision?.source||initial.builtin!
  // Inertia owns the distinct destination entries. An exact acknowledged
  // save/import replaces the current entry, retaining its opaque memory key.
  const memory=useThemeHistoryWorkspace<Snapshot,PrivatePreviewSnapshot>(JSON.stringify(['achrix.themes',ctx.site,ctx.actor_key]))
  const restored=memory.restored,privateRestored=memory.preview.restored,restoration=useHistoryRestoration()
  const readAllowed=ctx.can_read&&memory.canRead
  const [view,setView]=useState(()=>restored?.view||(copying?{...initial,revision:null,builtin:null,head_revision:null,history:{items:[],next:null}}:initial))
  const [draft,setDraft]=useState<Source>(()=>restored?.draft||(copying?{...source,name:source.name+' — '+t('theme_copy')}:source))
  const [settings,setSettings]=useState(()=>restored?.settings??initial.settings_json),[resources,setResources]=useState(()=>restored?.resources??pretty(draft.external_resources))
  const [themeId,setThemeId]=useState(()=>restored?.themeId??(copying?crypto.randomUUID():initial.revision?.theme_id??''))
  const [selected,setSelected]=useState(restored?restored.selected:copying?null:initial.revision?.id||null),[head,setHead]=useState(restored?restored.head:copying?null:initial.head_revision)
  const [editorEpoch,setEditorEpoch]=useState(0)
  const [editing,setEditing]=useState(restored?.editing??(copying||!!initial.revision)),[workspaceOpen,setWorkspaceOpen]=useState(restored?.workspaceOpen??(copying||!!initial.revision||query.get('theme')==='builtin')),[tab,setTab]=useState<Tab>(restored?.tab||'settings')
  const [template,setTemplate]=useState<Template>(restored?.template||{group:'layouts',key:'home'})
  const [sample,setSample]=useState<Layout>(restored?.sample||'home')
  const [busy,setBusy]=useState(false),[message,setMessage]=useState(restored?.message||''),[diagnostic,setDiagnostic]=useState(restored?.diagnostic||'')
  const [pending,setPending]=useState<SaveRequest|null>(restored?.pending||null),[importPending,setImportPending]=useState<ImportRequest|null>(restored?.importPending||null)
  const [compare,setCompare]=useState<Comparison|null>(restored?.compare||null),[conflict,setConflict]=useState<ThemeView|null>(restored?.conflict||null)
  const [assetPath,setAssetPath]=useState(restored?.assetPath||'assets/'),[assetFile,setAssetFile]=useState<File|null>(restored?.assetFile||null)
  const [importFile,setImportFile]=useState<File|null>(restored?.importFile||null),[importOpen,setImportOpen]=useState(restored?.importOpen||false)
  const [preview,setPreview]=useState<Preview|null>(null),[privateContent,setPrivateContent]=useState(readAllowed&&!!privateRestored?.privateContent),[external,setExternal]=useState(restored?.external||false)
  const [kind,setKind]=useState<ContentView>(readAllowed?privateRestored?.kind||'posts':'posts'),[contents,setContents]=useState<Page<Content>|null>(readAllowed?privateRestored?.contents||null:null),[content,setContent]=useState<Content|null>(readAllowed?privateRestored?.content||null:null)
  const [contentReadFailed,setContentReadFailed]=useState(false)
  const readAuthority=useRef({allowed:readAllowed,epoch:0})
  if(readAuthority.current.allowed!==readAllowed)readAuthority.current={allowed:readAllowed,epoch:readAuthority.current.epoch+1}
  // Current grants control both presentation and request construction. Drop
  // only private-preview state; the Theme draft and pending identities stay.
  useLayoutEffect(()=>{
    if(!readAllowed){
      setPrivateContent(false);setContent(null);setContents(null);setKind('posts');setContentReadFailed(false)
      setPreview(old=>old?.content_revision?null:old)
    }
  },[readAllowed])
  const [observation,setObservation]=useState<'current'|'refreshing'|'failed'>(restoration!==null?'refreshing':'current')
  const lastRestoration=useRef<number|null>(null),lastInitial=useRef(initial)
  const original=useRef(restored?.original??pretty(copying?source:draft)),originalSettings=useRef(restored?.originalSettings??settings),originalResources=useRef(restored?.originalResources??resources)
  const heading=useRef<HTMLHeadingElement>(null),resumeImport=useRef<HTMLButtonElement>(null)
  const focusAfter=useRef<'workspace'|'resume'|null>(null)
  const dirty=pretty(draft)!==original.current||settings!==originalSettings.current||resources!==originalResources.current
  const retained=dirty||!!pending||!!importPending||!!assetFile||!!importFile
  const blocked=busy||!!pending||!!importPending,readonly=!editing||blocked
  const observed=observation==='current'
  const canDiscoverContent=readAllowed&&(restoration===null||observed)
  const privateMode=canDiscoverContent&&privateContent
  const visiblePreview=preview&&(canDiscoverContent||!preview.content_revision)?preview:null
  const sampleLayout=sample==='404'&&draft.sources.layouts['404']===undefined?'home':sample
  const file=tab==='templates'?templatePath(template):tab
  const readSource=(value:Source)=>tab==='templates'?templateText(value.sources,template):value.sources[tab as Slot]
  const editTemplate=(key:Template,value?:string)=>setDraft(old=>({...old,sources:updateTemplate(old.sources,key,value)}))
  const newerHead=observed&&!!selected&&!!themeId&&view.head_revision!==head
  // Retain exact local work, not preview tickets. File objects stay in the
  // actor/site/history-scoped memory and never enter serialized history.
  memory.latest.current=workspaceOpen||retained||importOpen?{
    view,draft,settings,resources,themeId,selected,head,original:original.current,originalSettings:originalSettings.current,originalResources:originalResources.current,
    editing,workspaceOpen,tab,template,sample,pending,importPending,importOpen,importFile,assetFile,assetPath,message,diagnostic,conflict,compare,external
  }:undefined
  // Private discovery and selection are separately revocable observations,
  // not part of the retained source or exact mutation identity.
  memory.preview.latest.current=readAllowed&&workspaceOpen?{privateContent,kind,content,contents}:undefined
  useLeaveGuard(retained,t,()=>{memory.discard.current=true})
  useEffect(()=>router.on('finish',()=>{if(alive.current)memory.discard.current=false}),[])
  useLayoutEffect(()=>{
    if(importOpen)return
    const target=focusAfter.current;focusAfter.current=null
    if(target==='workspace')heading.current?.focus()
    else if(target==='resume')resumeImport.current?.focus()
  },[workspaceOpen,editorEpoch,importOpen])

  function fail(error:unknown,fallback='request_failed'){
    if(!alive.current)return
    setMessage(failureMessage(error,fallback))
    setDiagnostic(error instanceof RequestFailure?error.diagnostic||'':'')
  }
  function resetFeedback(){setMessage('');setDiagnostic('')}
  function destination(theme:string|null,revision:string|null=null,open=true,copy=false){
    const url=new URL(address(ctx,{view:'themes',theme:theme??(open?'builtin':null),revision,new:copy?'1':null}))
    const lang=query.get('lang')
    if(lang)url.searchParams.set('lang',lang)
    return url.href
  }
  function clearFiles(){setAssetFile(null);setImportFile(null);setAssetPath('assets/')}
  function install(next:ThemeView,open=true,reviewedHead=next.head_revision){
    const value=next.revision?.source||next.builtin!
    setEditorEpoch(epoch=>epoch+1);setView(next);setDraft(value);setSettings(next.settings_json);setResources(pretty(value.external_resources));setThemeId(next.revision?.theme_id||'');setSelected(next.revision?.id||null);setHead(reviewedHead);setEditing(!!next.revision);setWorkspaceOpen(open)
    original.current=pretty(value);originalSettings.current=next.settings_json;originalResources.current=pretty(value.external_resources)
    if(template.group==='parts'&&!Object.hasOwn(value.sources.parts,template.key))setTemplate({group:'layouts',key:'home'})
    setCompare(null);setConflict(null);setPreview(null);setObservation('current')
  }
  const fetchView=(theme:string|null=null,revision:string|null=null,history_after:string|null=null,after:string|null=null)=>request<ThemeView>(action(ctx,'theme-view',{theme,revision,history_after,after}),ctx).then(value=>exactView(value,theme,revision))
  function acceptObservation(next:ThemeView,includeHistory=false){
    setView(old=>includeHistory?next:observe(old,next))
    if(next.preview_address!==view.preview_address)setPreview(null)
    setObservation('current')
  }
  function refresh(){
    setBusy(true);setObservation('refreshing')
    const failed=()=>{if(alive.current)setObservation('failed');return false}
    // One native refresh obtains the current actor grants and destination
    // observation together. Never rebase the local reviewed save parent.
    router.reload({
      onSuccess:page=>{
        if(!alive.current)return
        try{
          const props=page.props as {theme_view?:ThemeView;editorial_context?:Workspace}
          if(props.editorial_context?.site!==ctx.site||props.editorial_context.actor_key!==ctx.actor_key||!props.theme_view)throw new Error('unexpected_theme_workspace')
          const q=new URL(page.url,window.location.origin).searchParams
          const theme=q.get('theme')
          const next=exactView(props.theme_view,theme==='builtin'?null:theme,q.get('revision'))
          acceptObservation(next,!workspaceOpen||!!selected)
        }catch{failed()}
      },
      onError:failed,onHttpException:response=>{
        // An authoritative refusal of this Theme destination is not a
        // stale grant observation. Retire its retained authority scope.
        if(alive.current&&response.status===403)memory.revoke?.()
        return failed()
      },onNetworkError:failed,onCancel:failed,
      onFinish:()=>{if(alive.current)setBusy(false)}
    })
  }
  useEffect(()=>{
    if(restoration!==null&&lastRestoration.current!==restoration){
      lastRestoration.current=restoration;setPreview(null);setContents(null);setContentReadFailed(false);void refresh()
    }
  },[restoration])
  useEffect(()=>{
    if(lastInitial.current!==initial){
      lastInitial.current=initial
      if(restoration===null){
        // Locale refresh supplies real current inventory/appearance but can
        // address a different revision than the local editing workspace.
        setView(old=>observe(old,initial))
        if(initial.preview_address!==view.preview_address)setPreview(null)
      }
    }
  },[initial,restoration])
  function navigate(url:string){
    // Native visits get current authority and destination props in one
    // request. The existing leave guard owns explicit discard/cancel.
    const failed=()=>{if(alive.current)setMessage('request_failed');return false}
    router.get(url,{},{
      preserveState:false,onStart:()=>{setBusy(true);resetFeedback()},
      onError:failed,onHttpException:failed,onNetworkError:failed,
      onFinish:()=>{if(alive.current){setBusy(false);memory.discard.current=false}}
    })
  }
  function load(theme:string|null=null,revision:string|null=null,open=true){
    navigate(destination(theme,revision,open))
  }
  function create(){
    const sourceTheme=selected?themeId:copying&&query.get('theme')!=='builtin'?query.get('theme'):null
    const sourceRevision=selected??(copying?query.get('revision'):null)
    navigate(destination(sourceTheme,sourceRevision,true,true))
  }
  // Existing head-only entrypoints remain valid, but once opened, identify
  // the exact saved revision. Reuse the already authorized server props.
  useEffect(()=>{
    if(!copying&&initial.revision&&!query.get('revision')){
      router.replace({url:destination(initial.revision.theme_id,initial.revision.id),preserveState:true,preserveScroll:true})
    }
  },[initial,copying,query.get('revision')])
  async function adopt(next:ThemeView,reviewedHead=next.head_revision){
    const exact=next.revision
    if(!exact)throw new Error('unexpected_theme_revision')
    const url=destination(exact.theme_id,exact.id)
    // The exact readback has already completed. Update the native history
    // entry and its props without a second GET or serializing local Files.
    if(new URL(window.location.href).href!==url)await new Promise<void>((resolve,reject)=>{
      let committed=false
      router.replace({url,props:props=>({...props,theme_view:next}),preserveState:true,preserveScroll:true,
        onSuccess:()=>{
          committed=alive.current&&new URL(window.location.href).href===url
          if(committed)resolve();else reject(new Error('theme_destination_changed'))
        },
        onFinish:()=>{if(!committed)reject(new Error('theme_destination_unconfirmed'))}
      })
    })
    if(!alive.current)throw new Error('theme_workspace_changed')
    install(next,true,reviewedHead)
  }
  async function send(exact:SaveRequest){
    const retrying=!!pending;let acknowledged=false
    memory.discard.current=false;setPending(exact);setBusy(true);resetFeedback()
    try{
      const result=await request<Saved>(action(ctx,'theme-save'),ctx,exact.draft)
      if(!alive.current)return
      if(result.theme_id!==exact.theme_id||result.revision_id!==exact.revision_id)throw new Error('uncertain')
      if(result.status==='saved'||result.status==='replayed'){
        acknowledged=true
        const next=await fetchView(result.theme_id,result.revision_id)
        if(alive.current){await adopt(next,result.revision_id);setPending(null);setMessage('theme_saved')}
      }else if(result.status==='head_conflict'){
        setPending(null);setMessage('theme_conflict')
        try{
          const next=await fetchView(exact.theme_id)
          if(alive.current){setConflict(next);setCompare(comparison(next));setView(old=>({...observe(old,next),head_revision:next.head_revision,history:next.history}));setObservation('current')}
        }catch(e){fail(e,'theme_conflict_observation_failed')}
      }else if(result.status==='operation_conflict'){setPending(null);setMessage('theme_conflict')}
      else throw new Error('unexpected_theme_save')
    }catch(e){
      if(known(e)&&!retrying&&!acknowledged){setPending(null);fail(e,'theme_rejected')}else fail(e,'theme_uncertain')
    }finally{if(alive.current)setBusy(false)}
  }
  function save(){
    try{void send(saveRequest(themeId||crypto.randomUUID(),head,draft,settings,resources))}
    catch{setMessage('theme_invalid_settings')}
  }
  async function upload(){
    if(!assetFile)return
    const file=assetFile,path=assetPath
    setBusy(true);resetFeedback()
    try{const form=new FormData();form.append('path',path);form.append('file',file)
      const asset=await request<Asset>(action(ctx,'theme-asset-upload'),ctx,form)
      if(alive.current){setDraft(old=>({...old,assets:{...old.assets,[path]:asset}}));setAssetFile(null);setMessage('theme_asset_uploaded')}
    }catch(e){fail(e,'theme_rejected')}finally{if(alive.current)setBusy(false)}
  }
  async function importBundle(exact:ImportRequest){
    const retrying=!!importPending;let acknowledged=false
    memory.discard.current=false;setImportPending(exact);setBusy(true);resetFeedback()
    try{const form=new FormData();form.append('file',exact.file);form.append('theme_id',exact.theme);form.append('revision_id',exact.revision)
      const result=await request<Saved>(action(ctx,'theme-import'),ctx,form)
      if(!alive.current)return
      if(result.theme_id!==exact.theme||result.revision_id!==exact.revision)throw new Error('uncertain')
      if(result.status==='saved'||result.status==='replayed'){
        acknowledged=true
        const next=await fetchView(result.theme_id,result.revision_id)
        if(alive.current){await adopt(next,result.revision_id);clearFiles();focusAfter.current='workspace';setImportPending(null);setImportOpen(false);setMessage('theme_saved')}
      }else if(result.status==='head_conflict'||result.status==='operation_conflict'){setImportPending(null);setMessage('theme_conflict')}
      else throw new Error('unexpected_theme_import')
    }catch(e){if(known(e)&&!retrying&&!acknowledged){setImportPending(null);fail(e,'theme_rejected')}else fail(e,'theme_uncertain')}finally{if(alive.current)setBusy(false)}
  }
  function closeImport(){
    if(busy)return
    if(importPending)focusAfter.current='resume'
    else {setImportFile(null);resetFeedback()}
    setImportOpen(false)
  }
  async function compareHead(){
    setBusy(true);resetFeedback()
    try{const next=await fetchView(themeId)
      if(alive.current){
        setCompare(comparison(next));setConflict(next.head_revision!==head?next:null)
        setView(old=>({...observe(old,next),head_revision:next.head_revision,history:next.history}));setObservation('current')
      }
    }catch(e){fail(e)}finally{if(alive.current)setBusy(false)}
  }
  async function select(){
    const exact=selected,location=window.location.href
    const current=()=>alive.current&&window.location.href===location
    setBusy(true);resetFeedback()
    let acknowledged=false
    try{
      const review=await request<Review>(action(ctx,'publication-review'),ctx)
      if(!current())return
      const result=await request<{intent_version:string}>(action(ctx,'theme-select'),ctx,{revision_id:exact,expected_intent:review.intent_version,expected_generation:review.active_generation},current)
      if(!current())return
      if(typeof result.intent_version!=='string')throw new Error('unexpected_theme_selection')
      acknowledged=true
      const next=await fetchView(exact?themeId:null,exact)
      if(alive.current){acceptObservation(next,true);setMessage(next.intended_revision===exact?'publication_intent_saved':'theme_selection_changed')}
    }catch(e){
      if(alive.current){setObservation('failed');if(acknowledged)setMessage('publication_intent_saved');else fail(e,'publication_review_required')}
    }finally{if(alive.current)setBusy(false)}
  }
  async function listContent(nextKind:ContentView,after?:string){
    if(!readAuthority.current.allowed)return
    const epoch=readAuthority.current.epoch
    const permitted=()=>alive.current&&readAuthority.current.allowed&&readAuthority.current.epoch===epoch
    setBusy(true);setContentReadFailed(false);resetFeedback()
    if(!after){setContents(null);if(nextKind!==kind){setKind(nextKind);setContent(null);setPreview(null)}}
    try{const next=await request<Page<Content>>(action(ctx,'theme-preview-content',{view:nextKind,after}),ctx)
      if(permitted())setContents(old=>({items:after?appendCursorRows(old?.items||[],next.items,item=>item.id):next.items,next:next.next}))
    }catch(e){if(permitted())setContentReadFailed(true)}finally{if(alive.current)setBusy(false)}
  }
  async function preparePreview(){
    const usePrivate=canDiscoverContent&&readAuthority.current.allowed&&privateContent
    if(usePrivate&&!content)return
    const epoch=readAuthority.current.epoch
    const permitted=()=>alive.current&&(!usePrivate||(readAuthority.current.allowed&&readAuthority.current.epoch===epoch))
    const exact={revision_id:selected,content_id:usePrivate?content!.id:null,content_revision:usePrivate?content!.head_revision:null,sample:usePrivate||sampleLayout==='home'?null:sampleLayout,allow_external:external}
    setBusy(true);setPreview(null);resetFeedback()
    try{const result=await request<Preview>(action(ctx,'theme-preview'),ctx,exact)
      if(result.theme_revision!==exact.revision_id||result.content_revision!==(exact.content_revision||null)||!view.preview_address||new URL(result.url).origin!==new URL(view.preview_address).origin)throw new Error('unexpected_theme_preview')
      if(permitted())setPreview(result)
    }catch(e){if(permitted())fail(e,'theme_preview_unavailable')}finally{if(alive.current)setBusy(false)}
  }
  async function more(history:boolean){
    setBusy(true)
    try{
      let next=await fetchView(history?themeId:null,history?selected:null,history?view.history.next:null,history?null:view.themes.next)
      if(history&&next.head_revision!==view.head_revision)next=await fetchView(themeId,selected)
      if(alive.current){
        setView(old=>history?{...observe(old,next),head_revision:next.head_revision,history:{items:next.head_revision===old.head_revision?appendCursorRows(old.history.items,next.history.items,item=>item.id):next.history.items,next:next.history.next}}:{...observe(old,next),themes:{items:appendCursorRows(old.themes.items,next.themes.items,item=>item.theme_id),next:next.themes.next}})
        setObservation('current')
      }
    }catch(e){fail(e)}finally{if(alive.current)setBusy(false)}
  }
  const hasSidebar=!editing||!!selected||!!(themeId&&view.history.items.length)
  const feedback=<>
    <WorkspaceFeedback message={importPending&&!importOpen&&message==='theme_uncertain'?'':message} t={t}/>
    {diagnostic&&<details className="admin-notice text-sm"><summary className="cursor-pointer font-medium">{t('details')}</summary><pre dir="ltr" className="mt-2 overflow-auto whitespace-pre-wrap break-all">{t(diagnostic)}</pre></details>}
  </>
  const importAction=<button type="button" className={secondary} disabled={blocked} onClick={()=>{resetFeedback();setImportOpen(true)}}><Upload size={16} aria-hidden="true"/>{t('theme_import_title')}</button>
  const copyAction=<button type="button" className={secondary} disabled={blocked} onClick={create}><FilePlus size={16} aria-hidden="true"/>{t('theme_create_copy')}</button>
  const currentIdentity=selected===null&&!editing?null:themeId
  return <div className="min-w-0 space-y-4">
    {!importOpen&&feedback}
    {!observed&&<div className="admin-notice admin-notice-warning flex flex-wrap items-center justify-between gap-2"><p role="status">{t(observation==='refreshing'?'theme_observation_refreshing':'theme_observation_failed')}</p>{observation==='failed'&&<button type="button" className={secondary} disabled={busy} onClick={()=>void refresh()}>{t('overview_refresh')}</button>}</div>}
    {importPending&&!importOpen&&<div className="admin-notice admin-notice-warning space-y-2"><p role="status">{t('theme_uncertain')}</p><p className="break-words font-medium" dir="auto">{importPending.file.name}</p><button ref={resumeImport} type="button" className={primary} disabled={busy} onClick={()=>setImportOpen(true)}>{t('theme_resume_import')}</button></div>}
    {!workspaceOpen?<div className="space-y-4">
      <ThemeLibrary view={view} t={t} locale={locale} busy={blocked} observed={observed} open={(theme,revision)=>void load(theme,revision??null)} copy={(theme,revision)=>navigate(destination(theme??null,revision??null,true,true))} importBundle={()=>{resetFeedback();setImportOpen(true)}} refresh={()=>void refresh()} more={()=>void more(false)}/>
    </div>:<>
      <section className={panel}>
        <button type="button" className={secondary} disabled={blocked} onClick={()=>void load(null,null,false)}><ArrowLeft size={16} className="rtl:rotate-180" aria-hidden="true"/>{t('theme_back_library')}</button>
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 space-y-2">
            <h2 ref={heading} tabIndex={-1} className="break-words text-xl font-semibold" dir="auto">{draft.name||t('theme_untitled')}</h2>
            <div className="flex flex-wrap gap-1.5">
              <Status tone={dirty?'warning':'neutral'}>{t(dirty?'theme_unsaved':!editing?'theme_builtin':selected?'saved_revision':'draft')}</Status>
              {selected&&selected!==head&&<Status>{t('theme_historical_revision')}</Status>}
              {(!editing||selected)&&<ThemeRevisionStatuses view={view} theme={currentIdentity} revision={selected} t={t} observed={observed}/>}
            </div>
            <p className="admin-muted text-sm">{t('theme_workspace_help')}</p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {pending?<button className={primary} disabled={busy} onClick={()=>void send(pending)}>{t('retry_exact')}</button>:editing&&<button className={primary} disabled={readonly||!themeId||!draft.name.trim()||!!conflict} onClick={save}><Save size={16} aria-hidden="true"/>{t(selected&&selected!==head?'restore_revision':'save_draft')}</button>}
            {(!editing||selected)&&<button type="button" className={secondary} onClick={()=>document.getElementById('theme-preview-panel')?.focus()}><Eye size={16} aria-hidden="true"/>{t('daily_jump_preview')}</button>}
            {copyAction}{importAction}
            {(!editing||selected)&&<a className={secondary} href={action(ctx,'theme-export',{revision:selected})}><Download size={16} aria-hidden="true"/>{t('theme_export')}</a>}
            <button type="button" className={secondary} disabled={busy} onClick={()=>void refresh()}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button>
          </div>
        </div>
        {newerHead&&!conflict&&<div className="admin-notice admin-notice-warning">{t('theme_newer_head')}</div>}
        {ctx.can_publish&&(!editing||selected)&&<div className="flex flex-wrap items-center justify-between gap-3 border-t border-slate-200 pt-3">
          <p className="admin-muted max-w-lg text-sm">{t('theme_selection_help')}</p>
          <div className="flex flex-wrap gap-2"><button className={secondary} disabled={blocked||dirty} onClick={()=>void select()}>{t('select_revision')}</button><Link href={address(ctx,{view:'publication'})} className={secondary}>{t('review_publication')}</Link></div>
        </div>}
      </section>
      <div className={'admin-theme-workspace grid min-w-0 items-start gap-4'+(hasSidebar?' admin-theme-workspace-with-sidebar':'')}>
        <section className={panel}>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="space-y-1 text-sm"><span>{t('theme_name')}</span><input className={input} dir="auto" disabled={readonly} value={draft.name} onChange={e=>setDraft(old=>({...old,name:e.target.value}))}/></label>
            <label className="space-y-1 text-sm"><span>{t('description')}</span><input className={input} dir="auto" disabled={readonly} value={draft.description} onChange={e=>setDraft(old=>({...old,description:e.target.value}))}/></label>
          </div>
          <div className="space-y-2">
            <h3 className="font-semibold">{t('theme_files')}</h3>
            <p className="admin-muted text-sm">{t('daily_theme_guide')}</p>
            <nav className="flex flex-wrap gap-1.5" aria-label={t('theme_files')}>{['settings','templates','assets',...slots].map(file=><button key={file} type="button" title={file} aria-pressed={tab===file} className={secondary+' admin-theme-tab'} onClick={()=>setTab(file as Tab)}>{file==='templates'?t('theme_templates'):file==='assets'?t('theme_assets'):file==='settings'?t('settings'):<bdi dir="ltr">{file==='site.css'?'CSS':file==='site.js'?'JS':file[0].toUpperCase()+file.slice(1,-5)}</bdi>}</button>)}</nav>
          </div>
          {tab==='templates'&&<TemplateSelector t={t} file={template} select={setTemplate} sources={draft.sources} compare={compare?.source.sources} readonly={readonly} change={editTemplate}/>}
          {tab==='assets'?<div className="space-y-3">
            <p className="admin-muted text-sm">{t('theme_asset_help')}</p>
            {Object.keys(draft.assets).length===0&&<Empty>{t('theme_no_assets')}</Empty>}
            <div className="divide-y divide-slate-200">{Object.entries(draft.assets).map(([path,asset])=><div key={path} className="flex flex-wrap items-center justify-between gap-2 py-3"><div className="min-w-0 space-y-1"><p dir="ltr" className="break-all text-sm font-medium">{path}</p><p className="admin-muted text-xs"><bdi>{asset.kind} · {new Intl.NumberFormat(locale).format(asset.byte_count)} B</bdi></p><details className="admin-muted text-xs"><summary>{t('details')}</summary><bdi className="break-all">{asset.digest}</bdi></details></div><button className={secondary} disabled={readonly} onClick={()=>setDraft(old=>({...old,assets:Object.fromEntries(Object.entries(old.assets).filter(([key])=>key!==path))}))}>{t('remove')}</button></div>)}</div>
            <div className="space-y-2 rounded-lg border border-slate-200 p-3"><label className="block space-y-1 text-sm">{t('theme_asset_path')}<input dir="ltr" className={input} disabled={readonly} value={assetPath} onChange={e=>setAssetPath(e.target.value)}/></label>
              <input aria-label={t('theme_asset_file')} className={input} type="file" disabled={readonly} onChange={e=>setAssetFile(e.target.files?.[0]||null)}/>
              {assetFile&&<p className="break-words text-sm" dir="auto">{assetFile.name}</p>}
              <button className={secondary} disabled={readonly||!assetFile} onClick={()=>void upload()}>{t('theme_asset_upload')}</button></div>
          </div>:tab==='settings'?<div className="grid min-w-0 gap-4 2xl:grid-cols-2">
            <Appearance t={t} settings={settings} change={setSettings} readonly={readonly}/>
            <label className="min-w-0 space-y-2 text-sm"><span className="font-medium">{t('theme_typed_settings')}</span><p className="admin-muted">{t('theme_settings_help')}</p><textarea dir="ltr" rows={10} className={input+' font-mono'} disabled={readonly} value={settings} onChange={e=>setSettings(e.target.value)}/></label>
            <label className="min-w-0 space-y-2 text-sm"><span className="font-medium">{t('theme_external')}</span><p className="admin-muted">{t('theme_external_help')}</p><textarea dir="ltr" rows={10} className={input+' font-mono'} disabled={readonly} value={resources} onChange={e=>setResources(e.target.value)}/></label>
          </div>:readSource(draft)!==undefined&&<Suspense fallback={<p role="status">{t('loading_editorial')}</p>}><Code key={JSON.stringify([themeId,selected,editorEpoch,file])} file={file} value={readSource(draft)!} readonly={readonly} label={file} change={value=>tab==='templates'?editTemplate(template,value):setDraft(old=>({...old,sources:{...old.sources,[tab]:value}}))}/></Suspense>}
          <details className="rounded border border-slate-200 p-3 text-sm"><summary className="cursor-pointer font-medium">{t('theme_bindings')}</summary><p className="mt-2">{t('theme_binding_help')}</p><pre dir="ltr" className="mt-2 overflow-auto whitespace-pre-wrap">{'site.title · site.description · site.language · site.direction · site.base_address · site.home · site.home_label · site.sitemap · site.logo · site.favicon · site.navigation · site.menus[].name · site.menus[].placement · site.menus[].links[] (label, href, children)\npage.kind · page.taxonomy · page.url · page.template · page.title · page.description · page.language · page.direction · page.canonical · page.content_id · page.revision_id · page.published_at · page.published_on · page.modified_at\nentries[].title · entries[].url · entries[].description · entries[].kind · entries[].published_at · entries[].published_on · entries[].modified_at · entries[].byline · entries[].word_count · entries[].reading_minutes · entries[].terms · entries[].thumbnail\nsettings.key · assets["assets/file.css"]\n{% include "parts/card.html" %}\n{{ listing.header }} … {{ listing.navigation }}\n{% for card in sections.lead %}<a href="{{ card.url }}">{{ card.title }}</a>{% endfor %}\n{{ body }}\n{{ article.title }} {{ article.date }} {{ article.byline }} {{ article.featured }} {{ article.content }}'}</pre></details>
          {themeId&&selected&&<button className={secondary} disabled={blocked} onClick={()=>void compareHead()}>{t('compare_current')}</button>}
          {conflict&&<div className="admin-notice admin-notice-warning space-y-2"><p>{t('theme_conflict')}</p><div className="flex flex-wrap gap-2">
            <button className={secondary} disabled={blocked} onClick={()=>{if(window.confirm(t('use_current_confirm'))){setBusy(true);void adopt(conflict).then(()=>{if(alive.current)clearFiles()}).catch(e=>fail(e)).finally(()=>{if(alive.current)setBusy(false)})}}}>{t('use_current')}</button>
            <button className={secondary} disabled={blocked} onClick={()=>{if(window.confirm(t('reconcile_confirm'))){setHead(conflict.head_revision);setConflict(null);setMessage('manual_reconciliation')}}}>{t('reconcile_manually')}</button></div></div>}
          {compare&&<div className="min-w-0 space-y-2"><h3 className="text-sm font-medium">{t('compare_current')}</h3><div className="grid grid-cols-2 gap-2 text-xs"><span>{t('comparison_yours')}</span><span>{t('comparison_current')}</span></div>{tab==='templates'||slots.includes(tab as Slot)?<Suspense fallback={<p>{t('loading_editorial')}</p>}><Diff file={file} left={readSource(draft)??''} right={readSource(compare.source)??''} leftLabel={t('comparison_yours')} rightLabel={t('comparison_current')}/></Suspense>:<div className="grid gap-2 sm:grid-cols-2">{[tab==='settings'?settings+'\n'+resources:pretty(draft.assets),tab==='settings'?compare.settings_json+'\n'+pretty(compare.source.external_resources):pretty(compare.source.assets)].map((value,i)=><pre key={i} dir="ltr" className="min-w-0 overflow-auto rounded bg-slate-50 p-3 text-xs">{value}</pre>)}</div>}<button className={secondary} onClick={()=>{if(template.group==='parts'&&!Object.hasOwn(draft.sources.parts,template.key))setTemplate({group:'layouts',key:'home'});setCompare(null)}}>{t('close')}</button></div>}
        </section>
        {hasSidebar&&<aside className="min-w-0 space-y-4">
          {(!editing||selected)&&<section id="theme-preview-panel" tabIndex={-1} className={panel}>
            <div className="flex items-center gap-2"><Eye size={18} aria-hidden="true"/><h2 className="font-semibold">{t('theme_preview')}</h2></div>
            <p className="admin-muted text-sm">{t('theme_preview_help')}</p>
            {!view.preview_address?<div className="admin-notice admin-notice-warning">{t('theme_isolated_profile_required')}</div>:<details className="admin-muted text-xs"><summary>{t('details')}</summary><bdi dir="ltr" className="break-all">{view.preview_address}</bdi></details>}
            {dirty&&<p className="admin-notice admin-notice-warning">{t('theme_preview_save_first')}</p>}
            {canDiscoverContent&&<label className="flex items-start gap-2 text-sm"><input type="checkbox" className="mt-1" checked={privateMode} disabled={busy} onChange={e=>{setPrivateContent(e.target.checked);setPreview(null);if(e.target.checked)void listContent(kind)}}/>{t('theme_private_snapshot')}</label>}
            {!privateMode&&<label className="block space-y-1 text-sm"><span>{t('theme_sample_layout')}</span>
              <select className={input} value={sampleLayout} disabled={busy||dirty} onChange={e=>{setSample(e.target.value as Layout);setPreview(null)}}>
                {layouts.filter(key=>key!=='404'||draft.sources.layouts[key]!==undefined).map(key=><option key={key} value={key}>{t('theme_layout_'+key)}</option>)}
              </select>
            </label>}
            {privateMode&&<div className="space-y-2">
              <div className="flex flex-wrap gap-2">{contentViews.map(k=><button key={k} className={secondary+' admin-theme-tab'} aria-pressed={kind===k} disabled={busy} onClick={()=>void listContent(k)}>{t(k)}</button>)}</div>
              {contentReadFailed&&<div className="admin-notice admin-notice-warning space-y-2"><p>{t('history_unavailable')}</p><button className={secondary} disabled={busy} onClick={()=>void listContent(kind)}>{t('overview_refresh')}</button></div>}
              {content&&<div className="admin-notice text-sm space-y-1"><p className="font-medium">{t('theme_preview_selected_content')}</p><p className="break-words" dir="auto">{content.title}</p><details className="admin-muted text-xs"><summary>{t('details')}</summary><bdi dir="ltr" className="break-all">{content.head_revision}</bdi></details></div>}
              {!busy&&!contentReadFailed&&!contents&&<button type="button" className={secondary} onClick={()=>void listContent(kind)}>{t('theme_preview_load_content')}</button>}
              {contents?.items.map(item=><div key={item.id} className="rounded border border-slate-200 p-2 text-sm"><label className="flex items-start gap-2"><input className="mt-1" type="radio" name="preview-content" disabled={busy} checked={content?.head_revision===item.head_revision&&content?.id===item.id} onChange={()=>{setContent(item);setPreview(null)}}/><span className="min-w-0 break-words" dir="auto">{item.title}</span></label><details className="admin-muted mt-1 text-xs"><summary>{t('details')}</summary><bdi dir="ltr" className="break-all">{item.head_revision}</bdi></details></div>)}
              {!busy&&!contentReadFailed&&contents?.items.length===0&&<Empty>{t('theme_no_preview_content')}</Empty>}
              {contents?.next&&<button className={secondary} disabled={busy} onClick={()=>void listContent(kind,contents.next!)}>{t('next_page')}</button>}
            </div>}
            <label className="flex items-start gap-2 text-sm"><input type="checkbox" className="mt-1" checked={external} disabled={busy} onChange={e=>{setExternal(e.target.checked);setPreview(null)}}/>{t('theme_preview_external')}</label>
            <p className="admin-muted text-sm">{t('theme_preview_privacy')}</p>
            <button className={primary} disabled={blocked||dirty||!view.preview_address||(privateMode&&!content)||(ctx.can_read&&privateContent&&!canDiscoverContent)} onClick={()=>void preparePreview()}><Eye size={16} aria-hidden="true"/>{t('theme_prepare_preview')}</button>
            {visiblePreview&&<div className="space-y-2 rounded-lg border border-slate-200 p-3">
              <Status>{t('theme_preview_prepared')}</Status>
              <p className="admin-muted text-xs">{t('theme_preview_expires')} <time dateTime={visiblePreview.expires_at}><bdi>{formattedDate(visiblePreview.expires_at,locale)}</bdi></time></p>
              <p className="admin-muted text-xs">{t('theme_preview_expiry_help')}</p>
              <details className="admin-muted text-xs"><summary>{t('details')}</summary><dl className="mt-2 space-y-1"><dt>{t('theme_revision')}</dt><dd className="break-all"><bdi>{visiblePreview.theme_revision||t('theme_builtin')}</bdi></dd><dt>{t('theme_content_revision')}</dt><dd className="break-all"><bdi>{visiblePreview.content_revision||t('theme_sample')}</bdi></dd></dl></details>
              <a className={secondary} href={visiblePreview.url} target="_blank" rel="noopener noreferrer">{t('theme_open_preview')}</a>
            </div>}
          </section>}
          {themeId&&view.history.items.length>0&&<section className={panel}><h2 className="font-semibold">{t('history')}</h2><div className="divide-y divide-slate-200">{view.history.items.map(item=><div key={item.id} className="space-y-2 py-3">
            <p className="break-words text-sm font-medium" dir="auto">{item.name}</p><time className="admin-muted block text-xs" dateTime={item.created_at}><bdi>{formattedDate(item.created_at,locale)}</bdi></time>
            <div className="flex flex-wrap gap-1.5">{item.id===selected&&<Status>{t('theme_opened_revision')}</Status>}{observed&&item.id===view.head_revision&&<Status>{t('theme_latest_revision')}</Status>}<ThemeRevisionStatuses view={view} theme={themeId} revision={item.id} t={t} observed={observed}/></div>
            <details className="admin-muted text-xs"><summary>{t('details')}</summary><bdi className="break-all">{item.id}</bdi></details>
            <button className={secondary} disabled={blocked} onClick={()=>void load(themeId,item.id)}>{t('theme_open_revision')}</button>
          </div>)}</div>{view.history.next&&<button className={secondary} disabled={blocked} onClick={()=>void more(true)}>{t('next_page')}</button>}</section>}
        </aside>}
      </div>
    </>}
    {busy&&!importOpen&&<p role="status" className="admin-notice text-sm">{t('loading_editorial')}</p>}
    {importOpen&&<ReviewDialog title={t('theme_import_title')} close={closeImport} busy={busy}>
      {feedback}
      <p className="admin-muted text-sm">{t('theme_import_help')}</p>
      <label className="block space-y-1 text-sm">{t('theme_import')}<input type="file" accept=".zip,application/zip" className={input} disabled={busy||!!importPending} onChange={e=>setImportFile(e.target.files?.[0]||null)}/></label>
      {(importPending||importFile)&&<p className="break-words text-sm" dir="auto">{(importPending?.file||importFile)?.name}</p>}
      <div className="flex flex-wrap justify-end gap-2"><button className={secondary} disabled={busy} onClick={closeImport}>{t('close')}</button>
        {importPending?<button className={primary} disabled={busy} onClick={()=>void importBundle(importPending)}>{t('retry_exact')}</button>:<button className={primary} disabled={busy||!importFile} onClick={()=>{if(!dirty&&!assetFile||window.confirm(t('discard_unsaved')))void importBundle({file:importFile!,theme:crypto.randomUUID(),revision:crypto.randomUUID()})}}>{t('theme_import_draft')}</button>}
      </div>
    </ReviewDialog>}
  </div>
}
