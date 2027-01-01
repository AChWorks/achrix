// SPDX-License-Identifier: MPL-2.0
import type {Tone} from './admin'

export type SaveReceipt={operation_id:string;content_id:string;revision_id:string}
export type SaveResult={status:'saved'|'replayed'|'head_conflict'|'operation_conflict'|'locked'|'trashed';receipt?:SaveReceipt}

export type ContentPublication = {
  intended_revision: string | null
  active_revision: string | null
  active_route: string | null
}
export type ContentStateInput = Pick<ContentPublication,'intended_revision'|'active_revision'> & {head_revision:string;trashed?:boolean}
export const unpublishedContent: ContentPublication = {
  intended_revision: null, active_revision: null, active_route: null,
}

// The selection and the latest saved head are independent observations.
// When withdrawing, compare the head with the recorded active revision.
export function contentState(row:ContentStateInput):{label:string;tone:Tone;unselectedEdits:boolean} {
  if(row.trashed)return {label:'content_trash',tone:'neutral',unselectedEdits:false}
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
// Decode UTF-8 for reading only. Never reinterpret escaped ASCII separators,
// malformed escapes or invisible direction controls. Keep the actual href intact.
export function displayRoute(value:string){
  return value.replace(/(?:%[89a-f][\da-f])+/gi,bytes=>{
    try{
      const decoded=decodeURIComponent(bytes)
      return /[\p{Cc}\p{Bidi_Control}]/u.test(decoded)?bytes:decoded
    }catch{return bytes}
  })
}
export function isCopyRoute(route:string,id:string){
  return route==='/copy-'+id
}
// Presentation only: retain the route's exact relative path semantics.
// The owning server still validates and canonicalizes routes.
export function routeInput(value:string) {
  return value.startsWith('/')?value.slice(1):value
}
export function routeValue(value:string) {
  return !value||value.startsWith('/')?value:'/'+value
}
export function routeFromInput(value:string,base:string) {
  const prefix=base.replace(/\/$/,'')
  // Only remove an exact configured-site prefix; don't interpret external
  // URLs, decode segments or normalize invalid separators on the client.
  return routeValue(value.startsWith(prefix+'/')?value.slice(prefix.length):value)
}
export function suggestSlug(title:string) {
  if(!/^[a-zA-Z0-9 _.-]+$/.test(title.trim()))return ''
  return title.trim().toLowerCase().replace(/[ _.]+/g,'-').replace(/-+/g,'-').replace(/^-|-$/g,'')
}
export function publicUrl(base:string,route:string) {
  return base.replace(/\/$/,'')+routeValue(route)
}
