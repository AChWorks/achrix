// SPDX-License-Identifier: MPL-2.0
import { Link, router } from '@inertiajs/react'
import { ChevronDown, ChevronRight, Plus, RefreshCw } from 'lucide-react'
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { Empty, ReviewDialog, Section, Status, inputClass, primary, secondary } from '../components/admin'
import { AddSite } from './AddSite'
import type { Translate } from '../language'

const Reuse=lazy(()=>import("./SiteReuse"))

export type Site = {id:string; public_address:string; management_address:string; enabled:boolean; manage_url:string}
type Group = {id:string; name:string; site_ids:string[]}
type Props = {
  address:string; csrf:string; locale:string; sites?:Site[]
  scope:string; control_actor_key?:string; actor?:{id:string; grants:{administrator:boolean}}
}
type Observation = {
  site_id:string; observed_at:string; available:boolean
  publication_state:'confirmed'|'unpublished'|'recovery'|'unknown'
  last_publication:string|null; pending:number|null; attention:number|null
  details:{theme:string|null; build:string; media_bytes:string|null; connections:number|null; backup:string|null; tls:string|null}|null
}
type Reading = {generation:number; value?:Observation; failed?:boolean}

function endpoint(base:string, action:string, params:Record<string,string>={}) {
  const url=new URL(base)
  url.search=new URLSearchParams({action,...params}).toString()
  return url
}

class AccessLost extends Error {}

async function read<T>(url:URL,signal:AbortSignal):Promise<T> {
  const response=await fetch(url,{signal,headers:{Accept:'application/json'},redirect:'error',cache:'no-store'})
  if([401,403,404].includes(response.status))throw new AccessLost()
  if(!response.ok)throw new Error('inventory_read')
  return response.json()
}

// Keep ordinary Control navigation independent of tenant availability. Only
// observe the visible page, prioritizing a newly opened row over other reads.
function useReadings(base:string,visible:Site[],open:string,generation:number) {
  const key=visible.filter(s=>s.enabled).map(s=>s.id).join(',')
  const cache=useRef(new Map<string,Reading>())
  const [rows,setRows]=useState(cache.current)
  useEffect(()=>{
    const controller=new AbortController()
    const {signal}=controller
    const ids=key ? key.split(',') : []
    const next=new Map<string,Reading>()
    const queue:string[]=[]
    for(const id of ids){
      const old=cache.current.get(id)
      if(old)next.set(id,old)
      if(old?.generation===generation && (id!==open || old.value?.details))continue
      if(id===open)queue.unshift(id)
      else queue.push(id)
    }
    cache.current=next
    setRows(new Map(next))
    async function worker() {
      while(queue.length && !signal.aborted){
        const site=queue.shift()!
        try{
          const value=await read<Observation>(endpoint(base,'site-observation',{site,details:site===open?'1':'0'}),signal)
          if(signal.aborted)return
          if(value.site_id!==site)throw new Error('inventory_target')
          next.set(site,{generation,value})
        }catch(error){
          if(signal.aborted)return
          next.set(site,{generation,value:error instanceof AccessLost?undefined:next.get(site)?.value,failed:true})
        }
        setRows(new Map(next))
      }
    }
    for(let i=0;i<3;i++)void worker()
    return ()=>controller.abort()
  },[base,key,open,generation])
  return rows
}

function SiteFacts({reading,locale,t,expanded,generation}:{
  reading?:Reading; locale:string; t:Translate; expanded:boolean; generation:number
}) {
  const value=reading?.value
  const unavailable=t('not_available')
  const loading=t('operations_refreshing')
  if(!value)return <p className="admin-muted text-sm">{reading?.failed?unavailable:loading}</p>
  const details=value.details
  const count=(n:number|null)=>n==null?unavailable:n.toLocaleString(locale)
  const timestamp=(s:string)=><time dateTime={s}>{new Date(s).toLocaleString(locale,{dateStyle:'medium',timeStyle:'short'})}</time>
  const fields=[
    ['theme_active',details?.theme],
    ['operations_version',details?.build],
    ['inventory_media',details?.media_bytes==null?null:BigInt(details.media_bytes).toLocaleString(locale)],
    ['inventory_connections',details?count(details.connections):null],
    ['inventory_backup',details?.backup?timestamp(details.backup):null],
    ['inventory_tls',details?.tls],
  ] as const
  return <div className="space-y-2 text-sm">
    <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
      <span><span className="admin-muted">{t('inventory_last')}</span> {value.last_publication?timestamp(value.last_publication):value.publication_state==='unpublished'?t('not_published'):unavailable}</span>
      <span><span className="admin-muted">{t('inventory_pending')}</span> {count(value.pending)}</span>
      <Status tone={value.attention?'warning':'neutral'}>{t('inventory_attention')} {count(value.attention)}</Status>
    </div>
    {value.available&&(value.publication_state==='recovery'||value.publication_state==='unknown')&&
      <Status tone="warning">{t('overview_publication_'+value.publication_state)}</Status>}
    {expanded && (details?<dl className="grid gap-3 rounded-lg bg-slate-50 p-3 sm:grid-cols-2 xl:grid-cols-3">
      {fields.map(([key,v])=><div key={key} className="min-w-0 [overflow-wrap:anywhere]">
        <dt className="admin-muted text-xs">{t(key)}</dt>
        <dd className="mt-1"><bdi>{v??unavailable}</bdi></dd>
      </div>)}
    </dl>:<p className="admin-muted">{reading.failed?unavailable:loading}</p>)}
    <p className="admin-muted text-xs">{t('inventory_observed')} {timestamp(value.observed_at)}
      {reading.generation!==generation?' · '+loading:null}
    </p>
    {reading.failed?<p role="alert" className="text-sm text-amber-900">{t('operations_refresh_failed')}</p>:
      !value.available&&<p className="text-sm text-amber-900">{t('inventory_partial')}</p>}
  </div>
}

function fold(value:string) {
  return value.replace(/[\s\u200c\u200d]/g,'').replace(/[يى]/g,'ی').replace(/ك/g,'ک').toLowerCase()
}
function matches(site:Site,query:string) {
  return [site.public_address,site.management_address].some(value=>{
    if(fold(value).includes(query))return true
    try{return fold(decodeURIComponent(value)).includes(query)}catch{return false}
  })
}

function GroupEditor({p,t,original,close,done}:{
  p:Props; t:Translate; original:Group|null; close:()=>void; done:(groups:Group[])=>void
}){
  const [id]=useState(()=>original?.id??crypto.randomUUID())
  const [name,setName]=useState(original?.name??'')
  const [members,setMembers]=useState(()=>new Set(original?.site_ids))
  const [query,setQuery]=useState('')
  const [remove,setRemove]=useState(false)
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  async function save(){
    const group=remove?null:{id,name:name.trim(),site_ids:Array.from(members)}
    setBusy(true)
    setError('')
    try{
      const response=await fetch(endpoint(p.address,'site-group-save'),{
        method:'POST',cache:'no-store',redirect:'error',
        headers:{Accept:'application/json','Content-Type':'application/json','X-CSRF-TOKEN':p.csrf},
        body:JSON.stringify({draft_json:JSON.stringify({id,expected:original,group})})
      })
      if(response.ok){
        const data=await response.json()
        if(!Array.isArray(data.groups))throw new Error('inventory_groups')
        done(data.groups)
      }else{
        setError(response.status===409?'inventory_conflict':response.status===422?'inventory_invalid':
          [401,403,419].includes(response.status)?'inventory_permission':'inventory_uncertain')
      }
    }catch{setError('inventory_uncertain')}
    finally{setBusy(false)}
  }
  const title=t(remove?'inventory_delete':original?'inventory_edit':'inventory_add')
  return <ReviewDialog title={title} close={close} busy={busy}>
    <form onSubmit={event=>{event.preventDefault();if(!busy)void save()}} className="space-y-4">
      {remove?<p className="[overflow-wrap:anywhere]">{t('inventory_delete_help')} <strong><bdi>{original?.name}</bdi></strong></p>:
      <fieldset disabled={busy} className="min-w-0 space-y-3">
        <label>{t('inventory_name')}<input required autoFocus className={inputClass} dir="auto" value={name} onChange={e=>setName(e.target.value)}/></label>
        <p className="admin-muted text-sm">{t('inventory_shared')}</p>
        <label>{t('inventory_members')}<input type="search" dir="auto" className={inputClass} value={query} onChange={e=>setQuery(e.target.value)}/></label>
        <div className="max-h-[35vh] space-y-1 overflow-y-auto rounded-lg border border-slate-200 p-2">
          {p.sites?.filter(s=>matches(s,fold(query))).map(s=><label key={s.id} className="flex cursor-pointer items-center gap-2 rounded-md p-2 text-sm hover:bg-slate-50">
            <input type="checkbox" checked={members.has(s.id)} onChange={event=>{
              const next=new Set(members)
              if(event.target.checked)next.add(s.id)
              else next.delete(s.id)
              setMembers(next)
            }}/>
            <bdi className="min-w-0 [overflow-wrap:anywhere]" dir="ltr">{s.public_address}</bdi>
            {!s.enabled&&<Status>{t('disabled')}</Status>}
          </label>)}
        </div>
      </fieldset>}
      {error&&<p role="alert" className="admin-notice admin-notice-warning">{t(error)}</p>}
      <div className="admin-actions">
        {original&&!remove&&<button type="button" className={secondary} disabled={busy} onClick={()=>{setRemove(true);setError('')}}>{t('inventory_delete')}</button>}
        <button type="button" className={secondary} disabled={busy} onClick={close}>{t('editor_cancel')}</button>
        <button type="submit" className={primary} disabled={busy||(!remove&&!name.trim())}>{t(remove?'inventory_delete':'save')}</button>
      </div>
    </form>
  </ReviewDialog>
}

// Paging bounds per-view work without limiting the inventory.
const pageSize=20

export default function Sites({p,t}:{p:Props;t:Translate}) {
  const [failed,setFailed]=useState('')
  const [added,setAdded]=useState('')
  const [destination,setDestination]=useState('')
  const active=useMemo(()=>(p.sites??[]).filter(s=>s.enabled),[p.sites])
  const reuse=p.scope==='control'&&p.actor?.grants.administrator&&p.control_actor_key&&active.length>1
  const target=active.find(s=>s.id===destination)
  const created=added&&active.find(s=>s.public_address===added)
  const [groups,setGroups]=useState<Group[]>([])
  const [groupStatus,setGroupStatus]=useState<'loading'|'failed'|'ready'>('loading')
  const [editor,setEditor]=useState<Group|null>()
  const [group,setGroup]=useState('')
  const [query,setQuery]=useState('')
  const [filter,setFilter]=useState('')
  const [sort,setSort]=useState('public')
  const [page,setPage]=useState(0)
  const [open,setOpen]=useState('')
  const [generation,refresh]=useState(0)
  const [refreshing,setRefreshing]=useState(false)
  const [denied,setDenied]=useState(false)
  function reload(){
    setRefreshing(true)
    setFailed('')
    const fail=()=>{setFailed('operations_refresh_failed');return false}
    router.reload({
      onSuccess:()=>{setDenied(false);refresh(n=>n+1)},
      onHttpException:({status})=>{
        if([401,403,404].includes(status))setDenied(true)
        return fail()
      },
      onError:fail,onNetworkError:fail,onFinish:()=>setRefreshing(false),
    })
  }

  useEffect(()=>{
    const controller=new AbortController()
    setGroupStatus('loading')
    read<{groups:Group[]}>(endpoint(p.address,'site-groups'),controller.signal).then(data=>{
      if(controller.signal.aborted)return
      setGroups(data.groups)
      setGroup(current=>current && !data.groups.some(g=>g.id===current)?'':current)
      setGroupStatus('ready')
    }).catch(()=>{if(!controller.signal.aborted)setGroupStatus('failed')})
    return ()=>controller.abort()
  },[p.address,generation])

  const membership=useMemo(()=>{
    const map=new Map<string,Group[]>()
    for(const g of groups)for(const id of g.site_ids){
      if(!map.has(id))map.set(id,[])
      map.get(id)!.push(g)
    }
    return map
  },[groups])
  const selected=groups.find(g=>g.id===group)
  const list=useMemo(()=>{
    const term=fold(query)
    const sites=(denied?[]:p.sites??[]).filter(s=>{
      if(filter && s.enabled!==(filter==='active'))return false
      const labels=membership.get(s.id)??[]
      if(group&&!labels.some(g=>g.id===group))return false
      return !term||matches(s,term)||labels.some(g=>fold(g.name).includes(term))
    })
    if(sort==='status')sites.sort((a,b)=>Number(b.enabled)-Number(a.enabled))
    if(sort==='management')sites.sort((a,b)=>a.management_address.localeCompare(b.management_address))
    if(sort==='reverse')sites.reverse()
    return sites
  },[denied,p.sites,query,membership,group,filter,sort])
  const lastPage=Math.max(0,Math.ceil(list.length/pageSize)-1)
  const current=Math.min(page,lastPage)
  const visible=list.slice(current*pageSize,(current+1)*pageSize)
  const rows=useReadings(p.address,visible,open,generation)
  function resetPage(){setPage(0);setOpen('')}
  if(denied)return <p role="alert" className="admin-notice admin-notice-warning">{t('nav_unavailable')}</p>
  const ready=groupStatus==='ready'&&!refreshing
  return <>
    {reuse&&target&&!denied&&<Suspense fallback={<p role="status">{t('loading_editorial')}</p>}>
      <Reuse key={JSON.stringify([p.address,p.control_actor_key,target.id])} address={p.address} actor={p.control_actor_key!} target={target} sites={active} locale={p.locale} t={t} close={()=>setDestination('')}/>
    </Suspense>}
    {failed&&<p role="alert" className="admin-notice admin-notice-warning">{t(failed)}</p>}
    <Section title={t('sites')} action={<div className="admin-actions">
      <button type="button" className={secondary} disabled={refreshing} onClick={reload}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button>
      {selected&&<button type="button" className={secondary} disabled={!ready} onClick={()=>setEditor(selected)}>{t('inventory_edit')}</button>}
      <button type="button" className={secondary} disabled={!ready} onClick={()=>setEditor(null)}><Plus size={16} aria-hidden="true"/>{t('inventory_add')}</button>
      {p.scope==='control'&&p.actor?.grants.administrator&&<AddSite address={p.address} actor={p.actor.id} csrf={p.csrf} t={t}
        disabled={refreshing} done={url=>{setAdded(url);reload()}}/>}
    </div>}>
      {added&&<p role="status" className="admin-notice admin-notice-info [overflow-wrap:anywhere]"><bdi dir="ltr">{added}</bdi> · {t('site_added')} {reuse&&created&&<button type="button" className={secondary} onClick={()=>setDestination(created.id)}>{t('reuse_site')}</button>}</p>}
      <div className="grid gap-3 border-b border-slate-200 p-4 sm:grid-cols-2 xl:grid-cols-4">
        <label className="min-w-0">{t('inventory_search')}<input type="search" className={inputClass} dir="auto" value={query} onChange={e=>{resetPage();setQuery(e.target.value)}}/></label>
        <label className="min-w-0">{t('inventory_group')}<select className={inputClass} value={group} onChange={e=>{resetPage();setGroup(e.target.value)}}>
          <option value="">{t('inventory_all_groups')}</option>
          {groups.map(g=><option key={g.id} value={g.id} dir="auto">{g.name}</option>)}
        </select></label>
        <label className="min-w-0">{t('inventory_status')}<select className={inputClass} value={filter} onChange={e=>{resetPage();setFilter(e.target.value)}}>
          <option value="">{t('inventory_all')}</option>
          <option value="active">{t('active')}</option>
          <option value="disabled">{t('disabled')}</option>
        </select></label>
        <label className="min-w-0">{t('inventory_sort')}<select className={inputClass} value={sort} onChange={e=>{resetPage();setSort(e.target.value)}}>
          <option value="public">{t('inventory_public')}</option>
          <option value="reverse">{t('inventory_reverse')}</option>
          <option value="management">{t('management_address')}</option>
          <option value="status">{t('inventory_active_first')}</option>
        </select></label>
      </div>
      {groupStatus==='failed'&&<p role="alert" className="admin-notice admin-notice-warning">{t('inventory_groups_failed')}</p>}
      {!visible.length?<Empty>{t(p.sites?.length?'inventory_no_match':'no_sites')}</Empty>:
      <div className="divide-y divide-slate-200 px-4">
        {visible.map(site=><article key={site.id} data-site={site.id} className="space-y-3 py-4">
          <div className="flex flex-wrap items-center gap-3">
            <div className="min-w-0 basis-56 grow space-y-1 text-sm [overflow-wrap:anywhere]">
              <h3 className="font-semibold"><bdi dir="ltr">{site.public_address}</bdi></h3>
              <p className="admin-muted">{t('management_address')} · <bdi dir="ltr">{site.management_address}</bdi></p>
              {membership.has(site.id)&&<div className="flex flex-wrap gap-1">
                {membership.get(site.id)!.map(g=><button key={g.id} type="button" className="max-w-full rounded bg-slate-100 px-2 py-1 text-xs" onClick={()=>{resetPage();setGroup(g.id)}}><bdi>{g.name}</bdi></button>)}
              </div>}
            </div>
            <Status tone={site.enabled?'success':'neutral'}>{t(site.enabled?'active':'disabled')}</Status>
            {site.enabled&&<div className="admin-actions">
              <button type="button" className={secondary} aria-expanded={open===site.id} onClick={()=>setOpen(open===site.id?'':site.id)}>
                {t('details')}<ChevronDown size={16} aria-hidden="true" className={open===site.id?'rotate-180':''}/>
              </button>
              {reuse&&<button type="button" className={secondary} onClick={()=>setDestination(site.id)}>{t('reuse_site')}</button>}
              <Link className={primary} href={site.manage_url}
                onStart={()=>setFailed('')}
                onHttpException={({status})=>{
                  if(status!==403&&status!==404)return
                  setFailed(status===403?'nav_forbidden':'nav_unavailable')
                  return false
                }}
                onNetworkError={()=>{setFailed('nav_disconnected');return false}}
                onSuccess={()=>{requestAnimationFrame(()=>document.querySelector<HTMLElement>('.admin-heading h1')?.focus({preventScroll:true}))}}
              >{t('site_open')}<ChevronRight size={16} className="rtl:rotate-180" aria-hidden="true"/></Link>
            </div>}
          </div>
          {site.enabled&&<SiteFacts reading={rows.get(site.id)} expanded={open===site.id} generation={generation} locale={p.locale} t={t}/>}
        </article>)}
      </div>}
      {lastPage>0&&<div className="admin-actions justify-between border-t border-slate-200 p-4">
        <button type="button" className={secondary} disabled={current===0} onClick={()=>{setOpen('');setPage(current-1)}}>{t('inventory_previous')}</button>
        <bdi dir="ltr">{(current+1).toLocaleString(p.locale)} / {(lastPage+1).toLocaleString(p.locale)}</bdi>
        <button type="button" className={secondary} disabled={current===lastPage} onClick={()=>{setOpen('');setPage(current+1)}}>{t('next_page')}</button>
      </div>}
    </Section>
    {editor!==undefined&&<GroupEditor original={editor} p={p} t={t} close={()=>setEditor(undefined)} done={next=>{
      setGroups(next)
      if(!next.some(g=>g.id===group))setGroup('')
      setEditor(undefined)
    }}/>}
  </>
}
