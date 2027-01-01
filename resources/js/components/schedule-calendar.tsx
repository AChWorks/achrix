// SPDX-License-Identifier: MPL-2.0
import {useEffect,useState} from 'react'
import {Link} from '@inertiajs/react'
import {action,address,request, failureMessage,type Workspace} from '../workspace'
import type {List} from './post-schedule'
import type {Translate} from '../language'
import {secondary,panel} from './admin'

function dateKey(instant:Date,timeZone:string){
  const parts=new Intl.DateTimeFormat('en-CA',{timeZone,day:'2-digit',month:'2-digit',year:'numeric'}).formatToParts(instant)
  return ['year','month','day'].map(key=>parts.find(p=>p.type===key)?.value).join('-')
}

export default function ScheduleCalendar({ctx,t,locale,scheduleVersion,filters}:{ctx:Workspace;t:Translate;locale:string;scheduleVersion:number;filters:Record<string,string>}){
  const [month,setMonth]=useState(''),[data,setData]=useState<List|null>(null),[error,setError]=useState('')
  const [version,reload]=useState(0)
  useEffect(()=>{
    let valid=true
    setError('');setData(null)
    async function load(){
      const endpoint=action(ctx,'schedule/schedule_list')
      const list=await request<List>(endpoint,ctx,{month:month||undefined},()=>valid)
      if(!valid)return
      if(!month){setMonth(dateKey(new Date(),list.time_zone).slice(0,7));return}
      while(list.next&&valid){
        const next=await request<List>(endpoint,ctx,{month,after:list.next},()=>valid)
        if(next.time_zone!==list.time_zone||list.next===next.next)throw Error('calendar_changed')
        list.items.push(...next.items);list.next=next.next
      }
      if(valid)setData(list)
    }
    void load().catch(e=>{if(valid)setError(failureMessage(e,'schedule_failed'))})
    return ()=>{valid=false}
  },[month,ctx.site,ctx.actor_key,version,scheduleVersion])
  const first=new Date(month+'-01T00:00:00Z')
  const move=(n:number)=>{
    first.setUTCMonth(first.getUTCMonth()+n)
    if(first.getUTCFullYear()>0&&first.getUTCFullYear()<10000)setMonth(first.toISOString().slice(0,7))
  }
  const days=month?new Date(Date.UTC(first.getUTCFullYear(),first.getUTCMonth()+1,0)).getUTCDate():0
  const fa=locale.startsWith('fa'),start=fa?6:0
  const byDate=new Map<string,List['items']>()
  if(data)for(const item of data.items){
    const key=dateKey(new Date(item.publish_at),data.time_zone)
    if(!byDate.has(key))byDate.set(key,[])
    byDate.get(key)!.push(item)
  }
  return <section className={panel+' space-y-3'}>
    <header className="flex flex-wrap items-center gap-2">
      <button type="button" className={secondary} disabled={!month} onClick={()=>move(-1)}>{t('cal_previous')}</button>
      <input aria-label={t('cal_month')} className="min-w-0 max-w-full" type="month" value={month} onChange={e=>{if(e.target.value)setMonth(e.target.value)}}/>
      <button type="button" className={secondary} disabled={!month} onClick={()=>move(1)}>{t('cal_next')}</button>
      <bdi className="admin-muted text-sm">{data?.time_zone}</bdi>
      <button type="button" className="admin-text-link" onClick={()=>reload(v=>v+1)}>{t('editor_refresh_status')}</button>
    </header>
    {error?<p role="alert">{t(error)}</p>:!data?<p role="status">{t('loading_editorial')}</p>:
      <div className="grid gap-px sm:grid-cols-7">
        {Array.from({length:7},(_,i)=><span className="hidden text-center text-xs sm:block" key={i}>{new Date(Date.UTC(2025,5,1+i+start)).toLocaleDateString(locale,{weekday:'short',timeZone:'UTC'})}</span>)}
        {Array.from({length:(first.getUTCDay()-start+7)%7},(_,i)=><div className="hidden sm:block" key={'space'+i}/>)}
        {Array.from({length:days},(_,i)=>{
          const date=month+'-'+String(i+1).padStart(2,'0'),rows=byDate.get(date)??[]
          return <div key={date} className={'min-w-0 rounded border border-slate-200 p-2 text-sm sm:min-h-20 '+(rows.length?'':'hidden sm:block')}>
            <time dateTime={date}>{(i+1).toLocaleString(locale)}</time>
            {rows.map(row=><Link key={row.schedule_id} href={address(ctx,{view:'posts',...filters,content:row.content_id,revision:row.revision_id})} className="admin-text-link block break-words">
              <time dateTime={row.publish_at}>{new Date(row.publish_at).toLocaleTimeString(locale,{hour:'2-digit',minute:'2-digit',timeZone:data.time_zone})}</time> <bdi>{row.title}</bdi>
              {row.state!=='scheduled'&&<span> · {t('schedule_'+row.state)}</span>}
            </Link>)}
          </div>
        })}
        {!data.items.length&&<p className="admin-muted sm:col-span-7">{t('cal_empty')}</p>}
      </div>}
  </section>
}
