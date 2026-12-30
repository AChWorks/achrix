// SPDX-License-Identifier: MPL-2.0
import {useEffect,useState} from 'react'
import {action,request,failureMessage,RequestFailure,type Workspace} from '../workspace'
import {useAlive,useLeaveGuard} from './admin-hooks'
import {inputClass,primary,secondary} from './admin'
import type {Translate} from '../language'

type Profile={widths:number[];webp_quality:number|null;avif_quality:number|null}
type View={revision:string|null;profile:Profile}
const codecs=['webp_quality','avif_quality'] as const
function digits(v:string){
  return v.replace(/[۰-۹٠-٩]/g,c=>String(c.charCodeAt(0)&15))
}
export function ImageSettings({ctx,t,active}:{ctx:Workspace;t:Translate;active:boolean}){
  const alive=useAlive()
  const [view,setView]=useState<View>()
  const [draft,setDraft]=useState<Profile>()
  const [widths,setWidths]=useState('')
  const [status,setStatus]=useState('')
  const [busy,setBusy]=useState(false)
  const dirty=!!draft&&!!view&&(widths!==view.profile.widths.join(', ')||codecs.some(k=>view.profile[k]!==draft[k]))
  useLeaveGuard(dirty||busy,t)
  function receive(data:View){
    setView(data);setDraft(data.profile);setWidths(data.profile.widths.join(', '))
  }
  async function read(){
    if(dirty&&!window.confirm(t('discard_unsaved')))return
    setBusy(true);setStatus('')
    try{
      const data=await request<View>(action(ctx,'media-profile'),ctx)
      if(alive.current)receive(data)
    }catch(error){if(alive.current)setStatus(failureMessage(error,'media_read_failed'))}
    finally{if(alive.current)setBusy(false)}
  }
  useEffect(()=>{if(active&&!view&&!busy)void read()},[active])
  async function save(){
    if(!view||!draft||busy)return
    const values=digits(widths).trim().split(/[,،\s]+/).filter(Boolean)
    if(values.some(s=>!/^\d+$/.test(s)||Number(s)<1||Number(s)>2147483647)) {setStatus('media_profile_invalid');return}
    setBusy(true);setStatus('')
    try{
      const data=await request<View>(action(ctx,'media-profile-save'),ctx,{expected_revision:view.revision,profile:{...draft,widths:values.map(Number)}},()=>alive.current)
      if(alive.current){receive(data);setStatus('media_profile_saved')}
    }catch(error){
      if(alive.current)setStatus(error instanceof RequestFailure&&error.status===409?'media_profile_conflict':failureMessage(error,'request_failed'))
    }finally{if(alive.current)setBusy(false)}
  }
  return <form className="admin-card-pad space-y-4" onSubmit={e=>{e.preventDefault();void save()}}>
    <h2 className="text-lg font-semibold">{t('media_auto')}</h2>
    <p className="text-sm admin-muted">{t('media_auto_help')}</p>
    {draft&&<fieldset disabled={busy} className="space-y-4 min-w-0">
      <label className="block text-sm space-y-1">{t('media_widths')}
        <input dir="ltr" className={inputClass} value={widths} onChange={e=>{setWidths(e.target.value);setStatus('')}}/>
        <span className="block admin-muted text-xs">{t('media_widths_help')}</span>
      </label>
      <div className="grid gap-4 sm:grid-cols-2">
        {codecs.map(key=>{
          const title=key==='webp_quality'?'WebP':'AVIF'
          const quality=draft[key]
          const change=(v:number|null)=>{setDraft({...draft,[key]:v});setStatus('')}
          return <div key={key} className="space-y-2">
            <label className="flex gap-2 items-center font-medium"><input type="checkbox" checked={quality!==null} onChange={e=>change(e.target.checked?(view?.profile[key]??(key==='webp_quality'?82:70)):null)}/>{title}</label>
            {quality!==null&&<label className="block space-y-1 text-sm">{t('media_quality')} · {title}
              <input className={inputClass} dir="ltr" type="number" min="1" max="100" step="1" required value={quality||''} onChange={e=>change(Number(e.target.value))}/>
            </label>}
          </div>
        })}
      </div>
    </fieldset>}
    <div className="flex items-center gap-3 flex-wrap">
      {draft&&<button type="submit" className={primary} disabled={!dirty||busy}>{t('media_save_profile')}</button>}
      <button type="button" className={secondary} disabled={busy} onClick={()=>void read()}>{t('overview_refresh')}</button>
      <p role="status" className="text-sm">{busy?t('loading_editorial'):status?t(status):dirty?t('unsaved'):''}</p>
    </div>
  </form>
}
