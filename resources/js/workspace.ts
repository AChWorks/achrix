// SPDX-License-Identifier: MPL-2.0
export type Workspace={site:string;actor_key:string;public_address:string;management_address:string;selected_site?:string|null;can_read:boolean;can_edit:boolean;can_media:boolean;can_select_media:boolean;can_publish:boolean;can_theme:boolean;can_taxonomy_manage:boolean;can_taxonomy_publish:boolean}

export function address(ctx:Workspace,parameters:Record<string,string|null|undefined>){
  const url=new URL(ctx.management_address);if(ctx.selected_site)url.searchParams.set('site',ctx.selected_site)
  for(const [k,v] of Object.entries(parameters))if(v!=null)url.searchParams.set(k,v)
  return url.toString()
}
export function action(ctx:Workspace,name:string,parameters:Record<string,string|null|undefined>={}){return address(ctx,{action:name,...parameters})}

export class RequestFailure extends Error{constructor(public status:number,public sessionChanged=false,public diagnostic?:string){super('request_failed')}}
export async function request<T>(url:string,ctx:Workspace,body?:FormData|object|string,canDispatch?:()=>boolean):Promise<T>{
  // Reuse the native session, obtain its fresh CSRF token without remounting
  // the retained workspace, and bind every subsequent mutation to the same
  // expected site/actor. The server independently checks both requests.
  const headers:Record<string,string>={Accept:'application/json','X-AChrix-Workspace-Actor':ctx.actor_key,'X-AChrix-Workspace-Site':ctx.site}
  if(body){
    const session=await request<{csrf:string}>(action(ctx,'workspace-session'),ctx)
    if(typeof session.csrf!=='string'||!session.csrf)throw new Error('unexpected_session')
    headers['X-CSRF-TOKEN']=session.csrf
    if(!(body instanceof FormData))headers['Content-Type']='application/json'
  }
  // The CSRF read also yields to navigation. Check the owning entry
  // immediately before sending a reviewed mutation.
  if(canDispatch&&!canDispatch())throw new Error('workspace_changed')
  const response=await fetch(url,{method:body?'POST':'GET',credentials:'same-origin',redirect:'error',cache:'no-store',headers,body:body instanceof FormData?body:body?JSON.stringify({draft_json:typeof body==='string'?body:JSON.stringify(body)}):undefined})
  if(!response.ok){
    let diagnostic:string|undefined
    if(response.status===422||response.status===409){
      try{
        const value=await response.json()
        if(typeof value.message==='string'&&(response.status===422||value.message==='publication_route_already_owned'))diagnostic=value.message
      }catch{/* No trusted structured diagnostic. */}
    }
    throw new RequestFailure(response.status,response.headers.get('x-achrix-session-transition')==='unconfirmed',diagnostic)
  }
  if(!response.headers.get('content-type')?.includes('application/json'))throw new Error('unexpected_response')
  return response.json() as Promise<T>
}
export function sessionIssue(error:unknown){return error instanceof RequestFailure&&(error.sessionChanged||[401,412,419].includes(error.status))}
export function failureMessage(error:unknown,fallback:string){return sessionIssue(error)?'session_expired':fallback}
export function known(error:unknown){return error instanceof RequestFailure&&!sessionIssue(error)&&[400,403,404,409,413,422].includes(error.status)}

export function appendCursorRows<T>(previous:T[],next:T[],identity:(item:T)=>string){
  const seen=new Set(previous.map(identity))
  return [...previous,...next.filter(item=>{const key=identity(item);if(seen.has(key))return false;seen.add(key);return true})]
}
