// SPDX-License-Identifier: MPL-2.0
import { Plus } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { ReviewDialog, inputClass, primary, secondary } from '../components/admin'
import type { Translate } from '../language'

type Target = {
  site_id:string; data_pool_id:string; data_placement:'shared'|'dedicated'
  media_pool_id:string|null; media_placement:'shared'|'dedicated'|'private'
  publication:boolean
}
type Input = {site_id:string; public_url:string; management_url:string; preview_url:string|null}
type Review = {input:Input; target:Target; review_digest:string}
type Props = {address:string; actor:string; csrf:string; t:Translate; disabled:boolean; done:(url:string)=>void}

function isTarget(value:Target){
  return typeof value?.site_id==='string' && !!value.site_id && typeof value.data_pool_id==='string' &&
    ['shared','dedicated'].includes(value.data_placement) &&
    (value.media_pool_id===null||typeof value.media_pool_id==='string') &&
    ['shared','dedicated','private'].includes(value.media_placement) && typeof value.publication==='boolean'
}
function isReview(value:Review){
  const input=value?.input
  return isTarget(value?.target) && input?.site_id===value.target.site_id &&
    typeof input.public_url==='string' && typeof input.management_url==='string' &&
    (input.preview_url===null||typeof input.preview_url==='string') &&
    typeof value.review_digest==='string' && !!value.review_digest
}
function retained(key:string):Review|null {
  try{
    const value=JSON.parse(sessionStorage.getItem(key)||'null')
    return isReview(value)?value:null
  }catch{return null}
}

export async function controlPost({address,csrf}:Pick<Props,'address'|'csrf'>,action:string,draft:object,signal?:AbortSignal) {
  const url=new URL(address)
  url.search=new URLSearchParams({action}).toString()
  const response=await fetch(url,{
    method:'POST',cache:'no-store',redirect:'error',signal,
    headers:{Accept:'application/json','Content-Type':'application/json','X-CSRF-TOKEN':csrf},
    body:JSON.stringify({draft_json:JSON.stringify(draft)})
  })
  if(!response.ok)throw response
  return response.json()
}

function failure(error:unknown,applying=false) {
  if(error instanceof Response){
    if([401,403,419].includes(error.status))return 'inventory_permission'
    if([404,409].includes(error.status))return 'site_add_conflict'
    if(error.status===422)return 'site_add_invalid'
    if(error.status===503)return 'site_add_unavailable'
  }
  return applying?'site_add_uncertain':'site_add_unavailable'
}

function Placement({target,t}:{target:Target; t:Translate}){
  return <>
    <div><dt className="admin-muted">{t('operations_site_id')}</dt><dd><bdi dir="ltr">{target.site_id}</bdi></dd></div>
    <div><dt className="admin-muted">{t('site_add_data')}</dt><dd>{t('site_add_'+target.data_placement)} · <bdi dir="ltr">{target.data_pool_id}</bdi></dd></div>
    <div><dt className="admin-muted">{t('site_add_media')}</dt><dd>{t('site_add_'+target.media_placement)}
      {target.media_pool_id&&<> · <bdi dir="ltr">{target.media_pool_id}</bdi></>}</dd></div>
    <div><dt className="admin-muted">{t('site_add_publication')}</dt><dd>{t(target.publication?'site_add_configured':'site_add_unconfigured')}</dd></div>
  </>
}

// Only a canonical DNS hostname can become part of a terminal command.
// Subpaths, custom ports and separate management URLs use a prepared target.
function hostName(value:string){
  const name=value.trim().replace(/^https:\/\//i,'').replace(/\/$/,'').replace(/\.$/,'')
  if(!name||/[\s\\/?#@%:\u0000-\u001f\u007f]/u.test(name))return ''
  try{
    const host=new URL('https://'+name).hostname
    if(host.length>253||!host.includes('.')||/^[\d.]+$/.test(host))return ''
    return host.split('.').every(label=>/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label))?host:''
  }catch{return ''}
}

function DomainSetup({t}:{t:Translate}){
  const [value,setValue]=useState('')
  const [copied,setCopied]=useState('')
  const host=hostName(value)
  const command=host?'achrix --add-site '+host:''
  async function copy(){
    try{await navigator.clipboard.writeText(command);setCopied(command)}
    catch{setCopied('manual')}
  }
  return <div className="min-w-0 space-y-3 text-sm [overflow-wrap:anywhere]">
    <label>{t('domain_name')}<input autoFocus dir="ltr" autoCapitalize="none" spellCheck={false} inputMode="url"
      className={inputClass} placeholder="blog.example.org" value={value}
      onChange={e=>{setValue(e.target.value);setCopied('')}}/></label>
    {value.trim()&&!host&&<p role="alert" className="admin-notice admin-notice-warning">{t('domain_invalid')}</p>}
    {host&&<div className="space-y-2 rounded-lg bg-slate-50 p-3">
      <div>{t('inventory_public')} · <bdi dir="ltr">https://{host}</bdi></div>
      <div>{t('domain_simple_management')} · <bdi dir="ltr">https://{host}/management</bdi></div>
      <code dir="ltr" className="block select-all rounded bg-white p-2 text-left">{command}</code>
      <button type="button" className={primary} onClick={copy}>{t('domain_copy')}</button>
      {copied&&(copied===command||copied==='manual')&&<p role="status">{t(copied==='manual'?'domain_manual':'daily_copied')}</p>}
    </div>}
    <p>{t('domain_run')}</p>
    <p className="admin-muted">{t('domain_after')}</p>
  </div>
}

export function AddSite(props:Props) {
  const [domain,setDomain]=useState(false)
  const {address,actor,csrf,t}=props
  const key=JSON.stringify(['achrix.site-create',address,actor])
  const [pending,setPending]=useState(()=>retained(key))
  const [open,setOpen]=useState(false)
  const [review,setReview]=useState<Review|null>(null)
  const [options,setOptions]=useState<Target[]|string|null>(null)
  const targets=Array.isArray(options)?options:[]
  const summary=useRef<HTMLDListElement>(null)
  const notice=useRef<HTMLParagraphElement>(null)
  const [selected,setSelected]=useState('')
  const [url,setUrl]=useState('')
  const [manual,setManual]=useState<string|null>(null)
  const [preview,setPreview]=useState('')
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  const target=targets.find(row=>row.site_id===selected)
  const management=manual??(url.trim()?url.trim().replace(/\/+$/,'')+'/management':'')

  function remember(value:Review|null){
    setPending(value)
    try{
      if(value)sessionStorage.setItem(key,JSON.stringify(value))
      else if(retained(key)?.review_digest===review?.review_digest)sessionStorage.removeItem(key)
    }catch{/* Keep the exact reviewed request in this tab's mounted form. */}
  }

  function start(){
    setDomain(false)
    setSelected(pending?.input.site_id??'')
    setUrl(pending?.input.public_url??'')
    setManual(pending?.input.management_url??null)
    setPreview(pending?.input.preview_url??'')
    setError('')
    setOptions(null)
    setReview(pending)
    setOpen(true)
  }

  useEffect(()=>{
    if(error)notice.current?.focus()
    else if(review)summary.current?.focus()
  },[open,review,error])

  useEffect(()=>{
    if(!open||review||options!==null)return
    const controller=new AbortController()
    const {signal}=controller
    controlPost(props,'site-create-options',{},signal).then(data=>{
      if(signal.aborted)return
      if(!Array.isArray(data.targets)||!data.targets.every(isTarget))throw new Error('site_targets')
      setOptions(data.targets.length?data.targets:'site_add_empty')
      setSelected(current=>current||(data.targets.length===1?data.targets[0].site_id:''))
    }).catch(error=>{if(!signal.aborted)setOptions(failure(error))})
    return ()=>controller.abort()
  },[open,review,address,csrf,options])

  async function check(){
    if(busy||!target)return
    setBusy(true)
    setError('')
    try{
      const input:Input={site_id:target.site_id,public_url:url.trim(),management_url:management.trim(),preview_url:preview.trim()||null}
      const value=await controlPost(props,'site-create-review',input)
      if(!isReview(value)||value.input.site_id!==input.site_id)throw new Error('site_review')
      setOptions(null)
      setReview(value)
    }catch(error){
      setError(failure(error))
      if(error instanceof Response&&[404,409].includes(error.status))setOptions(null)
    }finally{setBusy(false)}
  }

  async function apply(){
    if(busy||!review)return
    setBusy(true)
    setError('')
    // Persist before dispatch. A completed site may no longer appear in options.
    remember(review)
    const {input,review_digest}=review
    try{
      const result=await controlPost(props,'site-create',{input,review_digest})
      if(result.registered!==true||result.site_id!==input.site_id)throw new Error('site_registration')
      remember(null)
      setOpen(false)
      props.done(input.public_url)
    }catch(error){
      setError(failure(error,true))
      if(error instanceof Response&&[404,409,422].includes(error.status)){
        remember(null)
        setReview(null)
      }
    }finally{setBusy(false)}
  }

  const close=()=>setOpen(false)
  return <>
    <button type="button" className={primary} disabled={props.disabled} onClick={start}>
      <Plus size={16} aria-hidden="true"/>{t(pending?'site_add_resume':'site_add')}
    </button>
    {open&&<ReviewDialog title={t(review?'site_add_review':'site_add')} close={close} busy={busy}>
      {!review&&targets.length>0&&<button type="button" className={secondary} disabled={busy} aria-pressed={domain}
        onClick={()=>{setError('');setDomain(!domain)}}>{t(domain?'domain_prepared':'domain_new')}</button>}
      {review?<div className="space-y-3 text-sm">
        <dl tabIndex={-1} ref={summary} className="space-y-2 rounded-lg bg-slate-50 p-3 [overflow-wrap:anywhere]">
          <div><dt className="admin-muted">{t('inventory_public')}</dt><dd><bdi dir="ltr">{review.input.public_url}</bdi></dd></div>
          <div><dt className="admin-muted">{t('management_address')}</dt><dd><bdi dir="ltr">{review.input.management_url}</bdi></dd></div>
          <div><dt className="admin-muted">{t('site_add_preview')}</dt><dd><bdi dir={review.input.preview_url?'ltr':'auto'}>{review.input.preview_url??t('none')}</bdi></dd></div>
          <Placement target={review.target} t={t}/>
        </dl>
        <p>{t('site_add_impact')}</p>
        <p>{t('site_add_host')}</p>
        {pending&&!busy&&error!=='site_add_uncertain'&&<p role="status" className="admin-notice admin-notice-warning">{t('site_add_uncertain')}</p>}
      </div>:
        domain||options==='site_add_empty'?<>
          {options==='site_add_empty'&&<p className="admin-muted text-sm">{t('site_add_empty')}</p>}
          <DomainSetup t={t}/>
        </>:<form id="site-add" className="space-y-3" onSubmit={event=>{event.preventDefault();void check()}}>
          <fieldset disabled={busy} className="min-w-0 space-y-3">
            {options===null?<p role="status">{t('operations_refreshing')}</p>:Array.isArray(options)?
              <label>{t('site_add_placement')}<select required className={inputClass} value={target?.site_id??''}
                onChange={event=>setSelected(event.target.value)}>
                <option value="">{t('site_add_select')}</option>
                {targets.map((row,index)=><option key={row.site_id} value={row.site_id}>
                  {index+1} · {t('site_add_data')} {t('site_add_'+row.data_placement)} / {t('site_add_media')} {t('site_add_'+row.media_placement)}
                </option>)}
              </select></label>:
              <p role="alert" className="admin-notice admin-notice-warning">{t(options)}</p>}
            {target&&<details><summary className="cursor-pointer text-sm">{t('details')} · {t(target.publication?'site_add_configured':'site_add_unconfigured')}</summary><dl className="space-y-2 rounded-lg bg-slate-50 p-3 text-sm [overflow-wrap:anywhere]"><Placement target={target} t={t}/></dl></details>}
            <label>{t('inventory_public')}<input required autoFocus type="url" className={inputClass} dir="ltr" placeholder="https://example.org/blog"
              value={url} onChange={event=>setUrl(event.target.value)}/></label>
            <label>{t('management_address')}<input required type="url" className={inputClass} dir="ltr"
              value={management} onChange={event=>setManual(event.target.value)}/></label>
            <label>{t('site_add_preview_optional')}<input type="url" className={inputClass} dir="ltr" placeholder="https://preview.example.org"
              value={preview} onChange={event=>setPreview(event.target.value)}/></label>
            <p className="admin-muted text-sm">{t('site_add_help')}</p>
          </fieldset>
        </form>}
      {error&&<p ref={notice} tabIndex={-1} role="alert" className="admin-notice admin-notice-warning">{t(error)}</p>}
      <div className="admin-actions">
        <button type="button" className={secondary} disabled={busy} onClick={close}>{t(pending?'close':'editor_cancel')}</button>
        {review?<><button type="button" className={secondary} disabled={busy} onClick={()=>{remember(null);setError('');setReview(null)}}>{t('site_add_edit')}</button>
          <button type="button" className={primary} disabled={busy} onClick={apply}>{t(busy?'saving':pending?'retry_exact':'site_add_confirm')}</button></>:
          domain?null:!targets.length?<button type="button" className={secondary} disabled={busy||options===null} onClick={()=>setOptions(null)}>{t('overview_refresh')}</button>:
          <button type="submit" form="site-add" className={primary} disabled={!target||busy}>{t(busy?'operations_refreshing':'site_add_review')}</button>}
      </div>
    </ReviewDialog>}
  </>
}
