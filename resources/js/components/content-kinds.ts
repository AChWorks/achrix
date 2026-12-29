// SPDX-License-Identifier: MPL-2.0
import {FileText,Files} from 'lucide-react'

// Presentation only. The server controls admission and publication semantics.
export const contentKinds={
  post:{view:'posts',icon:FileText,create:'overview_new_post',first:'editor_first_post'},
  page:{view:'pages',icon:Files,create:'overview_new_page',first:'editor_first_page_help'},
} as const
export type ContentKind=keyof typeof contentKinds
export type ContentView=typeof contentKinds[ContentKind]['view']
export const contentOrder=Object.keys(contentKinds) as ContentKind[]
export const contentViews=contentOrder.map(kind=>contentKinds[kind].view)
export function contentForView(view:string){
  const kind=contentOrder.find(k=>contentKinds[k].view===view)
  if(!kind)throw new Error('invalid_content_kind')
  return {kind,...contentKinds[kind]}
}
