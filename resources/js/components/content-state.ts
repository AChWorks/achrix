// SPDX-License-Identifier: MPL-2.0
import type {Tone} from './admin'

export type ContentPublication = {
  intended_revision: string | null
  active_revision: string | null
  active_route: string | null
}
export type ContentStateInput = Pick<ContentPublication,'intended_revision'|'active_revision'> & {head_revision:string}
export const unpublishedContent: ContentPublication = {
  intended_revision: null, active_revision: null, active_route: null,
}

// The selection and the latest saved head are independent observations.
// When withdrawing, compare the head with the recorded active revision.
export function contentState(row:ContentStateInput):{label:string;tone:Tone;unselectedEdits:boolean} {
  const selectedOrActive=row.intended_revision ?? row.active_revision
  const unselectedEdits=selectedOrActive!==null&&selectedOrActive!==row.head_revision
  if(row.active_revision && !row.intended_revision) return {label:'withdraw_pending',tone:'warning',unselectedEdits}
  if(row.intended_revision!==row.active_revision)
    return {label:row.active_revision?'overview_pending_update':'publication_pending',tone:'warning',unselectedEdits}
  return row.active_revision?{label:'published',tone:'success',unselectedEdits}:{label:'draft',tone:'neutral',unselectedEdits}
}

export function formattedDate(value:string,locale:string) {
  const date=new Date(value)
  return Number.isNaN(date.getTime())?value:new Intl.DateTimeFormat(locale,{
    year:'numeric',month:'short',day:'numeric',hour:'numeric',minute:'2-digit',timeZoneName:'short',
  }).format(date)
}
