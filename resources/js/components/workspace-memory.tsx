// SPDX-License-Identifier: MPL-2.0
import {createContext,useContext,useEffect,useRef,useState,type ReactNode,type RefObject} from 'react'
import {router,usePage,useRemember} from '@inertiajs/react'
import type {Translate} from '../language'
import {secondary,panel} from './admin'
import {useAlive} from './admin-hooks'
import type {Workspace} from '../workspace'

type Restoration={url:string;serial:number}
const MemoryContext=createContext<Map<string,unknown>|null>(null)
type ThemeRetention={author:boolean;read:boolean;work:Map<string,unknown>;preview:Map<string,unknown>}
const ThemeMemoryContext=createContext<(ThemeRetention&{revoke:()=>void})|null>(null)

function themeRetention(author:boolean,read:boolean,previous?:ThemeRetention):ThemeRetention{
  read=author&&read
  if(previous?.author===author&&previous.read===read)return previous
  const continuing=previous?.author===true&&author
  return {author,read,work:continuing?previous.work:new Map(),
    preview:continuing&&previous.read===read?previous.preview:new Map()}
}
const RestorationContext=createContext<Restoration|null>(null)
const pageIdentity=(url:string)=>{const value=new URL(url,window.location.origin);value.hash='';return value.href}

// Inertia remembers an opaque entry key, not draft content. Observations of
// current server state never belong to this local, actor/site-scoped memory.
export function WorkspaceMemory({scope,themeAuthority,children}:{scope:string;themeAuthority?:Workspace;children:ReactNode}){
  const memory=useRef({scope,entries:new Map<string,unknown>()})
  if(memory.current.scope!==scope)memory.current={scope,entries:new Map()}
  // The enclosing Shell is keyed by the actual actor/site identity. Only
  // Theme work outlives unrelated grant observations in that shell. Cached
  // history props must not rotate either of these Theme memory maps.
  const [theme,setTheme]=useState(()=>themeRetention(!!themeAuthority?.can_theme,!!themeAuthority?.can_read))
  const site=themeAuthority?.site,actor=themeAuthority?.actor_key
  useEffect(()=>router.on('success',event=>{
    const current=event.detail.page.props.editorial_context as Workspace|undefined
    if(current&&current.site===site&&current.actor_key===actor){
      // A server response, including the native history reload, observes
      // current authority. ReadContent loss clears private selection memory
      // without changing the map that owns exact local Theme work.
      setTheme(previous=>themeRetention(current.can_theme,current.can_read,previous))
    }
  }),[site,actor])
  const revoke=()=>setTheme(previous=>themeRetention(false,false,previous))
  return <MemoryContext.Provider value={memory.current.entries}>
    <ThemeMemoryContext.Provider value={{...theme,revoke}}>{children}</ThemeMemoryContext.Provider>
  </MemoryContext.Provider>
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

function useHistoryEntry(identity:string){
  const [initialToken]=useState(()=>crypto.randomUUID())
  const [entry]=useRemember(initialToken,identity)
  return entry
}
function useRetainedEntry<T>(memory:Map<string,unknown>|null,entry:string,discard:RefObject<boolean>){
  const [restored]=useState(()=>memory?.get(entry) as T|undefined)
  const latest=useRef<T|undefined>(undefined)
  useEffect(()=>{
    memory?.delete(entry)
    return ()=>{
      if(!discard.current&&latest.current!==undefined)memory?.set(entry,latest.current)
      else memory?.delete(entry)
    }
  },[memory,entry])
  return {restored,latest}
}

export function useHistoryWorkspace<T>(identity:string){
  const memory=useRef(useContext(MemoryContext)).current
  const entry=useHistoryEntry(identity),discard=useRef(false)
  return {...useRetainedEntry<T>(memory,entry,discard),discard}
}

export function useThemeHistoryWorkspace<T,P>(identity:string){
  const memory=useContext(ThemeMemoryContext)
  const entry=useHistoryEntry(identity),discard=useRef(false)
  const work=useRetainedEntry<T>(memory?.author?memory.work:null,entry,discard)
  const preview=useRetainedEntry<P>(memory?.read?memory.preview:null,entry,discard)
  return {...work,discard,preview,canRead:!!memory?.read,revoke:memory?.revoke}
}
