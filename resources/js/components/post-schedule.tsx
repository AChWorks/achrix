// SPDX-License-Identifier: MPL-2.0
import {useEffect,useState} from 'react'
import {CalendarClock} from 'lucide-react'
import {Link,router} from '@inertiajs/react'
import {action,address,request,RequestFailure,failureMessage,known,type Workspace} from '../workspace'
import type {Translate} from '../language'
import {ReviewDialog,primary,secondary,inputClass} from './admin'
import {displayRoute} from './content-state'
import {useAlive} from './admin-hooks'
import {ScheduleStatus} from './schedule-status'

export type Schedule={
  schedule_id:string;content_id:string;revision_id:string;title:string
  local_time:string;time_zone:string;publish_at:string
  state:'scheduled'|'attention'|'processing'|'confirmed'|'cancelled'
  error:string|null;public_url:string|null
  revision_warning:string|null;connection_warning:string|null
}
export type List={time_zone:string;items:Schedule[];next:string|null}
type Target={content_id:string;expected_schedule:string}
type Change=
  |{op:'save';input:{content_id:string;revision_id:string;expected_schedule:string|null;local_time:string;time_zone:string}}
  |{op:'publish_now'|'cancel';input:Target}
  |{op:'timezone';input:{expected_zone:string;time_zone:string}}
type Operation=Change&{operation_id:string}
type Editor={
  content:string;title:string;revision:string|null;dirty:boolean
  canSave:boolean;busy:boolean;save:()=>Promise<string|null>;refresh:()=>void
}

export function PublicationLink({url}:{url?:string|null}){
  if(!url||!/^https?:\/\//i.test(url))return null
  return <a dir="ltr" className="admin-text-link break-all" href={url} target="_blank" rel="noopener noreferrer">{displayRoute(url)}</a>
}

const guidance:Record<string,string>={
  route_already_owned:'schedule_reserved',
  revision_changed:'schedule_latest',
  authority_unavailable:'schedule_authority',
  renewal_needed:'schedule_renew',
  grant_expires_before_publication:'schedule_expiry',
  site_disabled:'schedule_paused',
  site_placement_changed:'schedule_moved',
  check_unavailable:'schedule_check_unavailable',
  schedule_conflict:'schedule_latest',
  publication_conflict:'schedule_publication',
  invalid_publication:'schedule_invalid',
}

function ScheduleTime({item,t,zone}:{item:Schedule;t:Translate;zone:string}){
  return <div className="space-y-1 text-sm">
    <ScheduleStatus item={item} t={t} zone={zone}/>
    {item.time_zone!==zone&&<p className="admin-muted text-xs">{t('daily_editor_original_time')} <bdi dir="ltr">{item.local_time.replace('T',' ')} · {item.time_zone}</bdi></p>}
    {zone!=='UTC'&&item.time_zone!=='UTC'&&<p className="admin-muted text-xs"><bdi dir="ltr">{new Date(item.publish_at).toISOString().slice(0,16).replace('T',' ')} UTC</bdi></p>}
    {[item.revision_warning,item.connection_warning,item.error].map(code=>code&&
      <p key={code} className="admin-notice admin-notice-warning">{t(guidance[code]??'schedule_attention_help')}</p>)}
    {item.error&&<details><summary className="cursor-pointer">{t('details')}</summary><bdi className="break-all">{item.error}</bdi></details>}
  </div>
}

function problem(error:unknown){
  if(error instanceof RequestFailure){
    if(error.status===409)return 'schedule_conflict'
    if(error.status===403)return 'nav_forbidden'
    if(error.status===422&&error.diagnostic==='invalid_schedule_time')return 'invalid_schedule_time'
  }
  return failureMessage(error,'schedule_failed')
}

export function PostSchedule({ctx,t,editor,filters,onChanged,openErrors=false,linkedSchedule}:{linkedSchedule?:string|null;openErrors?:boolean;ctx:Workspace;t:Translate;editor?:Editor;filters?:Record<string,string>;onChanged?:()=>void}){
  const alive=useAlive()
  const [open,setOpen]=useState(false),[busy,setBusy]=useState(false)
  const [attention,setAttention]=useState(false)
  const [list,setList]=useState<List|null>(null),[after,setAfter]=useState<string>()
  const [editing,setEditing]=useState<Schedule|null>(null),[time,setTime]=useState('')
  const [zones,setZones]=useState<string[]|null>(null),[zone,setZone]=useState('')
  const [result,setResult]=useState<Schedule|null>(null),[error,setError]=useState('')
  const [retry,setRetry]=useState<Operation|null>(null)
  const [zoneSaved,setZoneSaved]=useState(false)
  const [draftSaved,setDraftSaved]=useState(false)
  const label=t(editor?'schedule_post':'schedule_list')
  const changeTime=!!(editor||editing)
  const blocked=busy||!!retry||error==='schedule_conflict'
  const canSubmit=!blocked&&editing?.state!=='processing'&&!!time&&editor?.canSave!==false
  const endpoint=(name:string)=>action(ctx,'schedule/schedule_'+name)
  const live=()=>alive.current

  function edit(item?:Schedule,siteZone=list?.time_zone){
    setEditing(item??null)
    // Never silently reinterpret an existing wall time in a different zone.
    setTime(item&&item.time_zone===siteZone?item.local_time:'')
    setError('');setZoneSaved(false)
  }

  useEffect(()=>{
    if(openErrors){setOpen(true);void load(undefined,true)}
    else if(linkedSchedule&&editor){setOpen(true);void load(undefined,false,linkedSchedule)}
  },[openErrors,linkedSchedule])

  async function load(cursor?:string,errors=attention,expected?:string){
    setAttention(errors)
    setBusy(true);setList(null);setAfter(cursor);setResult(null);setZones(null);setDraftSaved(false);edit()
    try{
      const data=await request<List>(endpoint('list'),ctx,{content_id:editor?.content,after:cursor,attention_only:errors||undefined},live)
      if(!live())return
      setList(data)
      if(editor){
        edit(data.items[0],data.time_zone)
        // The inventory is a snapshot. Review the current schedule, never
        // submit against a replacement or cancelled job from the old link.
        if(expected&&data.items[0]?.schedule_id!==expected)setError('schedule_conflict')
      }
    }catch(e){if(live())setError(problem(e))}
    finally{if(live())setBusy(false)}
  }

  async function chooseZone(){
    setBusy(true);setError('');setZoneSaved(false)
    try{
      const data=await request<{zones:string[]}>(endpoint('zones'),ctx,{},live)
      if(live()){setZone(list!.time_zone);setZones(data.zones)}
    }catch(e){if(live())setError(problem(e))}
    finally{if(live())setBusy(false)}
  }

  async function submit(change:Change,operation_id:string=crypto.randomUUID()){
    const exact={...change,operation_id}
    setBusy(true);setError('');setZoneSaved(false)
    let sent=false
    try{
      const body={...exact.input,operation_id}
      const dispatch=()=>{sent=live();return sent}
      if(exact.op==='timezone'){
        const data=await request<{time_zone:string}>(endpoint(exact.op),ctx,body,dispatch)
        if(!live())return
        if(data.time_zone!==exact.input.time_zone)throw new Error('unexpected_timezone')
        setList({...list!,time_zone:data.time_zone});setZones(null);setZoneSaved(true)
      }else{
        const data=await request<Schedule>(endpoint(exact.op),ctx,body,dispatch)
        if(!live())return
        if(data.content_id!==exact.input.content_id||!data.schedule_id||
          (exact.op==='save'?data.revision_id!==exact.input.revision_id:data.schedule_id!==exact.input.expected_schedule))
          throw new Error('unexpected_schedule')
        const original=list?.items.find(row=>row.content_id===data.content_id)
        setResult({...data,title:data.title||editor?.title||original?.title||''})
        if(editor&&data.state==='confirmed')editor.refresh()
      }
      if(!editor){
        onChanged?.()
        router.reload()
      }
      setRetry(null)
    }catch(e){
      if(!live())return
      // A refused retry cannot settle an earlier, unacknowledged write.
      if(retry||(sent&&!known(e))){
        setRetry(exact);setError(known(e)?problem(e):failureMessage(e,'schedule_uncertain'))
      }else{
        setRetry(null);setError(problem(e))
      }
    }finally{if(live())setBusy(false)}
  }

  async function save(){
    let revision:string|null|undefined=editor?.revision??editing?.revision_id
    if(editor&&(editor.dirty||!revision)){
      setBusy(true)
      revision=await editor.save()
      if(!live())return
      if(!revision){setBusy(false);setOpen(false);return}
      setDraftSaved(true)
    }
    if(!revision)return
    await submit({op:'save',input:{content_id:editor?.content??editing!.content_id,revision_id:revision,
      expected_schedule:editing?.schedule_id??null,local_time:time,time_zone:list!.time_zone}})
  }

  function controls(item:Schedule){
    const input={content_id:item.content_id,expected_schedule:item.schedule_id}
    return <div className="admin-actions">
      {!editor&&<button type="button" className={secondary} disabled={blocked||item.state==='processing'} onClick={()=>edit(item)}>{t('schedule_edit')}</button>}
      <button type="button" className={secondary} disabled={blocked||item.state==='processing'} onClick={()=>void submit({op:'cancel',input})}>{t('schedule_cancel')}</button>
      {!editor&&<button type="button" className={secondary} disabled={blocked||item.state==='processing'} onClick={()=>void submit({op:'publish_now',input})}>{t('editor_publish_now')}</button>}
    </div>
  }

  return <>
    <button type="button" className={secondary} aria-haspopup="dialog" disabled={editor?.busy&&!retry} onClick={()=>{
      setOpen(true)
      if(!retry)void load(undefined,false)
    }}><CalendarClock size={16} aria-hidden="true"/>{label}</button>
    {open&&<ReviewDialog title={label} wide={!editor} busy={busy} close={()=>setOpen(false)}>
      {result?<div role="status" className="space-y-3">
        <p dir="auto" className="break-words font-semibold">{result.title}</p>
        {result.state==='confirmed'?<>
          <p>{t('publication_confirmed')}</p>
          <PublicationLink url={result.public_url}/>
        </>:result.state==='cancelled'?<p>{t('schedule_cancelled')}</p>:<ScheduleTime item={result} t={t} zone={list!.time_zone}/>}
      </div>:list&&(zones?<form className="space-y-3" onSubmit={event=>{
        event.preventDefault()
        if(!blocked&&zone!==list.time_zone)void submit({op:'timezone',input:{expected_zone:list.time_zone,time_zone:zone}})
      }}>
        <label>{t('schedule_site_zone')}
          <select dir="ltr" className={inputClass} disabled={blocked} value={zone} onChange={e=>setZone(e.target.value)}>
            {zones.map(value=><option key={value}>{value}</option>)}
          </select>
        </label>
        <p className="admin-muted text-sm">{t('schedule_zone_help')}</p>
        <button className={primary} disabled={blocked||zone===list.time_zone}>{t('save')}</button>
      </form>:changeTime?<div className="space-y-3">
        <p className="break-words font-semibold" dir="auto">{editor?.title??editing?.title}</p>
        {editing&&<ScheduleTime item={editing} t={t} zone={list!.time_zone}/>}
        {editing&&editor&&editing.revision_id!==editor.revision&&<p className="admin-notice admin-notice-warning">{t('schedule_revision_changed')}</p>}
        <form className="space-y-3" onSubmit={event=>{event.preventDefault();if(canSubmit)void save()}}>
          <label>{t('schedule_time')} · <bdi dir="ltr">{list.time_zone}</bdi>
            <input type="datetime-local" className={inputClass+' min-w-0'} dir="ltr" required value={time}
              disabled={blocked} onChange={e=>{setTime(e.target.value);setError('')}} aria-invalid={error==='invalid_schedule_time'} aria-describedby="schedule-help"/>
          </label>
          <p className="admin-muted text-sm" id="schedule-help">{t('schedule_revision_help')}</p>
          <div className="admin-actions">
            <button className={primary} disabled={!canSubmit}>
              {t(editor&&(editor.dirty||!editor.revision)?'schedule_draft':editing?'schedule_edit':'schedule_save')}
            </button>
            {editor&&editing&&controls(editing)}
          </div>
        </form>
      </div>:<>
        <div className="admin-editor-actions text-sm">
          <p>{t('schedule_site_zone')} · <bdi dir="ltr">{list.time_zone}</bdi></p>
          <button type="button" className="admin-text-link" disabled={blocked} onClick={()=>void chooseZone()}>{t('schedule_change_zone')}</button>
        </div>
        {zoneSaved&&<p role="status" className="admin-notice">{t('schedule_zone_saved')}</p>}
        {attention&&<div className="admin-editor-actions text-sm">
          <strong>{t('inventory_attention')}</strong>
          <button type="button" className="admin-text-link" disabled={blocked} onClick={()=>void load(undefined,false)}>{t('schedule_show_all')}</button>
        </div>}
        {!list.items.length&&<p className="admin-muted">{t(attention?'schedule_no_errors':'schedule_empty')}</p>}
        {list.items.map(item=><section className="space-y-2 border-t border-slate-200 pt-3" key={item.schedule_id}>
          <h3 className="break-words font-semibold">{ctx.can_read?<Link href={address(ctx,{view:'posts',...filters,content:item.content_id})} className="admin-text-link"><bdi>{item.title}</bdi></Link>:<bdi>{item.title}</bdi>}</h3>
          <ScheduleTime item={item} t={t} zone={list!.time_zone}/>
          {ctx.can_read&&<a href={action(ctx,'content-preview',{content:item.content_id,revision:item.revision_id})} target="_blank" rel="noopener" className="admin-text-link block w-fit text-sm">{t('preview_saved')}</a>}
          {controls(item)}
        </section>)}
        {list.next&&<button type="button" className={secondary} disabled={blocked} onClick={()=>void load(list.next!)}>{t('next_page')}</button>}
      </>)}
      {busy&&<p role="status" className="admin-muted">{t('schedule_working')}</p>}
      {retry&&error&&error!=='schedule_uncertain'&&<p role="status" className="admin-notice">{t('schedule_uncertain')}</p>}
      {draftSaved&&error&&!retry&&<p role="status" className="admin-notice">{t('daily_editor_saved_unscheduled')}</p>}
      {error&&<p role="alert" className="admin-notice admin-notice-warning">{t(error)}</p>}
      <div className="admin-actions justify-end">
        {retry?<button type="button" className={primary} disabled={busy} onClick={()=>void submit(retry,retry.operation_id)}>{t('retry_exact')}</button>
          :(!editor||error)&&<button type="button" className={secondary} disabled={busy} onClick={()=>void load(!editor&&(result||editing||zones)?after:undefined)}>
            {t(!editor&&(result||editing||zones)?'schedule_list':after?'editor_first_page':'schedule_refresh')}
          </button>}
        <button type="button" className={secondary} disabled={busy} onClick={()=>setOpen(false)}>{t('close')}</button>
      </div>
    </ReviewDialog>}
  </>
}
