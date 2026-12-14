// SPDX-License-Identifier: MPL-2.0
import type { ReactNode } from 'react'
import { CircleCheck, CircleAlert, CircleMinus, CircleX } from 'lucide-react'
import type { Translate } from '../language'
import {contentState,type ContentStateInput} from './content-state'

// One vocabulary for the existing administration surfaces. Composition and
// workflow-specific behavior remain with their owning pages.
export const primary = 'admin-button admin-primary'
export const secondary = 'admin-button admin-secondary'
export const panel = 'admin-card admin-card-pad'
export const inputClass = 'admin-input'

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
  return <p className="admin-empty">{children}</p>
}

export function Loading({t}:{t:Translate}) {
  return <p className="admin-card admin-card-pad text-sm text-slate-600" role="status">{t('loading_editorial')}</p>
}

export function ContentStatuses({value,t}:{value:ContentStateInput;t:Translate}) {
  const state=contentState(value)
  return <span className="inline-flex flex-wrap items-center gap-1.5">
    <Status tone={state.tone}>{t(state.label)}</Status>
    {state.unselectedEdits&&<Status tone="warning">{t('overview_saved_edits')}</Status>}
  </span>
}
