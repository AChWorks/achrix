// SPDX-License-Identifier: MPL-2.0
import {createPortal} from 'react-dom'
import {createContext,useContext,useLayoutEffect,useRef,type ReactNode} from 'react'
import { FolderOpen, CircleCheck, CircleAlert, CircleMinus, CircleX } from 'lucide-react'
import type { Translate } from '../language'
import {contentState,type ContentStateInput} from './content-state'

// One vocabulary for the existing administration surfaces. Composition and
// workflow-specific behavior remain with their owning pages.
export const primary = 'admin-button admin-primary'
export const secondary = 'admin-button admin-secondary'
export const panel = 'admin-card admin-card-pad'
export const inputClass = 'admin-input'

// Keep the heading and navigation focus stable while each page owns its actions.
export const ActionTarget=createContext<HTMLDivElement|null>(null)
export function PageActions({children}:{children:ReactNode}){
  const target=useContext(ActionTarget)
  return target?createPortal(children,target):null
}

export type Tone = 'neutral' | 'success' | 'warning' | 'danger'
export function Status({tone='neutral',children}:{tone?:Tone;children:ReactNode}) {
  const Icon = {neutral:CircleMinus,success:CircleCheck,warning:CircleAlert,danger:CircleX}[tone]
  return <span className={'admin-status admin-status-'+tone}><Icon aria-hidden="true" size={14}/>{children}</span>
}

export function Section({title,action,children}:{title:string;action?:ReactNode;children:ReactNode}) {
  return <section className="admin-card">
    <header className="admin-card-head"><h2>{title}</h2>{action}</header>
    {children}
  </section>
}

export function Empty({children}:{children:ReactNode}) {
  return <div className="admin-empty flex flex-col items-center gap-2"><FolderOpen aria-hidden="true" size={30}/>{children}</div>
}

export function Updated({value,locale}:{value:string;locale:string}){
  const date=new Date(value)
  if(Number.isNaN(date.getTime()))return <time dateTime={value}>{value}</time>
  const now=new Date(),yesterday=new Date(now)
  yesterday.setDate(now.getDate()-1)
  const relative=new Intl.RelativeTimeFormat(locale,{numeric:'auto'})
  const label=date.toDateString()===now.toDateString()
    ?relative.format(0,'day')+' · '+date.toLocaleTimeString(locale,{timeStyle:'short'})
    :date.toDateString()===yesterday.toDateString()?relative.format(-1,'day')
    :date.toLocaleDateString(locale,{month:'short',day:'numeric',year:date.getFullYear()===now.getFullYear()?undefined:'numeric'})
  const full=date.toLocaleString(locale,{dateStyle:'long',timeStyle:'long'})
  return <time dateTime={value} title={full} aria-label={full}>{label}</time>
}

export function WorkspaceFeedback({message,t}:{message:string;t:Translate}) {
  return message?<p role="status" className="admin-notice admin-notice-info">{t(message)}</p>:null
}

export function Loading({t}:{t:Translate}) {
  return <p className="admin-card admin-card-pad text-sm text-slate-600" role="status">{t('loading_editorial')}</p>
}


// Native modal semantics: a review requires a deliberate action, not an
// automatic mutation when opening, closing or visiting the next screen.
export function ReviewDialog({title,children,close,busy=false,wide=false}:{title:string;children:ReactNode;close:()=>void;busy?:boolean;wide?:boolean}) {
  const ref=useRef<HTMLDialogElement>(null)
  // Close while the dialog is still connected so the native focus-return
  // algorithm can run. A removed/disabled opener must not steal focus from
  // the next workspace (for example after a successful upload).
  useLayoutEffect(()=>{
    const dialog=ref.current
    const opener=document.activeElement instanceof HTMLElement?document.activeElement:null
    dialog?.showModal()
    return ()=>{
      if(dialog?.open)dialog.close()
      if(opener?.isConnected&&!opener.matches(':disabled')&&(document.activeElement===document.body||document.activeElement===document.documentElement||dialog?.contains(document.activeElement)))opener.focus({preventScroll:true})
    }
  },[])
  return <dialog ref={ref} className={'admin-review-dialog'+(wide?' admin-picker':'')} aria-label={title} onCancel={e=>{e.preventDefault();if(!busy)close()}}>
    <h2 className="text-lg font-semibold">{title}</h2>
    {children}
  </dialog>
}

export function ContentStatuses({value,t}:{value:ContentStateInput;t:Translate}) {
  const state=contentState(value)
  return <span className="inline-flex flex-wrap items-center gap-1.5">
    <Status tone={state.tone}>{t(state.label)}</Status>
    {state.unselectedEdits&&<Status tone="warning">{t('overview_saved_edits')}</Status>}
  </span>
}
