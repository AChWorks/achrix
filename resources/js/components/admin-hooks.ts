// SPDX-License-Identifier: MPL-2.0
import {router} from '@inertiajs/react'
import {useEffect,useRef} from 'react'
import type {Translate} from '../language'

export function useAlive(){
  const alive=useRef(false);useEffect(()=>{alive.current=true;return()=>{alive.current=false}},[]);return alive
}
export function useLeaveGuard(active:boolean,t:Translate,onDiscard?:()=>void,preservedPost?:string[]){
  const post=useRef(preservedPost);post.current=preservedPost
  const guard=useRef(active);guard.current=active
  const text=useRef(t('discard_unsaved'));text.current=t('discard_unsaved')
  const discard=useRef(onDiscard);discard.current=onDiscard
  useEffect(()=>{const unload=(event:BeforeUnloadEvent)=>{if(guard.current){event.preventDefault();event.returnValue=''}};window.addEventListener('beforeunload',unload)
    const remove=router.on('before',event=>{
      if(!guard.current)return
      const visit=event.detail.visit
      const target=new URL(visit.url.toString()),current=new URL(window.location.href)
      // Session policy and connection posts return to the same keyed settings workspace.
      if(post.current&&visit.method==='post'&&visit.preserveState===true&&post.current.some(url=>target.href===new URL(url,current).href))return
      if(target.href===current.href&&visit.method==='get'&&visit.preserveState===true)return
      // Locale preference changes use the same editor and preserveState.
      // Other same-origin destinations still require explicit discard.
      target.searchParams.delete('lang');current.searchParams.delete('lang')
      if(visit.method==='get'&&visit.preserveState===true&&target.href===current.href)return
      if(!window.confirm(text.current))return false
      discard.current?.()
    })
    return()=>{window.removeEventListener('beforeunload',unload);remove()}
  },[])
}
