// SPDX-License-Identifier: MPL-2.0
import {Link,router} from '@inertiajs/react'
import {useEffect,useRef,useState} from 'react'
import type {Translate} from '../language'
import {action,address,failureMessage,known,request,type Workspace} from '../workspace'
import {secondary} from './admin'
import {useAlive,useLeaveGuard} from './admin-hooks'

type Row={id:string;title:string;head_revision:string;trashed:boolean;active_revision:string|null;intended_revision:string|null}
type Action='trash'|'restore'|'duplicate'
type Selection={operation_id:string;content_id:string;expected_head:string}
type Receipt={action:string;operation_id:string;content_id:string;revision_id:string;source_content_id:string|null;source_revision_id:string|null}
type ResponseItem={operation_id:string;content_id:string;status:string;receipt:Receipt|null}
type Entry={kind:Action;item:Selection;title?:string;status:string;receipt?:Receipt}

// Persist exact pending identities only. Browser storage is never evidence
// that the server committed and never contains a title, path or document.
function restore(key:string):Entry[]{
  try{
    const saved=JSON.parse(sessionStorage.getItem(key)||'[]')
    if(Array.isArray(saved))return saved.flatMap(({kind,item})=>
      ['trash','restore','duplicate'].includes(kind)&&typeof item?.operation_id==='string'&&
      typeof item?.content_id==='string'&&typeof item?.expected_head==='string'?
      [{kind,item:{operation_id:item.operation_id,content_id:item.content_id,expected_head:item.expected_head},status:'unconfirmed'}]:[])
  }catch{/* Storage is optional. */}
  return []
}

function matches({kind,item}:Entry,r:Receipt){
  return r.action===kind&&item.operation_id===r.operation_id&&!!r.content_id&&!!r.revision_id&&
    (kind==='duplicate'?r.source_content_id===item.content_id&&r.source_revision_id===item.expected_head:
      r.content_id===item.content_id&&r.revision_id===item.expected_head)
}

export function useContentBulk(ctx:Workspace,view:string,rows:Row[],t:Translate,filters:Record<string,string>,schedules?:Record<string,unknown>){
  const key=JSON.stringify(['achrix.bulk',ctx.site,ctx.actor_key,view])
  const enabled=ctx.can_edit&&ctx.can_read
  const alive=useAlive(),sending=useRef(false)
  const [busy,setBusy]=useState(false)
  const [selected,setSelected]=useState<Row[]>([])
  const [results,setResults]=useState<Entry[]>(()=>enabled?restore(key):[])
  const [message,setMessage]=useState('')
  const uncertain=results.filter(e=>e.status==='unconfirmed')
  useLeaveGuard(busy||uncertain.length>0,t)
  useEffect(()=>{setSelected(previous=>previous.length?[]:previous)},[rows])
  const scope=JSON.stringify(filters)
  useEffect(()=>{
    // Receipts from a different search are no longer relevant. Exact
    // unresolved operations must survive both filtering and reloading.
    setResults(previous=>previous.some(e=>e.status!=='unconfirmed')?previous.filter(e=>e.status==='unconfirmed'):previous)
    setMessage('')
  },[scope])
  // A refresh must never silently retarget a prior selection to a newer head.
  const checked=selected.filter(row=>rows.includes(row))
  const all=checked.length>0&&checked.length===rows.length
  function remember(next:Entry[]){
    setResults(next)
    const pending=next.filter(e=>e.status==='unconfirmed').map(({kind,item})=>({kind,item}))
    try{
      if(pending.length)sessionStorage.setItem(key,JSON.stringify(pending))
      else sessionStorage.removeItem(key)
    }catch{/* Keep the mounted workspace and leave guard. */}
  }
  async function send(entries:Entry[],retry=false,inspect=false){
    if(!entries.length||sending.current)return
    sending.current=true
    const before=window.location.href
    const previous=retry?results:[...uncertain,...entries]
    const first=entries[0]
    setBusy(true);setMessage('');remember(previous)
    try{
      const updates=new Map<string,Entry>()
      if(inspect){
        const op=first.item.operation_id
        const receipt=await request<Receipt|null>(action(ctx,'content-receipt',{op}),ctx)
        if(!alive.current)return
        if(!receipt){setMessage('bulk_no_receipt');return}
        updates.set(op,matches(first,receipt)?{...first,receipt,status:'replayed'}:{...first,status:'operation_conflict'})
      }else{
        const body={action:first.kind,items:entries.map(entry=>entry.item)}
        const reply=await request<{items:ResponseItem[]}>(action(ctx,'content-bulk'),ctx,body,()=>alive.current)
        if(!alive.current)return
        for(const [i,entry] of entries.entries()){
          const result=reply.items[i]
          if(!result||result.operation_id!==entry.item.operation_id||result.content_id!==entry.item.content_id)continue
          const {status,receipt}=result
          if(status==='saved'||status==='replayed'){
            if(receipt&&matches(entry,receipt))updates.set(result.operation_id,{...entry,status,receipt})
          }else if(['locked','operation_conflict','head_conflict','already_trashed','not_trashed','active','queued','scheduled','missing','invalid','forbidden'].includes(status)){
            updates.set(result.operation_id,{...entry,status})
          }
        }
      }
      remember(previous.map(entry=>updates.get(entry.item.operation_id)??entry))
      if(window.location.href===before&&updates.size)router.reload()
    }catch(error){
      if(!alive.current)return
      // A rejection on a retry cannot rule out an earlier commit.
      if(known(error)&&!retry)remember(previous.map(entry=>entries.includes(entry)?{...entry,status:'failed'}:entry))
      setMessage(failureMessage(error,''))
    }finally{
      sending.current=false
      if(alive.current)setBusy(false)
    }
  }
  function submit(kind:Action){
    const entries=checked.map(row=>({kind,item:{content_id:row.id,expected_head:row.head_revision,operation_id:crypto.randomUUID()},title:row.title,status:'unconfirmed'}))
    setSelected([]);void send(entries)
  }
  function checkbox(row:Row){
    return enabled&&<input className="me-2 align-middle" type="checkbox" disabled={busy} checked={checked.includes(row)}
      aria-label={t('bulk_select',{title:row.title})}
      onChange={e=>setSelected(e.target.checked?[...checked,row]:checked.filter(r=>r!==row))}/>
  }
  // The server rechecks every head and guard. Show known blockers now,
  // keeping eligible items and other actions usable in mixed selections.
  const warnings=[
    ['bulk_active',checked.filter(row=>row.active_revision).length],
    ['bulk_queued',checked.filter(row=>!row.active_revision&&row.intended_revision).length],
    ['bulk_scheduled',checked.filter(row=>schedules?.[row.id]).length],
  ] as const
  const toolbar=enabled&&<>
    {!!checked.length&&<div className="admin-actions admin-card-pad">
      <span className="text-sm">{t('bulk_count',{count:checked.length})}</span>
      <button type="button" className={secondary} disabled={busy} onClick={()=>submit('duplicate')}>{t('bulk_duplicate')}</button>
      {checked[0].trashed
        ?<button type="button" className={secondary} disabled={busy} onClick={()=>submit('restore')}>{t('bulk_restore')}</button>
        :<button type="button" className={secondary} disabled={busy} onClick={()=>submit('trash')}>{t('bulk_trash')}</button>}
      {!checked[0].trashed&&warnings.some(([,count])=>count>0)&&<div role="status" className="admin-notice admin-notice-warning w-full text-sm">
        {warnings.map(([reason,count])=>count>0&&<p key={reason}>{t('daily_editor_trash_warning',{count})} {t(reason)}</p>)}
      </div>}
    </div>}
    {!!results.length&&<section className="admin-card-pad space-y-2 text-sm" aria-label={t('bulk_results')} aria-live="polite">
      <div className="admin-actions">
        <strong>{t('bulk_results')}</strong>
        {busy?<span role="status">{t('bulk_busy')}</span>:<button className="admin-text-link" type="button" onClick={()=>{
          if(!uncertain.length||window.confirm(t('discard_unsaved'))){remember([]);setMessage('')}
        }}>{t('close')}</button>}
      </div>
      {message&&<p role="alert">{t(message)}</p>}
      <ul className="divide-y divide-slate-200">{results.map(entry=>{
        const {kind,item,title,status,receipt}=entry
        const content=receipt?.content_id||item.content_id
        return <li className="py-2 space-y-1" key={item.operation_id}>
          <div className="flex flex-wrap items-center gap-2">
            <Link className="admin-text-link break-all" href={address(ctx,{view,...filters,content})}>
              {kind==='duplicate'&&receipt&&<>{t('daily_editor_edit_copy')} · </>}<bdi>{title||item.content_id}</bdi></Link>
            <span>{t(receipt?'bulk_done_'+kind:busy&&status==='unconfirmed'?'bulk_busy':'bulk_'+status)}</span>
            {status==='unconfirmed'&&!busy&&<>
              <button type="button" className={secondary} onClick={()=>void send([entry],true,true)}>{t('inspect_receipt')}</button>
              <button type="button" className={secondary} onClick={()=>void send([entry],true)}>{t('retry_exact')}</button>
            </>}
          </div>
          <details className="admin-muted text-xs break-all"><summary className="cursor-pointer">{t('bulk_'+kind)} · {t('details')}</summary>
            <p dir="ltr">{item.operation_id}</p>{receipt&&<p dir="ltr">{receipt.content_id} · {receipt.revision_id}</p>}
          </details>
        </li>
      })}</ul>
    </section>}
  </>
  const selectAll=enabled&&<input type="checkbox" className="me-2 align-middle" disabled={busy} checked={all}
    ref={node=>{if(node)node.indeterminate=!all&&!!checked.length}}
    aria-label={t('bulk_all')} onChange={event=>setSelected(event.target.checked?rows:[])}/>
  return {checkbox,selectAll,toolbar}
}
