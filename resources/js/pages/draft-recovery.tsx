// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef,useState} from 'react'
import {action,request,RequestFailure,failureMessage,sessionIssue,type Workspace} from '../workspace'
import {useAlive} from '../components/admin-hooks'
import {formattedDate} from '../components/content-state'
import {panel,secondary} from '../components/admin'
import type {Translate} from '../language'
import type {Draft} from './Editorial'

type Snapshot={draft:Draft;route_edited:boolean}
type Change={id:string;previous_id:string|null;snapshot:Snapshot}
type Row={id:string;title:string;saved_at:string}
type Listing={items:Row[];next:string|null}
type Channel={id:string|null;pending?:Change;busy:boolean;dismissed:boolean}
const channel=():Channel=>({id:null,busy:false,dismissed:false})

export function useDraftRecovery(ctx:Workspace,t:Translate,locale:string,draft:Draft,routeEdited:boolean,enabled:boolean,dirty:boolean,
  blocked:boolean,content:string|null,apply:(s:Snapshot)=>void){
  const alive=useAlive()
  const current=useRef<Channel>(channel())
  const [status,setStatus]=useState(''),[cycle,retry]=useState(0)
  const [list,setList]=useState<Listing|null>(null),[error,setError]=useState('')
  const [loading,setLoading]=useState(false)
  const [version,refresh]=useState(0)
  const latest=useRef({dirty,blocked,draft})
  latest.current={dirty,blocked,draft}
  const context=useRef(ctx)
  context.current=ctx
  const key=JSON.stringify([ctx.site,ctx.actor_key,content,draft.kind,ctx.can_read])
  const active=useRef(key)
  active.current=key
  function fail(e:unknown){if(alive.current)setError(failureMessage(e,'copy_unavailable'))}
  async function load(after?:string){
    try{
      const rows=await request<Listing>(action(ctx,'recovery-list'),ctx,{kind:draft.kind,content_id:content,new_only:!content&&ctx.can_read,after})
      if(alive.current&&active.current===key){
        setList(old=>after&&old?{items:[...old.items,...rows.items],next:rows.next}:rows)
        setError('')
      }
    }catch(e){if(active.current===key)fail(e)}
  }
  useEffect(()=>{
    setList(null)
    if(enabled)void load()
  },[key,enabled,version])

  async function discard(id:string){
    await request(action(ctx,'recovery-discard'),ctx,{id})
    if(alive.current)setList(old=>old&&{...old,items:old.items.filter(item=>item.id!==id)})
  }
  function clear(){
    const old=current.current
    current.current=channel()
    old.dismissed=true
    setStatus('')
    // If an in-flight write commits after the explicit save, its own
    // completion removes that exact version. Never dismiss a sibling tab.
    for(const id of [old.id,old.pending?.id])if(id)void discard(id).catch(fail)
  }
  useEffect(()=>{
    if(!enabled||!dirty)return
    const slot=current.current
    let disposed=false,timer:number,delay=1500
    const again=()=>{window.clearTimeout(timer);timer=window.setTimeout(sync,delay)}
    async function sync(){
      if(disposed||slot.dismissed||slot.busy)return
      if(!navigator.onLine){setStatus('copy_offline');return}
      slot.busy=true
      const change=slot.pending??{id:crypto.randomUUID(),previous_id:slot.id,snapshot:{draft,route_edited:routeEdited}}
      slot.pending=change
      setStatus('copy_saving')
      try{
        const saved=await request<{id:string}>(action(context.current,'recovery-save'),context.current,change,()=>!slot.dismissed&&alive.current)
        if(saved.id!==change.id)throw Error('unexpected_copy')
        slot.id=saved.id
        slot.pending=undefined
        if(slot.dismissed){await discard(saved.id);return}
        if(!disposed){
          if(change.snapshot.draft===draft&&change.snapshot.route_edited===routeEdited)setStatus('copy_ready')
          else again()
        }
      }catch(e){
        if(slot.dismissed)return
        if(e instanceof RequestFailure&&e.status===409){
          // Another tab resumed this copy. Leave it intact and fork.
          slot.id=null
          slot.pending=undefined
          if(!disposed)again()
        }else if(!disposed){
          setStatus(failureMessage(e,'copy_offline'))
          if(e instanceof RequestFailure&&e.status<500&&e.status!==429){
            if(!sessionIssue(e))slot.pending=undefined
            if(!sessionIssue(e))setStatus('copy_unavailable')
          }else{
            delay=Math.min(delay*2,60000)
            again()
          }
        }
      }finally{
        slot.busy=false
        if(disposed&&!slot.dismissed&&alive.current)retry(n=>n+1)
      }
    }
    setStatus('unsaved')
    timer=window.setTimeout(sync,1200)
    window.addEventListener('online',sync)
    return ()=>{disposed=true;window.clearTimeout(timer);window.removeEventListener('online',sync)}
  },[draft,routeEdited,dirty,enabled,cycle])
  async function recover(row:Row){
    setLoading(true)
    try{
      const value=await request<Snapshot>(action(ctx,'recovery-open'),ctx,{id:row.id})
      if(!alive.current||active.current!==key||latest.current.dirty||latest.current.blocked||latest.current.draft!==draft)return
      if(value.draft.kind!==draft.kind||(content?value.draft.content_id!==content:ctx.can_read&&!!value.draft.expected_head))throw Error('unexpected_copy')
      current.current={...channel(),id:row.id}
      apply(value)
      setError('')
    }catch(e){fail(e)}finally{if(alive.current)setLoading(false)}
  }
  const rows=list?.items.filter(row=>row.id!==current.current.id)??[]
  const controls=enabled&&(error||rows.length||list?.next)?<section className={panel+' space-y-2'}>
    {error&&<p role="alert">{t(error)} <button type="button" className="admin-text-link" onClick={()=>refresh(n=>n+1)}>{t('copy_retry')}</button></p>}
    {rows.length>0&&<h2 className="text-sm font-semibold">{t('copy_available')}</h2>}
    {rows.map(row=><div key={row.id} className="flex flex-wrap items-center gap-2">
      <bdi className="w-full min-w-0 break-words font-medium">{row.title||t('editor_new_draft')}</bdi>
      <time dateTime={row.saved_at} className="admin-muted text-xs"><bdi>{formattedDate(row.saved_at,locale)}</bdi></time>
      <button className={secondary} type="button" disabled={dirty||blocked||loading} onClick={()=>void recover(row)}>{t('copy_recover')}</button>
      <button className="admin-text-link" type="button" disabled={loading} onClick={()=>{if(window.confirm(t('copy_confirm')))void discard(row.id).catch(fail)}}>{t('copy_discard')}</button>
    </div>)}
    {list?.next&&<button type="button" className={secondary} onClick={()=>void load(list.next!)}>{t('next_page')}</button>}
  </section>:null
  return {clear,controls,statusKey:dirty?status:'',status:dirty?<>{t(status||'unsaved')} {['session_expired','copy_unavailable','copy_offline'].includes(status)&&
    <button className="admin-text-link" type="button" onClick={()=>retry(n=>n+1)}>{t('copy_retry')}</button>}</>:null}
}
