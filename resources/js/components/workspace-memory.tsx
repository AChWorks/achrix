// SPDX-License-Identifier: MPL-2.0
import {createContext,useContext,useEffect,useRef,useState,type ReactNode} from 'react'
import {router,usePage,useRemember} from '@inertiajs/react'
import type {Translate} from '../language'
import {secondary,panel} from './admin'
import {useAlive} from './admin-hooks'

type Restoration={url:string;serial:number}
const MemoryContext=createContext<Map<string,unknown>|null>(null)
const RestorationContext=createContext<Restoration|null>(null)
const pageIdentity=(url:string)=>{const value=new URL(url,window.location.origin);value.hash='';return value.href}

// Inertia remembers an opaque entry key, not draft content. Observations of
// current server state never belong to this local, actor/site-scoped memory.
export function WorkspaceMemory({scope,children}:{scope:string;children:ReactNode}){
  const memory=useRef({scope,entries:new Map<string,unknown>()})
  if(memory.current.scope!==scope)memory.current={scope,entries:new Map()}
  return <MemoryContext.Provider value={memory.current.entries}>{children}</MemoryContext.Provider>
}

// Observe the native history event outside the actor/site-keyed shell so
// a selected-site transition does not lose the restoration notification.
export function HistoryRestoration({children}:{children:ReactNode}){
  const [restoration,setRestoration]=useState<Restoration|null>(null)
  const serial=useRef(0)
  useEffect(()=>{
    const record=(url:string)=>setRestoration({url:pageIdentity(url),serial:++serial.current})
    // Mark history as stale before Inertia's asynchronous history restore.
    const pop=()=>record(window.location.href)
    const show=(event:PageTransitionEvent)=>{if(event.persisted)record(window.location.href)}
    const remove=router.on('navigate',event=>{
      if(event.detail.type==='history'){
        const url=pageIdentity(event.detail.page.url)
        const next={url,serial:++serial.current}
        setRestoration(previous=>previous?.url===url?previous:next)
      }else setRestoration(null)
    })
    window.addEventListener('popstate',pop)
    window.addEventListener('pageshow',show)
    return ()=>{remove();window.removeEventListener('popstate',pop);window.removeEventListener('pageshow',show)}
  },[])
  return <RestorationContext.Provider value={restoration}>{children}</RestorationContext.Provider>
}

export function useHistoryRestoration(){
  const restored=useContext(RestorationContext)
  const url=usePage().url
  return restored?.url===pageIdentity(url)?restored.serial:null
}

// Read-only inventory views can use native Inertia revalidation. Unlike
// the editor, they have no local document or exact pending mutation to retain.
export function CurrentHistoryView({children,t}:{children:ReactNode;t:Translate}){
  const restoration=useHistoryRestoration(),alive=useAlive()
  const [observed,setObserved]=useState<number|null>(null)
  const [failed,setFailed]=useState(false)
  function refresh(){
    if(restoration===null)return
    const token=restoration
    setFailed(false)
    const fail=()=>{if(alive.current)setFailed(true);return false}
    router.reload({
      onSuccess:()=>{if(alive.current){setObserved(token);setFailed(false)}},
      onError:fail,onHttpException:fail,onNetworkError:fail,onCancel:()=>{if(alive.current)setFailed(true)}
    })
  }
  useEffect(()=>{if(restoration!==null&&observed!==restoration)refresh()},[restoration])
  if(restoration===null||observed===restoration)return children
  return <section className={panel+' space-y-3'}>
    <p role="status">{t(failed?'editor_observation_unavailable':'editor_observation_refreshing')}</p>
    {failed&&<button type="button" className={secondary} onClick={refresh}>{t('overview_refresh')}</button>}
  </section>
}

export function useHistoryWorkspace<T>(identity:string,followCurrentScope=false){
  const currentMemory=useContext(MemoryContext)
  const initialMemory=useRef(currentMemory).current
  // Only an explicitly reconciled mounted workspace may continue writing
  // to the current grant scope. Never restore entries from another scope.
  const memory=followCurrentScope?currentMemory:initialMemory
  const [initialToken]=useState(()=>crypto.randomUUID())
  const [entry]=useRemember(initialToken,identity)
  const [restored]=useState(()=>memory?.get(entry) as T|undefined)
  const latest=useRef<T|undefined>(undefined)
  const discard=useRef(false)
  useEffect(()=>{
    memory?.delete(entry)
    return ()=>{
      if(!discard.current&&latest.current!==undefined)memory?.set(entry,latest.current)
      else memory?.delete(entry)
    }
  },[memory,entry])
  return {restored,latest,discard}
}
