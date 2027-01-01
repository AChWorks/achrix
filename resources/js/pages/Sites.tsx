// SPDX-License-Identifier: MPL-2.0
import { Link, router } from '@inertiajs/react'
import { ChevronDown, ChevronRight, Plus, RefreshCw } from 'lucide-react'
import { lazy, Suspense, useCallback, useEffect, useEffectEvent, useMemo, useState } from 'react'
import { Empty, ReviewDialog, Section, Status, inputClass, primary, secondary } from '../components/admin'
import { siteTime } from '../components/schedule-status'
import { AddSite, controlPost } from './AddSite'
import { AccessLost, dailyStatuses, endpoint, read, useDaily, useInventoryRefresh, useReadings, type Daily, type DailyStatus, type Reading } from './site-readings'
import type { Translate } from '../language'

const Reuse=lazy(()=>import("./SiteReuse"))

export type Site = {id:string; public_address:string; management_address:string; enabled:boolean; availability_pending?:boolean|null; manage_url:string}
type Group = {id:string; name:string; site_ids:string[]}
type Props = {
  address:string; csrf:string; locale:string; sites?:Site[]
  scope:string; control_actor_key?:string; actor?:{id:string; grants:{administrator:boolean}}
}
function postUrl(site:Site,item:{content_id:string;schedule_id:string}){
  const post=new URL(site.manage_url,window.location.href)
  post.searchParams.set('view','posts')
  post.searchParams.set('content',item.content_id)
  post.searchParams.set('schedules',item.schedule_id)
  return post.href
}

function SiteFacts({site,reading,locale,t,expanded,generation,daily,detailsReading}:{
  site:Site; daily?:Daily; detailsReading?:Reading
  reading?:Reading; locale:string; t:Translate; expanded:boolean; generation:number
}) {
  const value=reading?.value
  const unavailable=t('not_available')
  const loading=t('operations_refreshing')
  if(!value)return <p className="admin-muted text-sm">{reading?.failed?unavailable:loading}</p>
  const errors=new URL(site.manage_url,window.location.href)
  errors.searchParams.set('view','posts')
  errors.searchParams.set('schedules','attention')
  const stale=reading.failed||reading.generation!==generation
  const next=!stale&&value.next_schedule
  const warning=daily?.first_warning
  const latest=value.last_post_at&&siteTime(value.last_post_at,value.publication_zone)
  const details=daily?detailsReading?.value?.details:value.details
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
  return <div className="space-y-2 text-sm [overflow-wrap:anywhere]">
    <div className="grid gap-x-5 gap-y-2 lg:grid-cols-2">
      <div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="admin-muted">{t('inventory_latest_post')}</span>
          {!stale&&value.posted_today!=null&&value.last_post_at&&<Status tone={value.posted_today?'success':'neutral'}>
            {t(value.posted_today?'inventory_post_today':'inventory_no_post_today')}
          </Status>}
        </div>
        {value.last_post_at?<time dir="ltr" dateTime={value.last_post_at}>{latest}</time>:
          !stale&&value.posted_today===false?t('inventory_no_live_post'):unavailable}
        {value.last_post_at&&(stale||value.posted_today==null)&&<p className="admin-muted text-xs">{t('inventory_today_unknown')}</p>}
      </div>
      <div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="admin-muted">{t('inventory_next_schedule')}</span>
          {next&&<Link className="admin-text-link" href={postUrl(site,next)}>{t('inventory_review_post')}</Link>}
        </div>
        {value.next_scheduled_at?<time dir="ltr" dateTime={value.next_scheduled_at}>{siteTime(value.next_scheduled_at,value.publication_zone)}</time>:t('inventory_no_schedule')}
        {value.next_scheduled_at&&!next&&<p className="admin-muted text-xs">{t('inventory_schedule_unknown')}</p>}
        {next&&(next.revision_warning||next.connection_warning)&&<div className="mt-1 flex flex-wrap gap-1">
          {[next.revision_warning,next.connection_warning].map(code=>code&&
            <Status key={code} tone="warning">{t('inventory_'+code)}</Status>)}
        </div>}
      </div>
    </div>
    <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-xs">
      <span><span className="admin-muted">{t('inventory_last')}</span> {value.last_publication?<time dir="ltr" dateTime={value.last_publication}>{siteTime(value.last_publication,value.publication_zone)}</time>:value.publication_state==='unpublished'?t('not_published'):unavailable}</span>
      <span><span className="admin-muted">{t('inventory_pending')}</span> {count(value.pending)}</span>
      {!stale&&value.attention?<Link className="admin-text-link" href={errors.href}>
        <Status tone="warning">{t('inventory_attention')} {count(value.attention)}</Status>
      </Link>:<Status>{t('inventory_attention')} {count(value.attention)}</Status>}
    </div>
    {warning&&<div className="flex flex-wrap items-center gap-2">
      <Link className="admin-text-link" data-warning={warning.schedule_id} href={postUrl(site,warning)}>
        {t('inventory_review_warning')}
      </Link>
      <time dir="ltr" dateTime={warning.publish_at}>{siteTime(warning.publish_at,value.publication_zone)}</time>
      {warning.schedule_id!==value.next_schedule?.schedule_id&&[warning.revision_warning,warning.connection_warning].map(code=>code&&
        <Status key={code} tone="warning">{t('inventory_'+code)}</Status>)}
    </div>}
    {value.available&&(value.publication_state==='recovery'||value.publication_state==='unknown')&&
      <Status tone="warning">{t('overview_publication_'+value.publication_state)}</Status>}
    {expanded && (details?<dl className="grid gap-3 rounded-lg bg-slate-50 p-3 sm:grid-cols-2 xl:grid-cols-3">
      {value.last_post_on&&latest?.slice(0,10)!==value.last_post_on&&<div>
        <dt className="admin-muted text-xs">{t('inventory_post_date')}</dt>
        <dd><time dir="ltr" dateTime={value.last_post_on}>{value.last_post_on}</time></dd>
      </div>}
      {fields.map(([key,v])=><div key={key} className="min-w-0 [overflow-wrap:anywhere]">
        <dt className="admin-muted text-xs">{t(key)}</dt>
        <dd className="mt-1"><bdi>{v??unavailable}</bdi></dd>
      </div>)}
    </dl>:<p className="admin-muted">{(daily?detailsReading:reading)?.failed?unavailable:loading}</p>)}
    <p className="admin-muted text-xs">{t('inventory_observed')} {timestamp(value.observed_at)}
      {reading.generation!==generation?' · '+loading:null}
    </p>
    {reading.failed?<p role="alert" className="text-sm text-amber-900">{t('operations_refresh_failed')}</p>:
      !value.available&&<p className="text-sm text-amber-900">{t('inventory_partial')}</p>}
  </div>
}

function DailyFacts({site,item,details,expanded,generation,locale,t}:{
  site:Site; item?:Daily; details?:Reading; expanded:boolean; generation:number; locale:string; t:Translate
}){
  const value=item?.observation
  if(!item||!value)return <>
    <p className="admin-muted text-sm">{t('inventory_daily_unknown')}</p>
    {expanded&&<SiteFacts site={site} reading={details} expanded generation={generation} locale={locale} t={t}/>}
  </>
  return <>
    <div className="flex flex-wrap items-center gap-2 text-sm">
      <time dir="ltr" className="admin-muted" dateTime={value.local_day}>{value.local_day} · {value.publication_zone}</time>
      {item.statuses.includes('scheduled')&&<Status tone="success">{t('inventory_daily_scheduled')}</Status>}
      {item.statuses.includes('missing')&&<Status>{t('inventory_daily_missing')}</Status>}
      {item.statuses.includes('warning')&&<Status tone="warning">
        {t('inventory_daily_warning')} {item.warning_count?.toLocaleString(locale)}
      </Status>}
      {item.statuses.includes('unknown')&&<Status tone="warning">{t('inventory_daily_unknown')}</Status>}
    </div>
    <SiteFacts site={site} daily={item} reading={{generation,value}} detailsReading={details}
      expanded={expanded} generation={generation} locale={locale} t={t}/>
  </>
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
type Plan={
  site:{site_id:string;public_url:string;management_url:string;enabled:boolean;pending_enabled:boolean|null}
  enabled:boolean;publication_configured:boolean;scheduled_posts:number;review_digest:string
}
function availabilityLabel(site:Site){
  if(site.availability_pending!=null)return site.availability_pending?'site_resume_enable':'site_resume_disable'
  return site.enabled?'site_disable':'site_enable'
}

function Availability({site,p,t,close}:{site:Site;p:Props;t:Translate;close:(refresh:boolean)=>void}){
  const enabled=site.availability_pending??!site.enabled
  const [plan,setPlan]=useState<Plan>()
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  const [uncertain,setUncertain]=useState(false)
  useEffect(()=>{
    const controller=new AbortController()
    const {signal}=controller
    controlPost(p,'site-availability-review',{site_id:site.id,enabled},signal).then((result:Plan)=>{
      if(signal.aborted)return
      if(result.site.site_id!==site.id||result.site.public_url!==site.public_address||
        result.site.management_url!==site.management_address||result.site.enabled!==site.enabled||
        result.enabled!==enabled||!result.review_digest)throw new Error('changed')
      setPlan(result)
    }).catch(e=>{
      if(!signal.aborted)setError([401,403,419].includes(e.status)?'inventory_permission':'site_state_review_failed')
    })
    return ()=>controller.abort()
  },[site,p,enabled])
  async function apply(){
    if(!plan||busy)return
    setBusy(true)
    setError('')
    try{
      const result=await controlPost(p,'site-availability-apply',{site_id:site.id,enabled,review_digest:plan.review_digest,confirm:true})
      if(result.site_id!==site.id||result.enabled!==enabled)throw new Error('unexpected_receipt')
      close(true)
    }catch(e){
      const status=e instanceof Response?e.status:0
      if([401,403,419,404,409].includes(status)){
        setPlan(undefined)
        setError([401,403,419].includes(status)?'inventory_permission':'site_state_review_failed')
      }else{
        setUncertain(true)
        setError('site_state_uncertain')
      }
      setBusy(false)
    }
  }
  const dismiss=()=>close(uncertain||!!error)
  return <ReviewDialog title={t(availabilityLabel(site))} busy={busy} close={dismiss}>
    <div className="space-y-4 text-sm [overflow-wrap:anywhere]">
      <p><bdi dir="ltr">{site.public_address}</bdi></p>
      {plan?<><p>{t('management_address')} · <bdi dir="ltr">{plan.site.management_url}</bdi></p>
        {plan.site.pending_enabled!=null&&<p className="admin-notice admin-notice-warning">{t('site_state_pending')}</p>}
        <p>{t(enabled?'site_enable_help':'site_disable_help')}</p>
        {plan.publication_configured&&<p>{t(enabled?'site_restore_delivery':'site_stop_delivery')}</p>}
        <p>{t('site_state_schedule',{count:plan.scheduled_posts})}</p>
      </>:!error&&<p role="status">{t('operations_refreshing')}</p>}
      {error&&<p role="alert" className="admin-notice admin-notice-warning">{t(error)}</p>}
      <div className="admin-actions">
        {plan&&<button type="button" disabled={busy} className={primary} onClick={()=>void apply()}>
          {t(busy?'saving':uncertain?'retry_exact':enabled?'site_enable':'site_disable')}
        </button>}
        <button type="button" disabled={busy} className={secondary} onClick={dismiss}>{t('close')}</button>
      </div>
    </div>
  </ReviewDialog>
}

type DailyFilter=''|'all'|DailyStatus
const pageSize=20
// Volatile navigation state only. Never persist an inventory or its observations.
let lastList:{owner:string;group:string;query:string;filter:string;sort:string;page:number;open:string;daily:DailyFilter}|undefined
export function clearSiteList(){lastList=undefined}
export function overviewUrl(site:Site){
  const url=new URL(site.manage_url,window.location.href)
  url.searchParams.set('view','overview')
  return url.href
}

export default function Sites({p,t}:{p:Props;t:Translate}) {
  const owner=JSON.stringify([p.address,p.control_actor_key,p.actor?.id])
  return <Inventory key={owner} owner={owner} p={p} t={t}/>
}

function Inventory({p,t,owner}:{p:Props;t:Translate;owner:string}) {
  const [failed,setFailed]=useState('')
  const [changing,setChanging]=useState<Site>()
  const [added,setAdded]=useState('')
  const [destination,setDestination]=useState('')
  const active=useMemo(()=>(p.sites??[]).filter(s=>s.enabled),[p.sites])
  const reuse=p.scope==='control'&&p.actor?.grants.administrator&&p.control_actor_key&&active.length>1
  const target=active.find(s=>s.id===destination)
  const created=added&&active.find(s=>s.public_address===added)
  const [groups,setGroups]=useState<Group[]>([])
  const [groupRead,setGroupRead]=useState<{generation:number;status:'failed'|'ready'}>()
  const [editor,setEditor]=useState<Group|null>()
  const initial=lastList?.owner===owner?lastList:undefined
  const [group,setGroup]=useState(initial?.group??'')
  const [query,setQuery]=useState(initial?.query??'')
  const [filter,setFilter]=useState(initial?.filter??'')
  const [sort,setSort]=useState(initial?.sort??'public')
  const [page,setPage]=useState(initial?.page??0)
  const [open,setOpen]=useState(initial?.open??'')
  const [daily,setDaily]=useState<DailyFilter>(initial?.daily??'')
  useEffect(()=>{
    lastList={owner,group,query,filter,sort,page,open,daily}
  },[owner,group,query,filter,sort,page,open,daily])
  const [generation,refresh]=useState(0)
  const [refreshing,setRefreshing]=useState(false)
  const [denied,setDenied]=useState(false)
  const deny=useCallback(()=>{clearSiteList();setDenied(true)},[])
  const recheck=useCallback(()=>refresh(n=>n+1),[])
  function reload(){
    setRefreshing(true)
    setFailed('')
    const fail=()=>{setFailed('operations_refresh_failed');return false}
    router.reload({
      onSuccess:recheck,
      onHttpException:({status})=>{
        if([401,403,404,419].includes(status))deny()
        return fail()
      },
      onError:fail,onNetworkError:fail,onFinish:()=>setRefreshing(false),
    })
  }

  const groupStatus=groupRead?.generation===generation?groupRead.status:'loading'
  const updateGroups=useEffectEvent((next:Group[])=>{
    setGroups(next)
    if(group&&!next.some(g=>g.id===group)){setGroup('');setDaily('')}
    setGroupRead({generation,status:'ready'})
  })
  useEffect(()=>{
    if(denied)return
    const controller=new AbortController()
    read<{groups:Group[]}>(endpoint(p.address,'site-groups'),controller.signal,p.control_actor_key).then(data=>{
      if(controller.signal.aborted)return
      updateGroups(data.groups)
    }).catch(error=>{
      if(controller.signal.aborted)return
      if(error instanceof AccessLost&&error.status!==404)deny()
      else setGroupRead({generation,status:'failed'})
    })
    return ()=>controller.abort()
  },[p.address,p.control_actor_key,generation,denied,deny])

  const membership=useMemo(()=>{
    const map=new Map<string,Group[]>()
    for(const g of groups)for(const id of g.site_ids){
      if(!map.has(id))map.set(id,[])
      map.get(id)!.push(g)
    }
    return map
  },[groups])
  const selected=groups.find(g=>g.id===group)
  const targets=useMemo(()=>group?active.filter(s=>membership.get(s.id)?.some(g=>g.id===group)):active,[active,membership,group])
  const ready=groupStatus==='ready'&&!refreshing
  const {result,withdraw}=useDaily(p.address,p.control_actor_key,!!daily&&!denied&&!refreshing&&(!group||ready),group,targets,generation,deny,reload)
  const list=useMemo(()=>{
    const term=fold(query)
    const sites=(denied?[]:daily?targets:p.sites??[]).filter(s=>{
      if(daily&&result?.members&&!result.members.has(s.id))return false
      if(!daily&&filter&&s.enabled!==(filter==='active'))return false
      const labels=membership.get(s.id)??[]
      if(group&&!labels.some(g=>g.id===group))return false
      return !term||matches(s,term)||labels.some(g=>fold(g.name).includes(term))
    })
    if(sort==='status')sites.sort((a,b)=>Number(b.enabled)-Number(a.enabled))
    if(sort==='management')sites.sort((a,b)=>a.management_address.localeCompare(b.management_address))
    if(sort==='reverse')sites.reverse()
    return sites
  },[denied,daily,p.sites,targets,query,membership,group,filter,sort,result?.members])
  function statuses(site:Site):DailyStatus[]{
    return result?.rows.get(site.id)?.statuses??['unknown']
  }
  const matchesStatus=(status:DailyFilter)=>!status||status==='all'?list:list.filter(site=>statuses(site).includes(status))
  const filtered=daily&&!result?[]:matchesStatus(daily)
  const lastPage=Math.max(0,Math.ceil(filtered.length/pageSize)-1)
  const current=Math.min(page,lastPage)
  const visible=filtered.slice(current*pageSize,(current+1)*pageSize)
  const rows=useReadings(p.address,p.control_actor_key,daily?visible.filter(s=>s.id===open):visible,open,generation,deny,withdraw)
  useInventoryRefresh(rows,result,generation,recheck)
  function resetPage(){setPage(0);setOpen('')}
  if(denied)return <p role="alert" className="admin-notice admin-notice-warning">{t('inventory_permission')}</p>
  return <>
    {changing&&<Availability site={changing} p={p} t={t} close={refresh=>{
      setChanging(undefined)
      if(refresh){setOpen('');reload()}
    }}/>}
    {reuse&&target&&!denied&&<Suspense fallback={<p role="status">{t('loading_editorial')}</p>}>
      <Reuse key={JSON.stringify([p.address,p.control_actor_key,target.id])} address={p.address} actor={p.control_actor_key!} target={target} sites={active} locale={p.locale} t={t} close={()=>setDestination('')}/>
    </Suspense>}
    {failed&&<p role="alert" className="admin-notice admin-notice-warning">{t(failed)}</p>}
    <Section title={t('sites')} action={<div className="admin-actions">
      <button type="button" className={secondary} disabled={refreshing} onClick={reload}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button>
      <button type="button" className={daily?primary:secondary} data-daily aria-pressed={!!daily}
        onClick={()=>{resetPage();setDaily(daily?'':'all')}}>{t('inventory_daily')}</button>
      {selected&&<button type="button" className={secondary} disabled={!ready} onClick={()=>setEditor(selected)}>{t('inventory_edit')}</button>}
      <button type="button" className={secondary} disabled={!ready} onClick={()=>setEditor(null)}><Plus size={16} aria-hidden="true"/>{t('inventory_add')}</button>
      {p.scope==='control'&&p.actor?.grants.administrator&&<AddSite address={p.address} actor={p.actor.id} csrf={p.csrf} t={t}
        disabled={refreshing} done={url=>{setAdded(url);reload()}}/>}
    </div>}>
      {added&&<p role="status" className="admin-notice admin-notice-info [overflow-wrap:anywhere]"><bdi dir="ltr">{added}</bdi> · {t('site_added')} {reuse&&created&&<button type="button" className={secondary} onClick={()=>setDestination(created.id)}>{t('reuse_site')}</button>}</p>}
      <div className="grid gap-3 border-b border-slate-200 p-4 sm:grid-cols-2 xl:grid-cols-4">
        <label className="min-w-0">{t('inventory_search')}<input type="search" className={inputClass} dir="auto" value={query} onChange={e=>{resetPage();setQuery(e.target.value)}}/></label>
        <label className="min-w-0">{t('inventory_group')}<select className={inputClass} name="site-group" value={group} onChange={e=>{resetPage();setGroup(e.target.value)}}>
          <option value="">{t('inventory_all_groups')}</option>
          {groups.map(g=><option key={g.id} value={g.id} dir="auto">{g.name}</option>)}
        </select></label>
        <label className="min-w-0">{t('inventory_status')}<select className={inputClass} disabled={!!daily} value={daily?'active':filter} onChange={e=>{resetPage();setFilter(e.target.value)}}>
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
      {daily&&<div className="flex flex-wrap items-center gap-3 border-b border-slate-200 p-4">
        <label className="min-w-0 grow basis-60">{t('inventory_daily_filter')}
          <select name="daily-status" className={inputClass} value={daily} onChange={e=>{resetPage();setDaily(e.target.value as DailyFilter)}}>
            {(['all',...dailyStatuses] as const).map(status=><option key={status} value={status}>
              {t('inventory_daily_'+status)}{result?' ('+matchesStatus(status).length.toLocaleString(p.locale)+')':''}
            </option>)}
          </select>
        </label>
        <div className="min-w-0 grow basis-72 space-y-1 text-sm">
          <p className="admin-muted">{t('inventory_daily_help')}</p>
          {result?<p role="status" data-daily-summary>{t('inventory_daily_summary',{count:filtered.length,total:list.length,unknown:matchesStatus('unknown').length})}</p>:
            !(group&&groupStatus==='failed')&&<p role="status">{t('operations_refreshing')}</p>}
          {result?.partial&&<p role="alert" className="text-amber-900">{t('inventory_daily_partial')}</p>}
        </div>
      </div>}
      {groupStatus==='failed'&&<p role="alert" className="admin-notice admin-notice-warning">{t('inventory_groups_failed')}</p>}
      {daily&&!result?null:!visible.length?<Empty>{t(p.sites?.length?'inventory_no_match':'no_sites')}</Empty>:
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
            {site.availability_pending!=null?<Status tone="warning">{t('site_state_incomplete')}</Status>:<Status tone={site.enabled?'success':'neutral'}>{t(site.enabled?'active':'disabled')}</Status>}
            <div className="admin-actions">
              {p.scope==='control'&&p.actor?.grants.administrator&&<button type="button" className={secondary} disabled={refreshing}
                onClick={()=>setChanging(site)}>{t(availabilityLabel(site))}</button>}
              {site.enabled&&<>
              <button type="button" className={secondary} aria-expanded={open===site.id} onClick={()=>setOpen(open===site.id?'':site.id)}>
                {t('details')}<ChevronDown size={16} aria-hidden="true" className={open===site.id?'rotate-180':''}/>
              </button>
              {reuse&&<button type="button" className={secondary} onClick={()=>setDestination(site.id)}>{t('reuse_site')}</button>}
              <Link className={secondary} href={site.manage_url}>{t('accounts')}</Link>
              <Link className={primary} href={overviewUrl(site)}
                onStart={()=>setFailed('')}
                onHttpException={({status})=>{
                  if(status!==403&&status!==404)return
                  setFailed(status===403?'nav_forbidden':'nav_unavailable')
                  return false
                }}
                onNetworkError={()=>{setFailed('nav_disconnected');return false}}
                onSuccess={()=>{requestAnimationFrame(()=>document.querySelector<HTMLElement>('.admin-heading h1')?.focus({preventScroll:true}))}}
              >{t('site_open')}<ChevronRight size={16} className="rtl:rotate-180" aria-hidden="true"/></Link>
              </>}
            </div>
          </div>
          {site.enabled&&(result?<DailyFacts site={site} item={result.rows.get(site.id)} details={rows.get(site.id)}
            expanded={open===site.id} generation={generation} locale={p.locale} t={t}/>:
            <SiteFacts site={site} reading={rows.get(site.id)} expanded={open===site.id} generation={generation} locale={p.locale} t={t}/>)}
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
      if(group&&!next.some(g=>g.id===group)){setGroup('');setDaily('')}
      if(groupStatus==='loading')recheck()
      setEditor(undefined)
    }}/>}
  </>
}
