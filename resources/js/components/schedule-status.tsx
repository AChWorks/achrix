// SPDX-License-Identifier: MPL-2.0
import type {Translate} from '../language'
import {Status} from './admin'
import type {Schedule} from './post-schedule'

export type PostStatus=Pick<Schedule,'state'|'publish_at'|'time_zone'|'revision_id'>

export function siteTime(instant:string,zone:string){
  // Some PostgreSQL zone aliases are unsupported by older browsers.
  const date=new Date(instant)
  try{
    const parts=new Intl.DateTimeFormat('en-CA',{
      timeZone:zone,year:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hourCycle:'h23'
    }).formatToParts(date)
    const field=(name:string)=>parts.find(part=>part.type===name)?.value
    return field('year')+'-'+field('month')+'-'+field('day')+' '+field('hour')+':'+field('minute')+' · '+zone
  }catch{return date.toISOString().slice(0,16).replace('T',' ')+' UTC'}
}

export function ScheduleStatus({item,t,zone=item.time_zone}:{item:PostStatus;t:Translate;zone?:string}){
  return <div className="flex flex-wrap items-center gap-2">
    <Status tone={item.state==='attention'?'warning':'neutral'}>{t('schedule_'+item.state)}</Status>
    <time className="min-w-0 break-words" dir="ltr" dateTime={item.publish_at}>{siteTime(item.publish_at,zone)}</time>
  </div>
}

export function ScheduledRevision({item,head,t}:{item?:PostStatus;head:string;t:Translate}){
  return item?<div className="mt-1 space-y-1 text-xs">
    <ScheduleStatus item={item} t={t}/>
    {item.revision_id!==head&&<p>{t('daily_editor_older_revision')}</p>}
  </div>:null
}
