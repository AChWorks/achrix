// SPDX-License-Identifier: MPL-2.0
import { useCallback, useEffect, useEffectEvent, useMemo, useRef, useState } from 'react'
import type { Site } from './Sites'

type NextSchedule = {
  content_id:string; schedule_id:string
  revision_warning:string|null; connection_warning:string|null
}
type Observation = {
  local_day:string; next_day_at:string
  site_id:string; observed_at:string; available:boolean
  publication_state:'confirmed'|'unpublished'|'recovery'|'unknown'
  next_scheduled_at:string|null; publication_zone:string; next_schedule:NextSchedule|null
  last_post_at:string|null; last_post_on:string|null; posted_today:boolean|null
  last_publication:string|null; pending:number|null; attention:number|null
  details:{theme:string|null; build:string; media_bytes:string|null; connections:number|null; backup:string|null; tls:string|null}|null
}
function deadline(value:Observation){
  const end=Date.parse(value.next_day_at)
  const start=Date.parse(value.observed_at)
  // Treat a late response as unknown, without retrying it in a loop.
  const now=Date.now()
  return end>start&&end>now?Math.min(end,now+end-start):null
}

export type Reading = {generation:number; midnight?:number; value?:Observation; failed?:boolean}

export function endpoint(base:string, action:string, params:Record<string,string>={}) {
  const url=new URL(base)
  url.search=new URLSearchParams({action,...params}).toString()
  return url
}

export class AccessLost extends Error {
  constructor(readonly status:number){super('inventory_access')}
}

export async function read<T>(url:URL,signal:AbortSignal,actor?:string):Promise<T> {
  const headers:Record<string,string>={Accept:'application/json'}
  if(actor)headers['X-AChrix-Workspace-Actor']=actor
  const response=await fetch(url,{signal,headers,redirect:'error',cache:'no-store'})
  if([401,403,404,419].includes(response.status))throw new AccessLost(response.status)
  if(!response.ok)throw new Error('inventory_read')
  return response.json()
}

// Keep ordinary Control navigation independent of tenant availability. Only
// observe the visible page, prioritizing a newly opened row over other reads.
export function useReadings(base:string,actor:string|undefined,visible:Site[],open:string,generation:number,deny:()=>void,withdraw:(id:string)=>void) {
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
          const value=await read<Observation>(endpoint(base,'site-observation',{site,details:site===open?'1':'0'}),signal,actor)
          if(signal.aborted)return
          if(value.site_id!==site)throw new Error('inventory_target')
          const midnight=deadline(value)
          if(!midnight)throw new Error('inventory_stale')
          next.set(site,{generation,value,midnight})
        }catch(error){
          if(signal.aborted)return
          if(error instanceof AccessLost && error.status!==404){deny();controller.abort();return}
          if(error instanceof AccessLost)withdraw(site)
          next.set(site,{generation,value:error instanceof AccessLost?undefined:next.get(site)?.value,failed:true})
        }
        setRows(new Map(next))
      }
    }
    for(let i=0;i<3;i++)void worker()
    return ()=>controller.abort()
  },[base,actor,key,open,generation,deny,withdraw])
  return rows
}

export const dailyStatuses=['posted','scheduled','missing','warning','error','unknown'] as const
export type DailyStatus=typeof dailyStatuses[number]
export type Daily={
  site_id:string; public_url:string; observation:Observation|null; statuses:DailyStatus[]
  scheduled_today:boolean|null; warning_count:number|null
  first_warning:(NextSchedule&{publish_at:string})|null
}
type DailyRequest={group:string;sites:Site[];generation:number}
type DailyResult={request:DailyRequest;rows:Map<string,Daily>;members?:Set<string>;partial:boolean;midnight:number}

// One request identity per scope and refresh. Search, sort, pagination and
// overlapping status filters only refine an already requested result.
export function useDaily(base:string,actor:string|undefined,enabled:boolean,group:string,sites:Site[],generation:number,deny:()=>void,reload:()=>void){
  const request=useMemo(()=>enabled?{group,sites,generation}:null,[enabled,group,sites,generation])
  const [result,setResult]=useState<DailyResult>()
  const syncing=useRef(false)
  const resync=useEffectEvent(reload)
  useEffect(()=>{
    setResult(undefined)
    if(!request)return
    const controller=new AbortController()
    const {signal}=controller
    const targets=new Map(request.sites.map(site=>[site.id,site.public_address]))
    const rows=new Map<string,Daily>()
    const members=new Set<string>()
    async function check(scope:DailyRequest){
      const params:Record<string,string>={}
      if(scope.group)params.group_id=scope.group
      let partial=false,complete=false,changed=false,midnight=Infinity
      try{
        for(;;){
          const page=await read<{items:Daily[];next:string|null}>(endpoint(base,'site-daily',params),signal,actor)
          if(signal.aborted)return
          for(const item of page.items){
            if(targets.get(item.site_id)!==item.public_url){
              changed=true
              continue
            }
            members.add(item.site_id)
            if(rows.has(item.site_id)||(item.observation&&item.observation.site_id!==item.site_id)){
              partial=true
              continue
            }
            if(item.observation){
              const end=deadline(item.observation)
              if(!end){partial=true;continue}
              midnight=Math.min(midnight,end)
            }
            rows.set(item.site_id,item)
          }
          if(page.next===null){complete=true;break}
          if(!page.next||page.next<=(params.after??''))throw new Error('inventory_cursor')
          params.after=page.next
        }
      }catch(error){
        if(signal.aborted)return
        if(error instanceof AccessLost){
          if(error.status!==404){deny();return}
          rows.clear()
        }
        partial=true
      }
      // A complete response can prove that the active catalog changed in
      // another tab. Reconcile once, without looping if the change persists.
      if(complete&&(changed||members.size!==targets.size)&&!syncing.current){
        syncing.current=true
        resync()
        return
      }
      syncing.current=false
      // Unread members of a failed continuation remain unknown. Never infer
      // missing posts from an interrupted check or a changed catalog.
      setResult({request:scope,rows,members:complete?members:undefined,midnight,partial:partial||changed||rows.size!==targets.size})
    }
    void check(request)
    return ()=>controller.abort()
  },[base,actor,request,deny])
  // A later Details read can revoke a single row before the next scan.
  const withdraw=useCallback((id:string)=>setResult(previous=>{
    if(!previous?.rows.has(id))return previous
    const rows=new Map(previous.rows)
    rows.delete(id)
    return {...previous,rows,partial:true}
  }),[])
  return {result:result?.request===request?result:undefined,withdraw}
}

// Use the server's zone boundary, including short/long local days, without
// assuming the browser's zone or a fixed interval. Never poll a hidden tab.
export function useInventoryRefresh(rows:Map<string,Reading>,daily:DailyResult|undefined,generation:number,refresh:()=>void){
  let midnight=daily?.midnight??Infinity
  if(!daily)rows.forEach(row=>{if(row.generation===generation&&row.midnight)midnight=Math.min(midnight,row.midnight)})
  useEffect(()=>{
    let frame=0
    const resume=()=>{
      cancelAnimationFrame(frame)
      if(!document.hidden)frame=requestAnimationFrame(()=>refresh())
    }
    const restore=(event:PageTransitionEvent)=>{if(event.persisted)resume()}
    window.addEventListener('focus',resume)
    window.addEventListener('pageshow',restore)
    document.addEventListener('visibilitychange',resume)
    return ()=>{
      cancelAnimationFrame(frame)
      window.removeEventListener('focus',resume)
      window.removeEventListener('pageshow',restore)
      document.removeEventListener('visibilitychange',resume)
    }
  },[refresh])
  useEffect(()=>{
    if(!Number.isFinite(midnight))return
    const timer=window.setTimeout(()=>{if(!document.hidden)refresh()},Math.max(0,midnight-Date.now()))
    return ()=>window.clearTimeout(timer)
  },[refresh,midnight,generation])
}
