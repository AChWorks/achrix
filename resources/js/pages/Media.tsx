// SPDX-License-Identifier: MPL-2.0
import {type ContentKind, contentKinds} from '../components/content-kinds'
import {Link,router,usePage} from '@inertiajs/react'
import {useEffect,useLayoutEffect,useRef,useState,type FormEvent} from 'react'
import {ArrowLeft,Images,Layers,RefreshCw,Plus} from 'lucide-react'
import {PageActions,Empty,Status,ReviewDialog,WorkspaceFeedback,panel,primary,secondary,inputClass} from '../components/admin'
import {MediaTile,MediaOutputs,OriginalDownload,MediaStatus,MediaPreview,fileSize,UploadFields,uploadRejected,prepareMedia,uploadMedia,type MediaUpload,imageRepresentation,readMediaHistory,type MediaItem,type MediaHistory,type CursorPage} from '../components/media'
import type {SaveResult} from '../components/content-state'
import {useAlive,useLeaveGuard} from '../components/admin-hooks'
import {useHistoryWorkspace,useHistoryRestoration} from '../components/workspace-memory'
import {address,action,request,failureMessage,appendCursorRows,type Workspace} from '../workspace'
import type {Translate} from '../language'

type UploadMode='version'|'usages'|'independent'
type UploadRequest=MediaUpload & {mode:UploadMode;previous:MediaItem|null}
type Usage={content_id:string;expected_head:string;title:string;kind:ContentKind;route:string;active_revision:string|null;lock_owner:string|null}
type UsageSelection={operation_id:string;content_id:string;expected_head:string}
type UsageRequest={media_id:string;from_source:string;to_source:string;selections:UsageSelection[]}
type UsageResult={content_id:string;outcome:SaveResult|null;status:string}
type UsageReview={from:MediaItem;to:MediaItem;rows:CursorPage<Usage>}
type Props={editorial_context?:Workspace;locale:string;media_rows?:CursorPage<MediaItem>}
type Snapshot={asset:string|null;history:MediaHistory|null;file:File|null;filename:string;mode:UploadMode;uploadOpen:boolean;pending:UploadRequest|null;review:UsageReview|null;selected:UsageSelection[];batch:UsageRequest|null;results:UsageResult[];message:string}

export default function Media({p,t}:{p:Props;t:Translate}){
  const cursor=new URL(usePage().url,window.location.origin).searchParams.get('after')
  return <MediaWorkspace key={cursor||''} p={p} t={t} cursor={cursor}/>
}
function MediaWorkspace({p,t,cursor}:{p:Props;t:Translate;cursor:string|null}){
  const ctx=p.editorial_context!,alive=useAlive(),locale=p.locale
  const memory=useHistoryWorkspace<Snapshot>(JSON.stringify(['achrix.media',ctx.site,ctx.actor_key,cursor]))
  const restored=memory.restored,restoration=useHistoryRestoration()
  const [library,setLibrary]=useState<CursorPage<MediaItem>|null>(restoration===null?p.media_rows||null:null)
  const [libraryBusy,setLibraryBusy]=useState(false),[libraryError,setLibraryError]=useState('')
  const librarySequence=useRef(0)
  const [asset,setAsset]=useState<string|null>(restored?.asset||null),[history,setHistory]=useState<MediaHistory|null>(restored?.history||null)
  const [file,setFile]=useState<File|null>(restored?.file||null),[filename,setFilename]=useState(restored?.filename||''),[mode,setMode]=useState<UploadMode>(restored?.mode||'independent')
  const [uploadOpen,setUploadOpen]=useState(restored?.uploadOpen||false),[pending,setPending]=useState<UploadRequest|null>(restored?.pending||null),[busy,setBusy]=useState(false)
  const [message,setMessage]=useState(restored?.message||(restored?.pending?'upload_uncertain':restored?.batch?'media_usage_uncertain':''))
  const [review,setReview]=useState<UsageReview|null>(restored?.review||null),[selected,setSelected]=useState<UsageSelection[]>(restored?.selected||[]),[batch,setBatch]=useState<UsageRequest|null>(restored?.batch||null),[results,setResults]=useState<UsageResult[]>(restored?.results||[])
  const heading=useRef<HTMLHeadingElement>(null),lastAsset=useRef(asset)
  const resumeUpload=useRef<HTMLButtonElement>(null)
  const closeFocus=useRef<'resume'|'heading'|null>(null)
  const head=history?.versions.items.find(item=>item.source_id===history.head_revision)
  const retained=!!file||!!pending||!!batch||selected.length>0
  // Retain only local unfinished work and the exact reviewed parent/source
  // needed to resume it. File bytes never enter Inertia's serialized history.
  memory.latest.current=retained||uploadOpen?{asset,history,file,filename,mode,uploadOpen,pending,review,selected,batch,results,message}:undefined
  useLeaveGuard(retained,t,()=>{memory.discard.current=true})
  useEffect(()=>router.on('finish',()=>{if(alive.current)memory.discard.current=false}),[])
  // Native ReviewDialog restores an available opener. The pending upload
  // replaces/disables its opener, so the owning workspace provides the
  // actual recovery destination after the dialog has been removed.
  useLayoutEffect(()=>{
    if(uploadOpen)return
    const destination=closeFocus.current,changed=lastAsset.current!==asset
    closeFocus.current=null;lastAsset.current=asset
    if(destination==='resume')resumeUpload.current?.focus()
    else if(destination==='heading'||changed)heading.current?.focus()
  },[asset,uploadOpen,busy])

  async function refreshLibrary(){
    const sequence=++librarySequence.current
    setLibraryBusy(true);setLibraryError('')
    try{const value=await request<CursorPage<MediaItem>>(action(ctx,'media-list',{after:cursor}),ctx)
      if(alive.current&&sequence===librarySequence.current)setLibrary(value)
    }catch(error){if(alive.current&&sequence===librarySequence.current)setLibraryError(failureMessage(error,'media_read_failed'))}
    finally{if(alive.current&&sequence===librarySequence.current)setLibraryBusy(false)}
  }
  useEffect(()=>{
    if(restoration!==null){void refreshLibrary();return}
    librarySequence.current++;setLibrary(p.media_rows||null);setLibraryError(p.media_rows?'':'media_read_failed');setLibraryBusy(false)
  },[p.media_rows,restoration])

  async function loadHistory(media:string,after?:string){
    const value=await readMediaHistory(ctx,media,history,after)
    if(!alive.current)return
    setAsset(media)
    setHistory(value)
    return value
  }
  // Refresh only while a visible exact source is pending. Keep the reviewed
  // head and the paged version list stable if another editor uploads a version.
  useEffect(()=>{
    const rows=asset?history?.versions:library
    if(!rows?.items.some(row=>row.optimizing)||busy||uploadOpen||pending||batch||review)return
    let cancelled=false
    const timer=window.setTimeout(async()=>{
      try{
        if(!asset){await refreshLibrary();return}
        const current=new Map<string,MediaItem>()
        for(const row of rows.items){
          if(cancelled||!alive.current)return
          if(row.optimizing)current.set(row.source_id,await request<MediaItem>(action(ctx,'media-status',{media:asset,source:row.source_id}),ctx))
        }
        if(cancelled||!alive.current)return
        setHistory(old=>old&&({...old,versions:{...old.versions,items:old.versions.items.map(row=>row.optimizing?current.get(row.source_id)||row:row)}}))
      }catch{if(!cancelled&&alive.current)setMessage('media_read_failed')}
    },2000)
    return ()=>{cancelled=true;window.clearTimeout(timer)}
  },[asset,history,library,busy,uploadOpen,pending,batch,review])
  async function openAsset(item:MediaItem){
    setBusy(true);setMessage('')
    try{await loadHistory(item.media_id);if(alive.current){setReview(null);setResults([]);setSelected([]);setMode('version')}}
    catch(error){if(alive.current)setMessage(failureMessage(error,'media_read_failed'))}finally{if(alive.current)setBusy(false)}
  }
  async function refreshVersions(after?:string){
    if(!asset)return
    setBusy(true);setMessage('')
    try{await loadHistory(asset,after);if(alive.current&&!after)setMessage('media_versions_refreshed')}
    catch(error){if(alive.current)setMessage(failureMessage(error,'media_read_failed'))}finally{if(alive.current)setBusy(false)}
  }
  function clearUpload(){setFile(null);setFilename('')}
  function openUpload(){
    if(!pending){if(selected.length&&!window.confirm(t('discard_unsaved')))return;setMode(asset?'version':'independent');setMessage('')}
    setUploadOpen(true)
  }
  function closeUpload(){
    if(pending)closeFocus.current='resume'
    setUploadOpen(false)
    // Only the exact pending request owns a dismissed upload. Its File
    // survives an uncertain response, but a rejection cannot prefill another asset.
    clearUpload()
    if(!pending)setMessage('')
  }
  function backToLibrary(){
    if(selected.length&&!window.confirm(t('discard_unsaved')))return
    setAsset(null);setHistory(null);setMode('independent');setReview(null);setResults([]);setSelected([]);setMessage('')
    void refreshLibrary()
  }
  async function loadUsages(from:MediaItem,to:MediaItem,after?:string){
    const value=await request<CursorPage<Usage>>(action(ctx,'media-usages',{media:from.media_id,source:from.source_id,after}),ctx)
    if(alive.current)setReview(old=>({from,to,rows:{items:after?appendCursorRows(old?.rows.items||[],value.items,row=>row.content_id):value.items,next:value.next}}))
  }
  async function inspectUsages(from:MediaItem,to:MediaItem,after?:string){
    if(!after&&selected.length&&!window.confirm(t('discard_unsaved')))return
    setBusy(true);setMessage('')
    try{await loadUsages(from,to,after);if(alive.current&&!after){setSelected([]);setResults([])}}
    catch(error){if(alive.current)setMessage(failureMessage(error,'media_read_failed'))}finally{if(alive.current)setBusy(false)}
  }
  async function upload(exact:UploadRequest){
    const retrying=!!pending
    let confirmed=false
    memory.discard.current=false
    setPending(exact);setBusy(true);setMessage('')
    try{
      const item=await uploadMedia(ctx,exact)
      if(!alive.current)return
      confirmed=true
      const observed=await loadHistory(item.media_id)
      if(!alive.current)return
      setReview(null);setResults([]);setSelected([])
      if(exact.mode==='usages'&&exact.previous&&imageRepresentation(item))await loadUsages(exact.previous,item)
      if(!alive.current)return
      closeFocus.current='heading'
      setPending(null);clearUpload();setMode('version');setUploadOpen(false)
      setMessage(observed?.head_revision!==item.source_id?(imageRepresentation(item)?'media_ready_other_head':'media_failed_other_head'):(imageRepresentation(item)?'media_ready':'media_processing_failed'))
    }catch(error){
      if(alive.current){
        if(uploadRejected(error)&&!retrying&&!confirmed){closeFocus.current='heading';setPending(null);setMessage('upload_rejected')}
        else setMessage(failureMessage(error,'upload_uncertain'))
      }
    }finally{if(alive.current)setBusy(false)}
  }
  function submit(e:FormEvent){
    e.preventDefault()
    if(!file||pending||busy||batch||(!asset&&mode!=='independent'))return
    if(mode!=='independent'&&!history)return
    void upload({media_id:mode==='independent'?crypto.randomUUID():asset!,source_id:crypto.randomUUID(),expected_head:mode==='independent'?null:history!.head_revision,file,filename:mode==='independent'?filename:file.name,mode,previous:mode==='usages'?head||null:null})
  }
  async function retry(item:MediaItem){
    setBusy(true);setMessage('')
    try{
      const prepared=await prepareMedia(ctx,item,imageRepresentation(item))
      if(!alive.current)return
      const replace=(row:MediaItem)=>row.source_id===prepared.source_id?prepared:row
      setLibrary(old=>old&&({...old,items:old.items.map(replace)}))
      setHistory(old=>old&&({...old,versions:{...old.versions,items:old.versions.items.map(replace)}}))
      setMessage(prepared.optimizing?'':prepared.processing_error||'media_ready')
    }catch(error){if(alive.current)setMessage(failureMessage(error,'media_prepare_unconfirmed'))}finally{if(alive.current)setBusy(false)}
  }
  async function update(exact:UsageRequest){
    memory.discard.current=false
    setBatch(exact);setBusy(true);setMessage('')
    try{
      const response=await request<UsageResult[]>(action(ctx,'media-update-usages'),ctx,exact)
      if(!alive.current)return
      if(!Array.isArray(response)||response.length!==exact.selections.length||response.some((row,index)=>row.content_id!==exact.selections[index].content_id||(row.outcome?.receipt&&(row.outcome.receipt.content_id!==row.content_id||row.outcome.receipt.operation_id!==exact.selections[index].operation_id))))throw new Error('uncertain_batch')
      setResults(response)
      if(response.every(row=>row.status!=='unconfirmed')){setBatch(null);setSelected([])}
      setMessage('media_usage_results')
    }catch(error){if(alive.current)setMessage(failureMessage(error,'media_usage_uncertain'))}finally{if(alive.current)setBusy(false)}
  }
  const blocked=busy||!!pending||!!batch
  const number=(value:number)=>new Intl.NumberFormat(locale).format(value)
  const arrow=<ArrowLeft size={16} aria-hidden="true" className="rtl:rotate-180"/>
  const uploadButton=<button type="button" className={primary} disabled={blocked} onClick={openUpload}><Plus size={17} aria-hidden="true"/>{t('upload_media')}</button>
  const preparation=(item:MediaItem)=>(!imageRepresentation(item)||item.format!=='svg')&&<button type="button" className={secondary} disabled={blocked||item.optimizing} onClick={()=>void retry(item)}><RefreshCw size={15} aria-hidden="true"/>{t(imageRepresentation(item)?'media_regenerate':'prepare_media')}</button>
  const versionTile=(item:MediaItem)=><MediaTile key={item.source_id} ctx={ctx} item={item} t={t} locale={locale} detail>
    <OriginalDownload ctx={ctx} item={item} t={t}/>{preparation(item)}
    {head&&imageRepresentation(head)&&item.source_id!==head.source_id&&<button type="button" className={secondary} disabled={blocked} onClick={()=>void inspectUsages(item,head)}>{t('review_media_usages')}</button>}
  </MediaTile>
  return <div className="space-y-4">
    {asset?<section className={panel+' space-y-4'}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <button type="button" className={secondary} disabled={blocked} onClick={backToLibrary}>{arrow}{t('back_to_media')}</button>
          <h2 ref={heading} tabIndex={-1} dir="auto" className="break-words text-xl font-semibold">{head?.filename||t('media_versions')}</h2>
          <p className="admin-muted text-sm">{t('media_version_help')}</p>
        </div>
        <div className="flex flex-wrap gap-2">{uploadButton}<button type="button" className={secondary} disabled={blocked} onClick={()=>void refreshVersions()}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button></div>
      </div>
      {head&&<div className="grid gap-4 sm:grid-cols-[minmax(0,12rem)_minmax(0,1fr)] sm:items-start">
        <MediaPreview key={head.source_id} ctx={ctx} item={head} t={t}/>
        <div className="min-w-0 space-y-3">
          <div className="flex flex-wrap gap-2"><Status>{t('media_reviewed_version')}</Status><MediaStatus item={head} t={t}/></div>
          <p className="admin-muted text-sm"><bdi>{head.format.toUpperCase()}</bdi> · <bdi>{fileSize(head.byte_count,locale)}</bdi>{imageRepresentation(head)&&<> · <bdi>{head.width} × {head.height}</bdi></>}</p>
          <MediaOutputs item={head} t={t} locale={locale}/>
          <p className="text-sm">{t('media_private_original')}</p>
          <div className="flex flex-wrap gap-2"><OriginalDownload ctx={ctx} item={head} t={t}/>{preparation(head)}</div>
          <details className="text-xs admin-muted"><summary>{t('details')}</summary><dl className="mt-2 space-y-1"><dt>{t('media_asset_id')}</dt><dd className="break-all"><bdi>{head.media_id}</bdi></dd><dt>{t('media_source_id')}</dt><dd className="break-all"><bdi>{head.source_id}</bdi></dd></dl></details>
        </div>
      </div>}
    </section>:<>
      <PageActions>{uploadButton}<button type="button" className={secondary} disabled={libraryBusy} onClick={()=>void refreshLibrary()}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button></PageActions>
      <h2 ref={heading} tabIndex={-1} className="sr-only">{t('media_library')}</h2>
    </>}
    {!uploadOpen&&<WorkspaceFeedback message={message} t={t}/>}
    {busy&&!uploadOpen&&<p role="status" className="admin-notice text-sm">{t('loading_editorial')}</p>}
    {pending&&!uploadOpen&&<div className="admin-notice admin-notice-warning space-y-2">
      {!busy&&<p>{t('upload_uncertain')}</p>}<p className="break-words font-medium" dir="auto">{pending.filename}</p>
      <button ref={resumeUpload} className={primary} type="button" onClick={openUpload}>{t('media_resume_upload')}</button>
    </div>}
    {batch&&<div className="admin-notice admin-notice-warning space-y-2"><p>{t('media_usage_uncertain')}</p><button className={primary} type="button" disabled={busy} onClick={()=>void update(batch)}>{t('retry_exact')}</button></div>}

    {asset&&review&&<section className={panel+' space-y-4'} aria-label={t('review_media_usages')}>
      <div className="space-y-1"><h2 className="text-lg font-semibold">{t('review_media_usages')}</h2><p className="admin-muted text-sm">{t('media_usage_help')}</p></div>
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="min-w-0 space-y-2"><h3 className="text-sm font-semibold">{t('media_usage_from')}</h3><MediaTile ctx={ctx} item={review.from} t={t} locale={locale} detail><OriginalDownload ctx={ctx} item={review.from} t={t}/></MediaTile></div>
        <div className="min-w-0 space-y-2"><h3 className="text-sm font-semibold">{t('media_usage_to')}</h3><MediaTile ctx={ctx} item={review.to} t={t} locale={locale} detail><OriginalDownload ctx={ctx} item={review.to} t={t}/></MediaTile></div>
      </div>
      <div className="divide-y divide-slate-200">
        {review.rows.items.map(row=><div key={row.content_id} className="space-y-1 py-3">
          <label className="flex items-start gap-3"><input type="checkbox" className="mt-1 size-4 shrink-0" disabled={blocked} checked={selected.some(s=>s.content_id===row.content_id)} onChange={e=>{memory.discard.current=false;setSelected(old=>e.target.checked?[...old,{content_id:row.content_id,expected_head:row.expected_head,operation_id:crypto.randomUUID()}]:old.filter(s=>s.content_id!==row.content_id))}}/>
            <span className="min-w-0 flex-1 space-y-1"><span dir="auto" className="block break-words font-medium">{row.title}</span><bdi className="block break-all text-xs admin-muted">{row.route}</bdi><span className="flex flex-wrap gap-1.5"><Status>{t(row.active_revision?'media_has_public_version':'draft')}</Status>{row.lock_owner&&<Status tone="warning">{t('editing_lock')}</Status>}</span></span>
          </label>
          <details className="ps-7 text-xs admin-muted"><summary>{t('details')}</summary><p className="break-all"><bdi>{row.expected_head}</bdi>{row.lock_owner&&<> · <bdi>{row.lock_owner}</bdi></>}</p></details>
        </div>)}
      </div>
      {!review.rows.items.length&&<Empty>{t('no_media_usages')}</Empty>}
      {review.rows.next&&<button type="button" className={secondary} disabled={blocked} onClick={()=>void inspectUsages(review.from,review.to,review.rows.next!)}>{t('next_page')}</button>}
      <div className="flex flex-wrap items-center gap-2"><button type="button" className={primary} disabled={blocked||!selected.length} onClick={()=>{if(window.confirm(t('media_usage_confirm')))void update({media_id:review.from.media_id,from_source:review.from.source_id,to_source:review.to.source_id,selections:selected})}}>{t('update_selected_usages')} ({number(selected.length)})</button>
        <button type="button" className={secondary} disabled={blocked} onClick={()=>void inspectUsages(review.from,review.to)}>{t('refresh_review')}</button>
        <button type="button" className={secondary} disabled={blocked} onClick={()=>{if(!selected.length||window.confirm(t('discard_unsaved'))){setReview(null);setSelected([]);setResults([]);setMessage('')}}}>{t('close')}</button>
      </div>
      {results.length>0&&<section className="space-y-2 border-t border-slate-200 pt-3" aria-label={t('media_usage_outcomes')}>
        <h3 className="font-semibold">{t('media_usage_outcomes')}</h3>
        {results.map(row=>{const reviewed=review.rows.items.find(item=>item.content_id===row.content_id),label=row.outcome?.status==='saved'?'draft_saved':row.outcome?.status||row.status;return <div key={row.content_id} className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-slate-200 p-3 text-sm">
          <div className="min-w-0 space-y-1"><p className="break-words font-medium" dir="auto">{reviewed?.title||row.content_id}</p><Status tone={row.outcome?.receipt?'success':row.status==='unconfirmed'?'warning':row.status==='failed'?'danger':'neutral'}>{t(label)}</Status></div>
          {row.outcome?.receipt&&<Link className={secondary} href={address(ctx,{view:contentKinds[reviewed?.kind??'post'].view,content:row.content_id,revision:row.outcome.receipt.revision_id})}>{t('open_revision')}</Link>}
        </div>})}
        <Link className={secondary} href={address(ctx,{view:'publication'})}>{t('review_publication')}</Link>
      </section>}
    </section>}

    {asset&&history?<section className={panel+' space-y-3'}>
      <h2 className="text-lg font-semibold">{t('media_versions')}</h2>
      <p className="admin-muted text-sm">{t('media_versions_help')}</p>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">{history.versions.items.filter(item=>item.source_id!==history.head_revision).map(versionTile)}</div>
      {history.versions.items.every(item=>item.source_id===history.head_revision)&&!history.versions.next&&<Empty>{t('media_no_earlier_versions')}</Empty>}
      {history.versions.next&&<button type="button" className={secondary} disabled={blocked} onClick={()=>void refreshVersions(history.versions.next!)}>{t('next_page')}</button>}
    </section>:!asset&&<section className="admin-library space-y-3" aria-label={t('media_library')}>
      {libraryBusy&&<p role="status" className="admin-notice text-sm">{t('loading_editorial')}</p>}
      {libraryError&&<div className="admin-notice admin-notice-warning space-y-2" role="status"><p>{t(libraryError)}</p>{library&&<p>{t('media_previous_list')}</p>}<button type="button" className={secondary} disabled={libraryBusy} onClick={()=>void refreshLibrary()}>{t('overview_refresh')}</button></div>}
      {library&&library.items.length>0&&<div className="admin-media-grid">{library.items.map(item=><MediaTile key={item.media_id} ctx={ctx} item={item} t={t} locale={locale}>
        <button type="button" className={secondary} disabled={blocked} onClick={()=>void openAsset(item)}><Layers size={16} aria-hidden="true"/>{t('media_manage')}</button>
        <OriginalDownload ctx={ctx} item={item} t={t}/>{preparation(item)}
      </MediaTile>)}</div>}
      {!libraryBusy&&!libraryError&&library?.items.length===0&&<div className={panel+' flex flex-col items-center gap-3 py-10 text-center'}><Images size={32} className="admin-muted" aria-hidden="true"/><h3 className="font-semibold">{t('media_empty')}</h3><p className="admin-muted text-sm">{t('media_help')}</p><button type="button" className={primary} disabled={blocked} onClick={openUpload}><Plus size={17} aria-hidden="true"/>{t('upload_media')}<span className="sr-only"> · {t('media_library')}</span></button></div>}
      {library?.next&&<Link className={secondary} href={address(ctx,{view:'media',after:library.next})}>{t('next_page')}</Link>}
      {cursor&&<Link className={secondary} href={address(ctx,{view:'media'})}>{t('media_first_page')}</Link>}
    </section>}

    {uploadOpen&&<ReviewDialog title={t('upload_media')} close={closeUpload}>
      <p className="admin-muted text-sm">{t('media_help')}</p>
      <WorkspaceFeedback message={message} t={t}/>
      {asset&&history&&!pending&&<fieldset className="space-y-2" disabled={blocked}>
        <legend className="mb-2 text-sm font-semibold">{t('media_upload_choice')}</legend>
        {(['version','usages','independent'] as const).map(value=><label key={value} className={'flex items-start gap-3 rounded-lg border p-3 '+(mode===value?'border-emerald-700 bg-emerald-50':'border-slate-200')}>
          <input className="mt-1 size-4 shrink-0" type="radio" name="media-mode" checked={mode===value} onChange={()=>setMode(value)}/>
          <span className="min-w-0"><span className="block text-sm font-semibold">{t('media_mode_'+value)}</span><span className="admin-muted block text-xs">{t('media_mode_'+value+'_help')}</span></span>
        </label>)}
      </fieldset>}
      {asset&&head&&mode!=='independent'&&!pending&&<div className="admin-notice flex flex-wrap items-center justify-between gap-2 text-sm"><div className="min-w-0"><p className="admin-muted text-xs">{t('media_reviewed_version')}</p><p className="break-words font-medium" dir="auto">{head.filename}</p><details className="text-xs admin-muted"><summary>{t('details')}</summary><bdi className="break-all">{head.source_id}</bdi></details></div><button className={secondary} type="button" disabled={blocked} onClick={()=>void refreshVersions()}>{t('overview_refresh')}</button></div>}
      {pending?<div className="admin-notice admin-notice-warning space-y-2">
        <p className="font-semibold">{t('media_retained_upload')}</p><p className="break-words" dir="auto">{pending.filename}</p><p className="text-xs"><bdi>{fileSize(pending.file.size,locale)}</bdi> · {t('media_mode_'+pending.mode)}</p>
        <details className="text-xs"><summary>{t('details')}</summary><p className="break-all"><bdi>{pending.media_id}</bdi> / <bdi>{pending.source_id}</bdi></p>{pending.expected_head&&<p className="break-all"><bdi>{pending.expected_head}</bdi></p>}</details>
        <div className="flex flex-wrap justify-end gap-2"><button className={secondary} type="button" onClick={closeUpload}>{t('close')}</button><button className={primary} type="button" disabled={busy} onClick={()=>void upload(pending)}>{t('retry_exact')}</button></div>
      </div>:<form className="space-y-4" onSubmit={submit}>
        <UploadFields t={t} locale={locale} file={file} filename={filename} rename={mode==='independent'} blocked={blocked} close={closeUpload}
          choose={next=>{memory.discard.current=false;setFile(next);setFilename(next?.name||'')}} setFilename={setFilename}/>
      </form>}
      {busy&&<p role="status" className="admin-muted text-sm">{t('loading_editorial')}</p>}
    </ReviewDialog>}
  </div>
}
