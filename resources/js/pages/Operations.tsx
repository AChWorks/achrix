// SPDX-License-Identifier: MPL-2.0
import { PageActions, primary, secondary, Status, Section } from '../components/admin'
import {Link, router} from '@inertiajs/react'
import {RefreshCw, ShieldCheck} from 'lucide-react'
import {useEffect, useRef, useState, type ReactNode} from 'react'
import {action,request,type Workspace} from '../workspace'
import type {Translate} from '../language'

type HostKind='update'|'capture'|'restore'
type HostTask={id:string;kind:HostKind;target_site:string|null}
type HostReceipt={kind:HostKind;phase:string;task:string;operation_id:string;site?:string|null;artifact?:string|null;outcome?:string|null}
type HostView={installation:string;service_state:string;artifact:string|null;local_health_verified:boolean|null;busy:boolean;recovery_required:boolean;tasks:HostTask[];latest:HostReceipt|null}
type HostReview=HostReceipt & {installation?:string|null;drains_installation?:boolean|null;review_digest?:string|null;
  previous_artifact?:string|null;candidate_version?:string|null;candidate_source?:string|null;registered_sites?:number|null;pending_migrations?:number|null;
  source_installation?:string|null;bundle_sha256?:string|null;public_address?:string|null;management_address?:string|null}
type HostIntent={task:string;operation_id:string}
const terminal=(phase:string)=>phase==='verified'||phase==='cancelled'
function pendingKey(host:HostView,ctx:Workspace){return JSON.stringify(['achrix.host-operation',host.installation,ctx.site,ctx.actor_key])}
function readPending(key:string):HostIntent|null{
  try{
    const value=JSON.parse(sessionStorage.getItem(key)||'null')
    if(value&&typeof value.task==='string'&&typeof value.operation_id==='string')return {task:value.task,operation_id:value.operation_id}
  }catch{/* Browser storage is best effort; the owning native receipt remains authoritative. */}
  return null
}
function sameIntent(a:HostIntent|null|undefined,b:HostIntent|null|undefined){
  return !!a&&!!b&&a.task===b.task&&a.operation_id===b.operation_id
}
export type OperationsView = {
  site: string; public_address: string; management_address: string
  build: {version:string; source_commit:string|null; target:string; profile:string}
  database_ready: boolean
  publication_state: 'unknown'|'recovery'|'unpublished'|'confirmed'
  active_generation: string|null; prepared_operation: string|null; diagnostic: string|null
  host?:HostView; host_unavailable?:boolean
}



function Fact({label,value,technical=false}:{label:string;value:ReactNode;technical?:boolean}){
  return <div className="min-w-0 space-y-1"><dt className="text-sm text-slate-600">{label}</dt><dd className="text-sm font-medium [overflow-wrap:anywhere]">{technical?<bdi className="[overflow-wrap:anywhere]">{value}</bdi>:value}</dd></div>
}

function HostMaintenance({host,ctx,t,refresh}:{host:HostView;ctx:Workspace;t:Translate;refresh:()=>void}){
  const key=pendingKey(host,ctx)
  const [review,setReview]=useState<HostReview|null>(null)
  const [busy,setBusy]=useState(false)
  const [uncertain,setUncertain]=useState(false)
  const [result,setResult]=useState<HostReview|null>(null)
  const [pending,setPending]=useState<HostIntent|null>(()=>readPending(key))
  const active=useRef(false)
  const reviewTitle=useRef<HTMLHeadingElement>(null)
  const opener=useRef<HTMLButtonElement|null>(null)
  const latest=host.latest
  const remember=(intent:HostIntent|null)=>{
    setPending(intent)
    try{if(intent)sessionStorage.setItem(key,JSON.stringify(intent));else sessionStorage.removeItem(key)}catch{/* No credential or acknowledgement is stored. */}
  }
  const clear=(intent:HostIntent)=>{
    if(sameIntent(readPending(key),intent))try{sessionStorage.removeItem(key)}catch{/* Current document also retains intent. */}
    setPending(previous=>sameIntent(previous,intent)?null:previous)
  }
  useEffect(()=>{
    if(latest&&terminal(latest.phase)){
      if(sameIntent(latest,pending)){clear(latest);setUncertain(false)}
      setResult(previous=>sameIntent(previous,latest)?null:previous)
      setReview(previous=>sameIntent(previous,latest)?null:previous)
    }
  },[latest,pending])
  useEffect(()=>{if(review)reviewTitle.current?.focus()},[review])
  const closeReview=()=>{setReview(null);setUncertain(false);requestAnimationFrame(()=>opener.current?.focus())}
  const start=()=>{if(active.current)return false;active.current=true;setBusy(true);setUncertain(false);return true}
  const finish=()=>{active.current=false;setBusy(false)}
  const begin=async(task:string,operation_id:string=crypto.randomUUID())=>{
    if(!start())return
    setResult(null);setReview(null)
    try{
      const response=await request<HostReview>(action(ctx,'host-operation-review'),ctx,{task,operation_id})
      if(!sameIntent(response,{task,operation_id}))throw new Error('unexpected_operation')
      if(terminal(response.phase)){clear(response);setResult(response);refresh()}
      else setReview(response)
    }catch{setUncertain(true)}
    finally{finish()}
  }
  const apply=async()=>{
    if(!review?.review_digest||!start())return
    const exact={task:review.task,operation_id:review.operation_id}
    // Preserve only request identity before transmission. Never persist
    // authority, credentials or a reviewed digest across a browser reload.
    remember(exact)
    try{
      const response=await request<HostReview>(action(ctx,'host-operation-apply'),ctx,{...exact,review_digest:review.review_digest})
      if(!sameIntent(response,exact))throw new Error('unexpected_operation')
      if(terminal(response.phase))clear(exact)
      setResult(response);setReview(null)
    }catch{setUncertain(true)}
    finally{finish();refresh()}
  }
  const pendingTask=pending&&host.tasks.find(task=>task.id===pending.task)
  const showPending=!!pendingTask&&!sameIntent(latest,pending)
  const displayedResult=result&&!sameIntent(result,latest)?result:null
  return <>
    <p className="admin-muted text-sm">{t('operations_host_authority')}</p>
    <p className="flex items-start gap-2 text-sm"><ShieldCheck size={18} aria-hidden="true" className="shrink-0"/>{t(host.tasks.length?'operations_host_enrolled':'operations_no_tasks')}</p>
    <dl className="grid gap-3 sm:grid-cols-2">
      <Fact label={t('operations_installation')} value={host.installation} technical/>
      <Fact label={t('operations_local_health')} value={<Status tone={host.local_health_verified?'success':'warning'}>{t(host.local_health_verified?'operations_verified':'operations_unknown')}</Status>}/>
    </dl>
    {host.busy&&<p role="status" className="text-sm">{t('operations_host_busy')}</p>}
    {host.recovery_required&&<p role="status" className="admin-notice admin-notice-warning">{t('operations_host_recovery')}</p>}
    {latest&&<div className="space-y-3 rounded-lg border border-slate-200 p-3">
      <h3 className="font-medium">{t('operations_latest')}</h3>
      <dl className="grid gap-3 sm:grid-cols-2"><Fact label={t('operations_task')} value={t('operations_kind_'+latest.kind)}/><Fact label={t('operations_stage')} value={<Status tone={latest.phase==='verified'?'success':terminal(latest.phase)?'neutral':'warning'}>{t('operations_phase_'+latest.phase)}</Status>}/><Fact label={t('operations_request_reference')} value={latest.operation_id} technical/></dl>
      {host.recovery_required&&!host.busy&&<button type="button" className={secondary} disabled={busy||!!review} onClick={e=>{opener.current=e.currentTarget;void begin(latest.task,latest.operation_id)}}>{t('operations_resume')}</button>}
    </div>}
    {showPending&&pending&&<div className="space-y-2 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm">
      <p role="status">{t('operations_pending_request')}</p>
      <dl><Fact label={t('operations_request_reference')} value={pending.operation_id} technical/></dl>
      <button type="button" className={secondary} disabled={busy||host.busy||!!review} onClick={e=>{opener.current=e.currentTarget;void begin(pending.task,pending.operation_id)}}>{t('operations_resume')}</button>
    </div>}
    <div className="divide-y divide-slate-200">{host.tasks.map(task=><div key={task.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
      <div className="min-w-0"><h3 className="text-sm font-medium">{t('operations_kind_'+task.kind)}</h3><p className="break-all text-xs text-slate-600">{task.target_site?<bdi>{task.target_site}</bdi>:t('operations_scope_installation')}</p></div>
      <button type="button" className={secondary} disabled={busy||host.busy||host.recovery_required||!!review} onClick={e=>{opener.current=e.currentTarget;void begin(task.id,pending?.task===task.id?pending.operation_id:undefined)}}>{t('operations_review')}</button>
    </div>)}</div>
    {busy&&<p role="status" className="admin-muted text-sm">{t('operations_wait')}</p>}
    {review&&<section aria-label={t('operations_review')} className="space-y-3 rounded-lg border border-slate-300 p-4">
      <h3 ref={reviewTitle} tabIndex={-1} className="font-semibold">{t('operations_review')}</h3>
      <dl className="grid gap-3 sm:grid-cols-2">
        <Fact label={t('operations_task')} value={t('operations_kind_'+review.kind)}/>
        {review.kind==='update'?<>
          <Fact label={t('operations_scope')} value={t('operations_scope_installation')}/>
          {review.candidate_version&&<Fact label={t('operations_candidate_version')} value={review.candidate_version} technical/>}
          {review.registered_sites!=null&&<Fact label={t('operations_registered_sites')} value={String(review.registered_sites)} technical/>}
          {review.pending_migrations!=null&&<Fact label={t('operations_pending_migrations')} value={String(review.pending_migrations)} technical/>}
        </>:review.site&&<Fact label={t(review.kind==='capture'?'operations_source_site':'operations_target_site')} value={review.site} technical/>}
        {review.public_address&&<Fact label={t(review.kind==='restore'?'operations_source_public':'public_address')} value={review.public_address} technical/>}
        {review.management_address&&<Fact label={t(review.kind==='restore'?'operations_source_management':'management_address')} value={review.management_address} technical/>}
      </dl>
      <p className="text-sm text-slate-700">{t('operations_effect_'+review.kind)}</p>
      <p className="admin-notice admin-notice-warning">{t('operations_drain_warning')}</p>
      <details className="rounded-lg bg-slate-50 p-3 text-sm">
        <summary className="cursor-pointer font-medium">{t('details')}</summary>
        <dl className="mt-3 grid gap-3 sm:grid-cols-2">
          <Fact label={t('operations_installation')} value={review.installation??host.installation} technical/>
          <Fact label={t('operations_request_reference')} value={review.operation_id} technical/>
          {review.previous_artifact&&<Fact label={t('operations_previous_artifact')} value={review.previous_artifact} technical/>}
          {review.artifact&&<Fact label={t('operations_artifact')} value={review.artifact} technical/>}
          {review.candidate_source&&<Fact label={t('operations_source')} value={review.candidate_source} technical/>}
          {review.source_installation&&<Fact label={t('operations_source_installation')} value={review.source_installation} technical/>}
          {review.bundle_sha256&&<Fact label={t('operations_bundle_sha256')} value={review.bundle_sha256} technical/>}
        </dl>
      </details>
      <div className="flex flex-wrap gap-2">
        <button type="button" className={primary} disabled={busy||!review.review_digest||uncertain} onClick={apply}>{t('operations_confirm')}</button>
        {uncertain&&<button type="button" className={secondary} disabled={busy} onClick={()=>begin(review.task,review.operation_id)}>{t('operations_resume')}</button>}
        <button type="button" className={secondary} disabled={busy} onClick={closeReview}>{t('operations_close_review')}</button>
      </div>
    </section>}
    {uncertain&&<p role="alert" className="admin-notice admin-notice-warning">{t('operations_host_uncertain')}</p>}
    {displayedResult&&<p role="status" className="rounded-lg bg-slate-50 p-3 text-sm">{t('operations_phase_'+displayedResult.phase)} · <bdi className="break-all">{displayedResult.operation_id}</bdi></p>}
  </>
}

export default function Operations({value:v,t,back,publication,ctx}:{value:OperationsView;t:Translate;back:string;publication:string;ctx:Workspace}){
  const [refreshing,setRefreshing]=useState(false)
  const [failed,setFailed]=useState(false)
  const refresh=()=>{
    setRefreshing(true);setFailed(false)
    const fail=()=>{setFailed(true);return false}
    router.reload({onError:fail,onNetworkError:fail,onHttpException:fail,onFinish:()=>setRefreshing(false)})
  }
  const service=v.host?.service_state
  const recovery=v.publication_state==='recovery'
  return <div className="space-y-4">
    <PageActions>
      <button type="button" className={secondary} disabled={refreshing} onClick={refresh}>
        <RefreshCw size={16} aria-hidden="true"/>{t(refreshing?'operations_refreshing':'operations_refresh')}
      </button>
    </PageActions>
    {failed&&<p role="alert" className="admin-notice admin-notice-warning">{t('operations_refresh_failed')}</p>}
    {recovery&&<p role="status" className="admin-notice admin-notice-warning">{t('operations_recovery_note')}</p>}
    <div className="admin-overview-grid admin-operations" aria-busy={refreshing}>
      <section className="admin-card" aria-labelledby="operations-status">
        <h2 id="operations-status" className="admin-card-head font-semibold">{t('operations_system_status')}</h2>
        <div className="admin-card-pad space-y-4">
          <dl className="admin-facts">
            <Fact label={t('operations_management')} value={<Status>{t('operations_responding')}</Status>}/>
            <Fact label={t('operations_database')} value={<Status tone={v.database_ready?'success':'warning'}>{t(v.database_ready?'operations_verified':'operations_unknown')}</Status>}/>
            <Fact label={t('operations_host_state')} value={
              <Status tone={!v.host&&!v.host_unavailable?'neutral':!service?'warning':service==='failed'?'danger':service==='active'?'success':'neutral'}>
                {service?t('operations_service_'+service):t(v.host_unavailable||v.host?'operations_unknown':'daily_host_off')}
              </Status>}/>
            <Fact label={t('publication')} value={
              <Status tone={v.publication_state==='confirmed'?'success':v.publication_state==='unpublished'?'neutral':'warning'}>
                {t('operations_publication_'+v.publication_state)}
              </Status>}/>
            <Fact label={t('operations_version')} value={v.build.version} technical/>
            <Fact label={t('public_address')} value={v.public_address} technical/>
            <Fact label={t('management_address')} value={v.management_address} technical/>
          </dl>
          <p className="admin-muted text-sm">{t('operations_readiness_note')}</p>
          <details className="rounded-lg bg-slate-50 p-3 text-sm">
            <summary className="cursor-pointer font-medium">{t('operations_diagnostics')}</summary>
            <dl className="mt-3 grid gap-3 sm:grid-cols-2">
              <Fact label={t('operations_site_id')} value={v.site} technical/>
              <Fact label={t('operations_source')} value={v.build.source_commit??t('operations_unknown')} technical={!!v.build.source_commit}/>
              <Fact label={t('operations_build_target')} value={v.build.target+' / '+v.build.profile} technical/>
              {v.diagnostic&&<Fact label={t('operations_diagnostic')} value={v.diagnostic} technical/>}
              <Fact label={t('operations_recorded_generation')} value={v.active_generation??t('operations_none')} technical={!!v.active_generation}/>
              {v.prepared_operation&&<Fact label={t('operations_receipt')} value={v.prepared_operation} technical/>}
            </dl>
          </details>
          {ctx.can_publish&&<div className="flex flex-wrap items-center justify-between gap-2"><h3>{t('publication')}</h3><Link href={publication} className={recovery?primary:'admin-text-link text-sm'}>{t('operations_publication_open')}</Link></div>}
          <Link href={back} className="admin-text-link text-sm">{t('operations_back')}</Link>
        </div>
      </section>
      <Section title={t('operations_host_tasks')}>
        <div className="admin-card-pad space-y-4">
          {v.host?<HostMaintenance key={pendingKey(v.host,ctx)} host={v.host} ctx={ctx} t={t} refresh={refresh}/>:<>
            <Status tone={v.host_unavailable?'warning':'neutral'}>{t(v.host_unavailable?'operations_unknown':'daily_host_off')}</Status>
            <p className="admin-muted text-sm">{t(v.host_unavailable?'operations_host_unavailable':'operations_host_note')}</p>
            <details><summary className="cursor-pointer text-sm font-medium">{t('details')}</summary>
            <div className="divide-y divide-slate-200">
              {['update','backup','transfer'].map(task=><div key={task} className="py-3">
                <h3 className="text-sm font-semibold">{t('operations_'+task)}</h3>
                <p className="admin-muted mt-1 text-sm">{t('operations_'+task+'_help')}</p>
              </div>)}
            </div></details>
          </>}
        </div>
      </Section>
    </div>
  </div>
}
