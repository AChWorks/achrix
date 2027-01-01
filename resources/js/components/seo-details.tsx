// SPDX-License-Identifier: MPL-2.0
import {useState} from 'react'
import type {JSONContent} from '@tiptap/core'
import type {Draft} from '../pages/Editorial'
import type {Translate} from '../language'
import {action,type Workspace} from '../workspace'
import {inputClass,secondary} from './admin'
import {displayRoute,publicUrl} from './content-state'

type ImageRef={mediaId:string;sourceRevision:string;alt:string}
export type Seo={title?:string;description?:string;canonical?:string;noindex?:boolean;socialImage?:ImageRef}
type Props={
  ctx:Workspace;t:Translate;draft:Draft;revision:string|null;editable:boolean
  change:(patch:Seo)=>void;chooseImage:()=>void
}

// Follow the same fallbacks as Document::metadata. No preview image is ever
// fetched from a pasted URL or the public site.
function first<T>(node:JSONContent,pick:(node:JSONContent)=>T|undefined):T|undefined{
  const result=pick(node)
  if(result)return result
  for(const child of node.content||[]){
    const found=first(child,pick)
    if(found)return found
  }
}
function excerpt(node:JSONContent){
  if(node.type==='paragraph')return node.content?.map(n=>n.type==='hardBreak'?' ':n.text).join('').trim().replace(/\s+/g,' ')
}
function preferred(value:string|undefined,address:string){
  try{
    const input=value?.trim()
    if(input&&/[\u0000-\u001f\u007f-\u009f]/.test(input))return null
    const url=new URL(input||address,address)
    if(!['https:','http:'].includes(url.protocol)||url.username||url.password)return null
    return url.href
  }catch{return null}
}
export function SeoDetails(props:Props){
  const [open,setOpen]=useState(false)
  return <details id="editorial-seo" className="space-y-3 text-sm" onToggle={e=>setOpen(e.currentTarget.open)}>
    <summary className="cursor-pointer font-semibold">{props.t('seo_section')}</summary>
    {open&&<SeoFields {...props}/>}
  </details>
}
function SeoFields({ctx,t,draft,revision,editable,change,chooseImage}:Props){
  const attrs=draft.document.attrs
  const seo:Seo=attrs?.seo||{}
  const description=draft.description.trim()?draft.description:first(draft.document,excerpt)||''
  const address=publicUrl(ctx.public_address,draft.route||'/')
  const canonical=preferred(seo.canonical,address)
  const image:ImageRef|undefined=seo.socialImage||attrs?.featuredImage||first(draft.document,n=>n.type==='mediaReference'?n.attrs:undefined)
  const src=image&&(ctx.can_select_media||ctx.can_read&&revision)?action(ctx,ctx.can_select_media?'media-image':'revision-image',{
    media:image.mediaId,source:image.sourceRevision,...(ctx.can_select_media?{}:{content:draft.content_id,revision})
  }):undefined
  return <>
    <p className="admin-muted text-xs">{t('seo_defaults')}</p>
    <label className="block space-y-1">{t('seo_title')}
      <input className={inputClass} dir="auto" value={seo.title??''} placeholder={draft.title} disabled={!editable} onChange={e=>change({title:e.target.value})}/>
    </label>
    <label className="block space-y-1">{t('seo_description')}
      <textarea className={inputClass} rows={3} dir="auto" value={seo.description??''} placeholder={description} disabled={!editable} onChange={e=>change({description:e.target.value})}/>
    </label>
    <div className="space-y-1">
      <label htmlFor="editorial-canonical">{t('seo_canonical')}</label>
      <input id="editorial-canonical" className={inputClass} dir="ltr" value={seo.canonical??''} placeholder={displayRoute(address)} disabled={!editable}
        aria-invalid={canonical===null} aria-describedby="editorial-canonical-help" onChange={e=>change({canonical:e.target.value})}/>
      <p id="editorial-canonical-help" className="admin-muted text-xs" role={canonical===null?'alert':undefined}>{t(canonical===null?'seo_invalid':'seo_canonical_help')}</p>
    </div>
    <div className="space-y-1">
      <label className="flex items-start gap-2"><input className="mt-1" type="checkbox" disabled={!editable} aria-describedby="editorial-noindex-help" checked={!!seo.noindex} onChange={e=>change({noindex:e.target.checked||undefined})}/>{t('seo_noindex')}</label>
      <p id="editorial-noindex-help" className="admin-muted text-xs">{t('seo_indexing_help')}</p>
    </div>
    <div className="space-y-2">
      <h3>{t('seo_image')}</h3>
      <p className="admin-muted text-xs">{t('seo_image_help')}</p>
      {editable&&<div className="flex flex-wrap gap-2">
        {ctx.can_select_media&&<button type="button" className={secondary} aria-haspopup="dialog" onClick={chooseImage}>{t(seo.socialImage?'seo_change_image':'seo_choose_image')}</button>}
        {seo.socialImage&&<button type="button" className="admin-text-link" onClick={()=>change({socialImage:undefined})}>{t('seo_reset_image')}</button>}
      </div>}
    </div>
    <figure className="space-y-1 min-w-0 break-words rounded border border-slate-200 p-3" aria-label={t('seo_preview')}>
      <figcaption className="admin-muted text-xs">{t('seo_preview')}</figcaption>
      {src&&<img className="max-h-40 max-w-full rounded object-contain" alt={image?.alt||''} src={src}/>}
      {canonical&&<p dir="ltr" className="admin-muted break-all text-xs">{displayRoute(canonical)}</p>}
      <p dir="auto" className="font-semibold line-clamp-2">{seo.title?.trim()||draft.title}</p>
      <p dir="auto" className="whitespace-pre-wrap line-clamp-3">{seo.description?.trim()||description}</p>
    </figure>
  </>
}
