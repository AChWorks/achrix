// SPDX-License-Identifier: MPL-2.0
export type Workspace={site:string;actor_key:string;public_address:string;management_address:string;selected_site?:string|null;can_read:boolean;can_edit:boolean;can_media:boolean;can_publish:boolean;can_theme:boolean}

export function address(ctx:Workspace,parameters:Record<string,string|null|undefined>){
  const url=new URL(ctx.management_address);if(ctx.selected_site)url.searchParams.set('site',ctx.selected_site)
  for(const [k,v] of Object.entries(parameters))if(v!=null)url.searchParams.set(k,v)
  return url.toString()
}
export function action(ctx:Workspace,name:string,parameters:Record<string,string|null|undefined>={}){return address(ctx,{action:name,...parameters})}
