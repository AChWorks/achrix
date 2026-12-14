// SPDX-License-Identifier: MPL-2.0
import {router} from '@inertiajs/react'
import {useEffect,useRef} from 'react'
import type {Translate} from '../language'

export function useAlive(){
  const alive=useRef(false);useEffect(()=>{alive.current=true;return()=>{alive.current=false}},[]);return alive
}
export function useLeaveGuard(active:boolean,t:Translate){
  const guard=useRef(active);guard.current=active
  const text=useRef(t('discard_unsaved'));text.current=t('discard_unsaved')
  useEffect(()=>{const unload=(event:BeforeUnloadEvent)=>{if(guard.current){event.preventDefault();event.returnValue=''}};window.addEventListener('beforeunload',unload)
    const remove=router.on('before',event=>{if(!guard.current)return;const target=event.detail.visit.url.toString();if(target===window.location.href)return; if(!window.confirm(text.current))return false})
    return()=>{window.removeEventListener('beforeunload',unload);remove()}
  },[])
}
