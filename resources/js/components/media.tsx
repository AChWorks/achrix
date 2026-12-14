// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef,useState,type ReactNode} from 'react'
import {Download,File,ImageOff,Layers,RefreshCw} from 'lucide-react'
import {Empty,Status,primary,secondary,panel,inputClass,WorkspaceFeedback} from './admin'
import {formattedDate} from './content-state'
import {useAlive} from './admin-hooks'
import {action,request,failureMessage,type Workspace} from '../workspace'
import type {Translate} from '../language'

export type MediaItem={media_id:string;source_id:string;filename:string;format:string;byte_count:number;created_at:string;processing_error:string|null;width:number|null;height:number|null}
export type CursorPage<T>={items:T[];next:string|null}
export type MediaHistory={head_revision:string;versions:CursorPage<MediaItem>}

// The existing backend admits PNG/JPEG and prepares an image representation.
// Keep the image-specific metadata and rendering at this boundary rather than
// treating the library's asset identity, upload choices or versions as images.
export function appendCursorRows<T>(previous:T[],next:T[],identity:(item:T)=>string){
  const seen=new Set(previous.map(identity))
  return [...previous,...next.filter(item=>{const key=identity(item);if(seen.has(key))return false;seen.add(key);return true})]
}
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
export const supportedMediaAccept='image/png,image/jpeg'
export function imageRepresentation(item:MediaItem){
  return (item.format==='png'||item.format==='jpeg')&&item.width!==null&&item.height!==null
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
  return imageRepresentation(item)?<Status tone="success">{t('media_prepared')}</Status>:
    item.processing_error?<Status tone="danger">{t('media_preparation_failed')}</Status>:<Status tone="warning">{t('media_pending')}</Status>
}
export function MediaTile({ctx,item,t,locale,detail=false,current=false,children}:{ctx:Workspace;item:MediaItem;t:Translate;locale:string;detail?:boolean;current?:boolean;children?:ReactNode}){
  return <article aria-label={item.filename} className="admin-card flex min-w-0 flex-col gap-3 p-3 sm:p-4">
    <MediaPreview key={item.source_id} ctx={ctx} item={item} t={t}/>
    <div className="min-w-0 space-y-1.5">
      <h3 dir="auto" className="break-words text-sm font-semibold">{item.filename}</h3>
      <p className="admin-muted text-xs"><bdi>{item.format.toUpperCase()}</bdi> · <bdi>{fileSize(item.byte_count,locale)}</bdi>
        {imageRepresentation(item)&&<> · <bdi>{item.width} × {item.height}</bdi></>}
      </p>
      <div className="flex flex-wrap items-center gap-1.5"><MediaStatus item={item} t={t}/>{current&&<Status>{t('current_media_head')}</Status>}</div>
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

// The editor picker is intentionally image-specific. It proposes an exact
// ready reference without making the document or a publication mutation.
export function MediaPicker({ctx,t,locale,onSelect,close}:{ctx:Workspace;t:Translate;locale:string;onSelect:(item:MediaItem,alt:string)=>void;close:()=>void}){
  const alive=useAlive()
  const [rows,setRows]=useState<CursorPage<MediaItem>|null>(null),[selected,setSelected]=useState<MediaItem|null>(null),[alt,setAlt]=useState(''),[error,setError]=useState('')
  const [busy,setBusy]=useState(false),[versions,setVersions]=useState<MediaHistory|null>(null),[asset,setAsset]=useState<string|null>(null)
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
  useEffect(()=>{void load()},[])
  const items=asset?versions?.versions.items:rows?.items
  return <section className={panel+' space-y-3'} aria-label={t('select_media')}>
    <div className="flex flex-wrap items-center justify-between gap-2"><h2 className="font-semibold">{t('select_media')}</h2><button className={secondary} type="button" onClick={close}>{t('close')}</button></div>
    <WorkspaceFeedback message={error} t={t}/>
    {asset&&<button type="button" className={secondary} disabled={busy} onClick={()=>{setVersions(null);setAsset(null);setError('')}}>{t('back_to_media')}</button>}
    {busy&&<p role="status" className="admin-muted text-sm">{t('loading_editorial')}</p>}
    {error&&<button type="button" className={secondary} disabled={busy} onClick={()=>void (asset?loadVersions(asset):load())}>{t('overview_refresh')}</button>}
    {items&&<div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">{items.map(item=><MediaTile key={item.source_id} ctx={ctx} item={item} t={t} locale={locale} detail={!!asset} current={!!asset&&item.source_id===versions?.head_revision}>
      <button type="button" className={secondary} disabled={!imageRepresentation(item)||busy} aria-pressed={selected?.source_id===item.source_id} onClick={()=>{setSelected(item);setAlt('')}}>{t('select_media')}</button>
      {!asset&&<button type="button" className={secondary} disabled={busy} onClick={()=>{setVersions(null);void loadVersions(item.media_id)}}><Layers size={16} aria-hidden="true"/>{t('media_versions')}</button>}
    </MediaTile>)}</div>}
    {!busy&&!error&&items?.length===0&&<Empty>{t('no_ready_media')}</Empty>}
    {asset?versions?.versions.next&&<button type="button" disabled={busy} className={secondary} onClick={()=>void loadVersions(asset,versions.versions.next!)}>{t('next_page')}</button>:rows?.next&&<button type="button" disabled={busy} className={secondary} onClick={()=>void load(rows.next!)}>{t('next_page')}</button>}
    {selected&&<form className="space-y-3 border-t border-slate-200 pt-3" onSubmit={e=>{e.preventDefault();onSelect(selected,alt)}}>
      <p className="text-sm font-semibold" dir="auto">{selected.filename}</p>
      <details className="text-xs admin-muted"><summary>{t('details')}</summary><bdi className="break-all">{selected.source_id}</bdi></details>
      <label className="block space-y-1 text-sm">{t('alt_text')}<input className={inputClass} dir="auto" value={alt} onChange={e=>setAlt(e.target.value)}/></label>
      <p className="admin-muted text-xs">{t('alt_help')}</p><button className={primary}>{t('insert_media')}</button>
    </form>}
  </section>
}
