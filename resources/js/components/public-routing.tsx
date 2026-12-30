// SPDX-License-Identifier: MPL-2.0
import {Link} from '@inertiajs/react'
import {useState} from 'react'
import {inputClass as input,secondary,WorkspaceFeedback} from './admin'
import {useAlive} from './admin-hooks'
import type {Translate} from '../language'
import {action,address,failureMessage,request,type Workspace} from '../workspace'

type Redirect={source:string;target:string}
export type RoutingSettings={
  redirects:Redirect[]
  not_found_title:string
  not_found_message:string
  record_missing:boolean
}

export function RedirectList({items,t}:{items:Redirect[];t:Translate}){
  return <ul className="min-w-0 space-y-1 rounded bg-slate-50 p-2">
    {items.map(({source,target},index)=><li key={index} className="break-all" dir="ltr"><bdi>{source}</bdi> → <bdi>{target}</bdi></li>)}
    {!items.length&&<li>{t('none')}</li>}
  </ul>
}

export function RoutingFields({draft,setField,t,redirectsOnly=false}:{redirectsOnly?:boolean;draft:RoutingSettings;t:Translate;setField:<K extends keyof RoutingSettings>(key:K,value:RoutingSettings[K])=>void}){
  const rules=draft.redirects??[]
  function change(index:number,key:keyof Redirect,value:string){
    setField('redirects',rules.map((rule,i)=>i===index?{...rule,[key]:value}:rule))
  }
  return <div className="space-y-4 border-t border-slate-200 pt-4 text-sm">
    <fieldset className="min-w-0 space-y-3">
      <legend className="font-semibold">{t('public_redirects')}</legend>
      <p className="admin-muted">{t('public_redirects_help')}</p>
      {rules.map(({source,target},i)=><div key={i} className="grid gap-3 rounded-lg border border-slate-200 p-3 sm:grid-cols-2">
        <label>{t('redirect_source')}<input required dir="ltr" className={input} placeholder="/old" value={source} onChange={e=>change(i,'source',e.target.value)}/></label>
        <label>{t('redirect_target')}<input required dir="ltr" className={input} placeholder="/new" value={target} onChange={e=>change(i,'target',e.target.value)}/></label>
        <div><button type="button" className={secondary} onClick={()=>setField('redirects',rules.filter((_,j)=>i!==j))}>{t('remove')}</button></div>
      </div>)}
      <button type="button" className={secondary} onClick={()=>setField('redirects',[...rules,{source:'',target:''}])}>{t('redirect_add')}</button>
    </fieldset>
    {!redirectsOnly&&<fieldset className="min-w-0 space-y-3">
      <legend className="font-semibold">{t('public_not_found')}</legend>
      <p className="admin-muted">{t('public_not_found_help')}</p>
      <label className="block">{t('public_not_found_title')}<input className={input} dir="auto" value={draft.not_found_title??''} onChange={e=>setField('not_found_title',e.target.value)}/></label>
      <label className="block">{t('public_not_found_message')}<textarea className={input} rows={3} dir="auto" value={draft.not_found_message??''} onChange={e=>setField('not_found_message',e.target.value)}/></label>
      <label className="flex items-start gap-3">
        <input className="mt-0.5 size-4 shrink-0 accent-[var(--admin-brand)]" type="checkbox" checked={!!draft.record_missing} onChange={e=>setField('record_missing',e.target.checked)}/>
        <span>{t('public_record_missing')}<small className="admin-muted mt-1 block">{t('public_record_missing_help')}</small></span>
      </label>
    </fieldset>}
  </div>
}

type Report={
  generation:string
  pages_checked:number
  duplicate_titles:string[][]
  duplicate_descriptions:string[][]
  duplicate_canonicals:string[][]
  broken_links:Record<string,string[]>
  orphan_pages:string[]
  record_missing:boolean
  missing_paths:Record<string,number>|null
}

function Paths({paths}:{paths:string[]}){
  return <ul dir="ltr" className="space-y-1 break-all">{paths.map(path=><li key={path}><bdi>{path}</bdi></li>)}</ul>
}

function Results({report,t}:{report:Report;t:Translate}){
  const links=Object.entries(report.broken_links)
  const missing=Object.entries(report.missing_paths??{}).sort((a,b)=>b[1]-a[1])
  const clean=!links.length&&!report.orphan_pages.length&&!report.duplicate_titles.length&&!report.duplicate_descriptions.length&&!report.duplicate_canonicals.length
  return <div className="space-y-3 text-sm">
    <p role="status">{t('diagnostics_checked',{count:report.pages_checked})} {clean&&t('diagnostics_clean')}</p>
    {links.length>0&&<details open>
      <summary className="cursor-pointer font-semibold">{t('diagnostics_broken')}</summary>
      <dl className="space-y-2">{links.map(([path,targets])=><div className="rounded bg-slate-50 p-2" key={path}>
        <dt dir="ltr" className="break-all font-medium">{path}</dt>
        <dd className="ps-4"><Paths paths={targets}/></dd>
      </div>)}</dl>
    </details>}
    {report.orphan_pages.length>0&&<details open><summary className="cursor-pointer font-semibold">{t('diagnostics_orphans')}</summary><Paths paths={report.orphan_pages}/></details>}
    {(['duplicate_titles','duplicate_descriptions','duplicate_canonicals'] as const).map(key=>report[key].length>0&&<details open key={key}>
      <summary className="cursor-pointer font-semibold">{t('diagnostics_'+key)}</summary>
      {report[key].map(paths=><div key={paths[0]} className="mt-2 rounded bg-slate-50 p-2"><Paths paths={paths}/></div>)}
    </details>)}
    <h3 className="font-semibold">{t('diagnostics_missing')}</h3>
    {!report.record_missing?<p className="admin-muted">{t('diagnostics_off')}</p>:!report.missing_paths?<p role="alert">{t('diagnostics_missing_unavailable')}</p>:!missing.length?<p>{t('none')}</p>:
      <dl>{missing.map(([path,count])=><div key={path} className="flex justify-between gap-3 border-t border-slate-100 py-2"><dt className="break-all" dir="ltr">{path}</dt><dd>{count}</dd></div>)}</dl>}
  </div>
}

export function Diagnostics({ctx,generation,t}:{ctx:Workspace;generation:string|null;t:Translate}){
  const alive=useAlive()
  const [report,setReport]=useState<Report|null>(null)
  const [busy,setBusy]=useState(false)
  const [message,setMessage]=useState('')
  async function check(){
    setBusy(true);setMessage('');setReport(null)
    try{
      const next=await request<Report>(action(ctx,'publication-diagnostics'),ctx)
      if(alive.current){
        if(next.generation!==generation)setMessage('publication_review_required')
        else setReport(next)
      }
    }catch(error){if(alive.current)setMessage(failureMessage(error,'diagnostics_failed'))}
    finally{if(alive.current)setBusy(false)}
  }
  return <section className="admin-card">
    <h2 className="admin-card-head">{t('diagnostics_heading')}</h2>
    <div className="admin-card-pad space-y-3">
      <p className="admin-muted text-sm">{t('diagnostics_help')}</p>
      <div className="flex flex-wrap items-center gap-3">
        <button type="button" className={secondary} disabled={busy||!generation} onClick={()=>void check()}>{t(busy?'diagnostics_running':'diagnostics_run')}</button>
        <Link className="admin-text-link text-sm" href={address(ctx,{view:'settings',group:'discovery'})}>{t('diagnostics_settings')}</Link>
      </div>
      <WorkspaceFeedback message={message} t={t}/>
      {report&&generation===report.generation&&<Results report={report} t={t}/>}
    </div>
  </section>
}
