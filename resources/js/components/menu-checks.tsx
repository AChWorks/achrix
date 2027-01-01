// SPDX-License-Identifier: MPL-2.0
import type {Translate} from '../language'
import type {Menu} from './navigation'

export type MenuCheck={href:string;status:'home'|'published'|'missing'|'unchecked'}

function address(href:string){
  try{return decodeURI(href.replace(/%25/gi,'%2525'))}catch{return href}
}

export function MenuChecks({menus,checks,t}:{menus:Menu[];checks?:MenuCheck[];t:Translate}){
  const byAddress=new Map(checks?.map(({href,status})=>[href,status]))
  // Match exact values so edits can never inherit another link's verdict.
  const links:Menu['links']=[]
  function add(items:Menu['links']){
    for(const link of items){
      if(link.href)links.push(link)
      if(link.children?.length)add(link.children)
    }
  }
  for(const menu of menus??[])add(menu.links)
  if(!links.length)return null
  const results=links.map(({label,href})=>({label,href,status:byAddress.get(href)??'unchecked'}))
  const missing=results.filter(row=>row.status==='missing')
  const other=results.filter(row=>row.status!=='missing')
  function list(rows:typeof results){
    return <ul className="list-inside list-disc">
      {rows.map(({label,href,status},i)=><li key={i} data-menu-target={status}>
        <bdi>{label}</bdi> · <bdi dir="ltr">{address(href)}</bdi> · {t('daily_public_'+status)}
      </li>)}
    </ul>
  }
  return <div className="min-w-0 space-y-2 text-sm [overflow-wrap:anywhere]">
    {missing.length>0&&<div className="admin-notice admin-notice-warning">
      <p className="font-medium">{t('daily_public_warning')}</p>
      {list(missing)}
    </div>}
    {other.length>0&&<details>
      <summary className="cursor-pointer">{t('daily_public_checked')}</summary>
      {list(other)}
    </details>}
    <p className="admin-muted">{t('daily_public_scope')}</p>
  </div>
}
