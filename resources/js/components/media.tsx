// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef,useState,type ReactNode} from 'react'
import {Download,File,FilePlus,Upload,ImageOff,Layers,RefreshCw} from 'lucide-react'
import {ReviewDialog,Empty,Status,primary,secondary,inputClass,WorkspaceFeedback} from './admin'
import {formattedDate} from './content-state'
import {useAlive} from './admin-hooks'
import {action,request,RequestFailure,sessionIssue,failureMessage,appendCursorRows,type Workspace} from '../workspace'
import type {Translate} from '../language'

export type MediaItem={media_id:string;source_id:string;filename:string;format:string;byte_count:number;created_at:string;processing_error:string|null;optimizing:boolean;optimization_failed:boolean;outputs:{format:string;width:number;height:number;byte_count:number}[];width:number|null;height:number|null}
export type CursorPage<T>={items:T[];next:string|null}
export type MediaHistory={head_revision:string;versions:CursorPage<MediaItem>}

// Keep the image-specific metadata and rendering at this boundary rather than
// treating the library's asset identity, upload choices or versions as images.
export async function readMediaHistory(ctx:Workspace,media:string,previous:MediaHistory|null,after?:string){
  let value=await request<MediaHistory>(action(ctx,'media-history',{media,after}),ctx)
  // A changed head invalidates the paginated observation, not an exact
  // source that the operator already reviewed for a mutation.
  if(after&&previous?.head_revision!==value.head_revision){
    value=await request<MediaHistory>(action(ctx,'media-history',{media}),ctx);after=undefined
  }
  if(value.versions.items.some(item=>item.media_id!==media)||(!after&&!value.versions.items.some(item=>item.source_id===value.head_revision)))throw new Error('unexpected_media_history')
  return {...value,versions:{items:after?appendCursorRows(previous?.versions.items||[],value.versions.items,item=>item.source_id):value.versions.items,next:value.versions.next}}
}
export const supportedMediaAccept='image/png,image/jpeg,image/webp,image/avif,image/svg+xml'
export function imageRepresentation(item:MediaItem){
  return item.width!=null&&item.height!=null
}
export function mediaUrl(ctx:Workspace,item:MediaItem,kind='media-image'){
  return action(ctx,kind,{media:item.media_id,source:item.source_id})
}
export function fileSize(bytes:number,locale:string){
  const units=['byte','kilobyte','megabyte','gigabyte','terabyte']
  let size=bytes,unit=0
  while(size>=1000&&unit<units.length-1){size/=1000;unit++}
  return new Intl.NumberFormat(locale,{style:'unit',unit:units[unit],unitDisplay:'short',maximumFractionDigits:unit?1:0}).format(size)
}
export function MediaPreview({ctx,item,t}:{ctx:Workspace;item:MediaItem;t:Translate}){
  const [failed,setFailed]=useState(false)
  const preview=useRef<HTMLDivElement>(null)
  const prepared=imageRepresentation(item),unavailable=prepared&&failed
  useEffect(()=>setFailed(false),[ctx.site,item.source_id,item.width,item.height])
  // Transport failure does not invalidate a prepared source. Retry only
  // its exact private image URL, and keep focus in the preview when the
  // recovery button is replaced by the image.
  return <div ref={preview} role="group" aria-label={t('media_preview')} tabIndex={-1} className={'overflow-hidden rounded-md bg-slate-100 '+(prepared&&!unavailable?'flex aspect-[4/3] items-center justify-center':'grid grid-cols-1 place-items-center before:col-start-1 before:row-start-1 before:aspect-[4/3] before:w-full before:content-[\'\']')}>
    {prepared&&!unavailable?<img loading="lazy" alt="" src={mediaUrl(ctx,item)} className="size-full object-contain" onError={()=>setFailed(true)}/>:<div className="col-start-1 row-start-1 flex min-w-0 max-w-full flex-col items-center gap-2 p-3 text-center text-sm admin-muted">
      {unavailable?<ImageOff size={30} aria-hidden="true"/>:<File size={30} aria-hidden="true"/>}
      <span role="status">{t(unavailable?'media_preview_unavailable':item.processing_error?'media_preparation_failed':'media_preview_not_ready')}</span>
      {unavailable&&<button className={secondary} type="button" onClick={()=>{preview.current?.focus({preventScroll:true});setFailed(false)}}><RefreshCw size={15} aria-hidden="true"/>{t('media_retry_preview')}</button>}
    </div>}
  </div>
}
export function MediaStatus({item,t}:{item:MediaItem;t:Translate}){
  if(item.optimizing)return imageRepresentation(item)?<Status tone="success">{t('daily_ready_optimizing')}</Status>:<Status>{t('media_pending')}</Status>
  if(item.optimization_failed)return <Status tone="warning">{t('media_optimization_failed')}</Status>
  if(item.processing_error==='media_svg_unavailable'||item.processing_error==='media_animation_unavailable')return <Status tone="warning">{t(item.processing_error)}</Status>
  return imageRepresentation(item)?<Status tone="success">{t('media_prepared')}</Status>:
    item.processing_error?<Status tone="danger">{t('media_preparation_failed')}</Status>:<Status tone="warning">{t('media_pending')}</Status>
}
export function MediaOutputs({item,t,locale}:{item:MediaItem;t:Translate;locale:string}){
  if(!item.outputs.length)return null
  return <details className="text-xs admin-muted">
        <summary className="cursor-pointer">{t('media_outputs')} · {item.outputs.length} · <bdi>{fileSize(item.outputs.reduce((n,o)=>n+o.byte_count,0),locale)}</bdi></summary>
        <ul className="mt-2 space-y-1">{item.outputs.map(o=><li key={o.format+o.width}><bdi>{o.format.toUpperCase()} · {o.width} × {o.height} · {fileSize(o.byte_count,locale)}</bdi></li>)}</ul>
      </details>
}
export function MediaTile({ctx,item,t,locale,detail=false,current=false,children}:{ctx:Workspace;item:MediaItem;t:Translate;locale:string;detail?:boolean;current?:boolean;children?:ReactNode}){
  return <article aria-label={item.filename} className="admin-card admin-asset">
    <MediaPreview key={item.source_id} ctx={ctx} item={item} t={t}/>
    <div className="min-w-0 space-y-1.5">
      <h3 dir="auto" className="break-words text-sm font-semibold">{item.filename}</h3>
      <p className="admin-muted text-xs"><bdi>{item.format.toUpperCase()}</bdi> · <bdi>{fileSize(item.byte_count,locale)}</bdi>
        {imageRepresentation(item)&&<> · <bdi>{item.width} × {item.height}</bdi></>}
      </p>
      <div className="flex flex-wrap items-center gap-1.5"><MediaStatus item={item} t={t}/>{current&&<Status>{t('current_media_head')}</Status>}</div>
      <MediaOutputs item={item} t={t} locale={locale}/>
      <p className="admin-muted text-xs">{t('media_private_original')}</p>
      {detail&&<details className="text-xs admin-muted">
        <summary className="cursor-pointer font-medium">{t('details')}</summary>
        <dl className="mt-2 space-y-1">
          <dt>{t('editor_saved_at')}</dt><dd><time dateTime={item.created_at}>{formattedDate(item.created_at,locale)}</time></dd>
          <dt>{t('media_exact_size')}</dt><dd><bdi>{new Intl.NumberFormat(locale).format(item.byte_count)} B</bdi></dd>
          <dt>{t('media_source_id')}</dt><dd className="break-all"><bdi>{item.source_id}</bdi></dd>
          {item.processing_error&&<><dt>{t('media_preparation_failed')}</dt><dd>{t(item.processing_error)}</dd></>}
        </dl>
      </details>}
    </div>
    {children&&<div className="mt-auto flex flex-wrap items-center gap-2">{children}</div>}
  </article>
}
export function OriginalDownload({ctx,item,t}:{ctx:Workspace;item:MediaItem;t:Translate}){
  return <a className={secondary} href={mediaUrl(ctx,item,'media-original')}><Download size={16} aria-hidden="true"/>{t('download_original')}</a>
}

export type MediaUpload={media_id:string;source_id:string;expected_head:string|null;file:File;filename:string}
export function uploadRejected(error:unknown){return error instanceof RequestFailure&&!sessionIssue(error)&&[400,409,413,422].includes(error.status)}
export async function uploadMedia(ctx:Workspace,exact:MediaUpload){
  const data=new FormData()
  data.append('media_id',exact.media_id)
  data.append('source_id',exact.source_id)
  data.append('file',exact.file)
  data.append('filename',exact.filename)
  if(exact.expected_head)data.append('expected_head',exact.expected_head)
  const item=await request<MediaItem>(action(ctx,'media-upload'),ctx,data)
  if(item.media_id!==exact.media_id||item.source_id!==exact.source_id)throw new Error('unknown_upload')
  return item
}
export function UploadFields({t,locale,file,filename,rename,blocked,choose,setFilename,close}:{
  t:Translate;locale:string;file:File|null;filename:string;rename:boolean;blocked:boolean
  choose:(file:File|null)=>void;setFilename:(name:string)=>void;close:()=>void
}){
  return <>
    <label className="block space-y-1.5 text-sm font-medium">{t('media_choose_file')}<input type="file" accept={supportedMediaAccept} disabled={blocked} className={inputClass} onChange={e=>choose(e.target.files?.[0]||null)}/></label>
    {file&&<div className="admin-notice space-y-1 text-sm"><p className="admin-muted text-xs">{t('media_selected_file')}</p><p className="break-words" dir="auto">{file.name} · <bdi>{fileSize(file.size,locale)}</bdi></p></div>}
    {rename&&file&&<label className="block space-y-1.5 text-sm font-medium">{t('media_filename')}<input className={inputClass} dir="auto" required disabled={blocked} value={filename} onChange={e=>setFilename(e.target.value)}/></label>}
    <div className="flex flex-wrap justify-end gap-2"><button className={secondary} type="button" disabled={blocked} onClick={close}>{t('editor_cancel')}</button><button className={primary} disabled={!file||blocked||(rename&&!filename.trim())}><FilePlus size={17} aria-hidden="true"/>{t('upload_media')}</button></div>
  </>
}

// The editor picker is intentionally image-specific. It proposes an exact
// ready reference without making the document or a publication mutation.
export async function prepareMedia(ctx:Workspace,item:Pick<MediaItem,'media_id'|'source_id'>,regenerate=false){
  const prepared=await request<MediaItem>(action(ctx,regenerate?'media-regenerate':'media-prepare'),ctx,{media_id:item.media_id,source_id:item.source_id})
  if(prepared.media_id!==item.media_id||prepared.source_id!==item.source_id)throw new Error('unknown_preparation')
  return prepared
}
export type PickerUpload=MediaUpload & {prepare?:boolean}
export type UploadDraft=Pick<MediaUpload,'file'|'filename'>
export function MediaPicker({ctx,t,locale,onSelect,close,pending,retain,unsent,stage,decorative=false,allowUpload=true}:{allowUpload?:boolean;decorative?:boolean;unsent:UploadDraft|null;stage:(draft:UploadDraft|null)=>void;pending:PickerUpload|null;retain:(upload:PickerUpload|null)=>void;ctx:Workspace;t:Translate;locale:string;onSelect:(item:MediaItem,alt:string)=>void;close:()=>void}){
  const alive=useAlive()
  const [rows,setRows]=useState<CursorPage<MediaItem>|null>(null),[selected,setSelected]=useState<MediaItem|null>(null),[alt,setAlt]=useState(''),[error,setError]=useState('')
  const [busy,setBusy]=useState(false),[versions,setVersions]=useState<MediaHistory|null>(null),[asset,setAsset]=useState<string|null>(null)
  const canUpload=ctx.can_media&&allowUpload
  const [uploading,setUploading]=useState(canUpload&&(!!pending||!!unsent))
  const file=unsent?.file??null,filename=unsent?.filename??''
  async function upload(exact:PickerUpload){
    if(busy||!canUpload)return
    setBusy(true);setError('');retain(exact)
    try{
      const item=exact.prepare?await prepareMedia(ctx,exact):await uploadMedia(ctx,exact)
      if(!alive.current)return
      if(!imageRepresentation(item)){
        retain({...exact,prepare:true});stage(null);setError('media_processing_failed');return
      }
      retain(null);stage(null);setUploading(false)
      setRows(null)
      setSelected(item);setAlt('')
    }catch(error){
      if(!alive.current)return
      if(!pending&&uploadRejected(error)){retain(null);setError('upload_rejected')}
      else setError(failureMessage(error,exact.prepare?'media_prepare_unconfirmed':'upload_uncertain'))
    }finally{if(alive.current)setBusy(false)}
  }
  async function load(after?:string){
    setBusy(true);setError('')
    try{const result=await request<CursorPage<MediaItem>>(action(ctx,'media-ready-list',{after}),ctx)
      if(alive.current)setRows(old=>({items:after?appendCursorRows(old?.items||[],result.items,item=>item.media_id):result.items,next:result.next}))
    }catch(error){if(alive.current)setError(failureMessage(error,'media_read_failed'))}finally{if(alive.current)setBusy(false)}
  }
  async function loadVersions(media:string,after?:string){
    setBusy(true);setError('');setAsset(media)
    try{const value=await readMediaHistory(ctx,media,versions,after)
      if(alive.current)setVersions(value)
    }catch(error){if(alive.current)setError(failureMessage(error,'media_read_failed'))}finally{if(alive.current)setBusy(false)}
  }
  // A retained upload must not depend on a library request. In particular,
  // Escape, cancel and exact retry remain available while offline.
  useEffect(()=>{if(!uploading&&!selected&&!rows&&!error)void load()},[uploading,selected])
  const items=asset?versions?.versions.items:rows?.items
  if(uploading&&canUpload)return <ReviewDialog title={t('upload_media')} close={close}>
    <div className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-3">
      <p className="admin-muted">{t('media_help')}</p>
      <button className={secondary} type="button" onClick={close}>{t('close')}</button>
    </div>
    {error!=='upload_uncertain'&&<WorkspaceFeedback message={error} t={t}/>}
    {pending?<div className="space-y-3">
      <p dir="auto">{pending.filename} · <bdi>{fileSize(pending.file.size,locale)}</bdi></p>
      <details><summary>{t('details')}</summary><bdi>{pending.media_id} / {pending.source_id}</bdi></details>
      <p role="status">{t(busy?'loading_editorial':pending.prepare?'media_preparation_failed':'upload_uncertain')}</p>
      <div className="admin-actions"><button type="button" className={secondary} disabled={busy} onClick={()=>{setUploading(false);setError('')}}>{t('back_to_media')}</button>
        <button type="button" className={primary} disabled={busy} onClick={()=>void upload(pending)}>{t(pending.prepare?'prepare_media':'retry_exact')}</button>
        <button type="button" className={secondary} disabled={busy} onClick={()=>{retain(null);stage(null);setError('')}}>{t('editor_cancel')}</button></div>
    </div>:<form className="space-y-4" onSubmit={event=>{
      event.preventDefault()
      if(file&&filename.trim())void upload({media_id:crypto.randomUUID(),source_id:crypto.randomUUID(),expected_head:null,file,filename})
    }}>
      <UploadFields t={t} locale={locale} file={file} filename={filename} rename blocked={busy}
        choose={next=>stage(next?{file:next,filename:next.name}:null)} setFilename={value=>{if(file)stage({file,filename:value})}} close={()=>{stage(null);setUploading(false);setError('')}}/>
    </form>}
  </ReviewDialog>
  return <ReviewDialog wide title={t('select_media')} close={close}>
    <div className="admin-actions">
      {!selected&&!asset&&canUpload&&<button type="button" className={primary} disabled={busy} onClick={()=>{setError('');setUploading(true)}}><Upload size={17} aria-hidden="true"/>{t(pending?'media_resume_upload':'upload_media')}</button>}
      <button className={secondary} type="button" onClick={close}>{t('close')}</button>
    </div>
    <WorkspaceFeedback message={error} t={t}/>
    {!selected&&asset&&<button type="button" className={secondary} disabled={busy} onClick={()=>{setVersions(null);setAsset(null);setError('')}}>{t('back_to_media')}</button>}
    {busy&&<p role="status" className="admin-muted text-sm">{t('loading_editorial')}</p>}
    {error&&<button type="button" className={secondary} disabled={busy} onClick={()=>void (asset?loadVersions(asset):load())}>{t('overview_refresh')}</button>}
    {!selected&&items&&<div className="admin-media-grid">{items.map(item=><MediaTile key={item.source_id} ctx={ctx} item={item} t={t} locale={locale} detail={!!asset} current={!!asset&&item.source_id===versions?.head_revision}>
      <button type="button" className={secondary} disabled={!imageRepresentation(item)||busy} onClick={()=>{setSelected(item);setAlt('')}}>{t('select_media')}</button>
      {!asset&&ctx.can_media&&<button type="button" className={secondary} disabled={busy} onClick={()=>{setVersions(null);void loadVersions(item.media_id)}}><Layers size={16} aria-hidden="true"/>{t('media_versions')}</button>}
    </MediaTile>)}</div>}
    {!selected&&!busy&&!error&&items?.length===0&&<Empty>{t('no_ready_media')}</Empty>}
    {!selected&&(asset?versions?.versions.next&&<button type="button" disabled={busy} className={secondary} onClick={()=>void loadVersions(asset,versions.versions.next!)}>{t('next_page')}</button>:rows?.next&&<button type="button" disabled={busy} className={secondary} onClick={()=>void load(rows.next!)}>{t('next_page')}</button>)}
    {selected&&<form className="space-y-3 border-t border-slate-200 pt-3" onSubmit={e=>{e.preventDefault();if(!busy&&imageRepresentation(selected))onSelect(selected,alt)}}>
      <div className="max-w-48"><MediaPreview ctx={ctx} item={selected} t={t}/></div>
      <p className="text-sm font-semibold" dir="auto">{selected.filename}</p>
      <details className="text-xs admin-muted"><summary>{t('details')}</summary><bdi className="break-all">{selected.source_id}</bdi></details>
      {!decorative&&<><label className="block space-y-1 text-sm">{t('alt_text')}<input autoFocus className={inputClass} dir="auto" value={alt} onChange={e=>setAlt(e.target.value)}/></label>
      <p className="admin-muted text-xs">{t('alt_help')}</p></>}
      <div className="admin-actions"><button type="button" className={secondary} onClick={()=>setSelected(null)}>{t('back_to_media')}</button>
        <button className={primary} disabled={busy||!imageRepresentation(selected)}>{t('insert_media')}</button></div>
    </form>}
  </ReviewDialog>
}
