// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef,useState} from 'react'
import {usePage} from '@inertiajs/react'
import type {Translate} from '../language'
import {action,request,RequestFailure,known,failureMessage,type Workspace} from '../workspace'
import {useAlive,useLeaveGuard} from '../components/admin-hooks'
import {useHistoryWorkspace,useHistoryRestoration} from '../components/workspace-memory'
import type {Review,EditorialProps} from './Editorial'

export type ApplyIntent={operation_id:string;expected_intent:string;expected_generation:string|null;expected_dependencies?:string;direct?:{content_id:string;revision_id:string}}
// Only exact, non-secret request identity is retained across browser reloads.
// This is not an acknowledgement, authorization or stored content.
export function publicationRecoveryKey(ctx:Workspace){return JSON.stringify(['achrix.publication',ctx.site,ctx.actor_key])}
export function readPublicationRecovery(key:string):ApplyIntent|null{
  try{const value=JSON.parse(sessionStorage.getItem(key)||'null')
    if(value?.direct!==undefined&&(typeof value.direct?.content_id!=='string'||typeof value.direct?.revision_id!=='string'))return null
    if(value&&typeof value.operation_id==='string'&&typeof value.expected_intent==='string'&&(value.expected_generation===null||typeof value.expected_generation==='string'))
      return {operation_id:value.operation_id,expected_intent:value.expected_intent,expected_generation:value.expected_generation,...(typeof value.expected_dependencies==='string'?{expected_dependencies:value.expected_dependencies}:{}),...(value.direct?{direct:value.direct}:{})}
  }catch{/* Browser storage is best effort. */}
  return null
}
// A delayed response from a previous editor must not clear a newer retry.
export function clearPublicationRecovery(key:string,completed:ApplyIntent){
  try{
    if(readPublicationRecovery(key)?.operation_id===completed.operation_id)sessionStorage.removeItem(key)
  }catch{/* Keeping the exact retry is safer than losing an unresolved operation. */}
}

export function usePublicationRecovery(p:EditorialProps,t:Translate){
  const historyRestore=useHistoryRestoration()
  const ctx=p.editorial_context!,key=publicationRecoveryKey(ctx),alive=useAlive()
  const local=useHistoryWorkspace<ApplyIntent>(key)
  const [review,setReview]=useState(p.publication_review!),[pending,setPending]=useState<ApplyIntent|null>(()=>readPublicationRecovery(key)||local.restored||(historyRestore===null?p.publication_review!.resume_operation:null)),[busy,setBusy]=useState(false),[message,setMessage]=useState('')
  const [reviewFresh,setReviewFresh]=useState(historyRestore===null)
  const observedRestore=useRef<number|null>(null)
  const params=new URL(usePage().url,window.location.origin).searchParams
  const focus=params.get('content'),focusRevision=params.get('revision')
  const [afterCursor,setAfterCursor]=useState<string|null>(null)
  function remember(exact:ApplyIntent|null,completed?:ApplyIntent){
    setPending(exact)
    try{if(exact)sessionStorage.setItem(key,JSON.stringify(exact));else if(completed)clearPublicationRecovery(key,completed)}catch{/* The current workspace retains the request. */}
  }
  local.latest.current=pending||undefined
  useLeaveGuard(!!pending,t)
  async function refresh(after?:string,settled=false,restoring=false){
    setBusy(true);if(restoring)setReviewFresh(false)
    try{
      const next=await request<Review>(action(ctx,'publication-review',{after,content:focus}),ctx)
      if(alive.current){
        setReview(next);setAfterCursor(after||null);setReviewFresh(true)
        if(restoring){
          // Reuse an exact locally retained operation, never a stale
          // server resume snapshot embedded in the browser history.
          const retained=readPublicationRecovery(key)
          if(!pending){
            if(retained)setPending(retained)
            else if(next.resume_operation)remember(next.resume_operation)
          }
        }else if((settled||!pending)&&next.resume_operation)remember(next.resume_operation)
      }
    }catch(error){if(alive.current){setReviewFresh(false);setMessage(failureMessage(error,'editor_observation_unavailable'))}}
    finally{if(alive.current)setBusy(false)}
  }
  useEffect(()=>{
    if(historyRestore!==null&&observedRestore.current!==historyRestore){
      observedRestore.current=historyRestore
      setMessage('');void refresh(undefined,false,true)
    }
  },[historyRestore])
  async function apply(exact:ApplyIntent){
    const retrying=!!pending
    remember(exact);setBusy(true)
    try{
      const result=await request<{operation_id:string;state:string;rejection?:string}>(action(ctx,'publication-apply'),ctx,exact)
      if(!alive.current)return
      if(result.operation_id!==exact.operation_id)throw new Error('unknown_publication')
      if(['confirmed','stale','not_started'].includes(result.state)){
        remember(null,exact)
        setMessage(result.state==='confirmed'?'publication_confirmed':
          result.state==='not_started'&&result.rejection==='route_already_owned'?'daily_editor_route_owned':'publication_review_required')
        await refresh(undefined,true)
      }else setMessage('publication_uncertain')
    }catch(error){
      if(!alive.current)return
      const owned=error instanceof RequestFailure&&error.status===409&&error.diagnostic==='publication_route_already_owned'
      if(known(error)&&!retrying){
        remember(null,exact)
        setMessage(owned?'daily_editor_route_owned':'publication_review_required')
        await refresh(undefined,true)
      }else{
        // Explain a refused retry without settling the original, unacknowledged attempt.
        setMessage(owned?'daily_retry_route_owned':failureMessage(error,'publication_uncertain'))
      }
    }finally{if(alive.current)setBusy(false)}
  }
  const fresh=reviewFresh&&(historyRestore===null||observedRestore.current===historyRestore)
  return {ctx,review,pending,busy,message,focus,focusRevision,afterCursor,refresh,apply,fresh}
}
