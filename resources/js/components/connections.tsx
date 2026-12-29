// SPDX-License-Identifier: MPL-2.0
import { Head, router } from '@inertiajs/react'
import {useState} from 'react'
import type {Translate} from '../language'
import {inputClass, panel, primary, secondary} from './admin'

type Consent={refresh_minutes:number;network:boolean;client:string;callback:string;resource:string;scope:string;action:string;login:string}
type Client={client_id:string;redirect_uris:string[]}
type Grant={id:string;client_id:string;resource:string;expires_at:string;pending:boolean;scope:string}
export type ConnectionProps={
  locale:string
  target_kind?:string
  consent?:Consent
  connections?:Grant[]
  integration_settings?:{enabled:boolean;clients:Client[]}
  csrf:string
  address:string
  selected_address?:string|null
  navigation:{save_settings:string}
}
type Params={p:ConnectionProps;t:Translate}

const permissions=[
  ['content:read','oauth_read'],['draft:write','oauth_write'],
  ['media:manage','oauth_media'],['content:publish','oauth_publish'],
  ['taxonomy:manage','oauth_taxonomy_manage'],['taxonomy:publish','oauth_taxonomy_publish'],
  ['theme:author','oauth_theme_author'],['theme:publish','oauth_theme_publish']
] as const

function Permissions({scope,t}:{scope:string;t:Translate}){
  const granted=new Set(scope.split(' '))
  return <ul className="list-disc ps-5 text-sm space-y-1">
    {permissions.map(([key,label])=>granted.has(key)&&<li key={key}>{t(label)}</li>)}
  </ul>
}

export function ConsentPage({p,t}:Params){
  const c=p.consent!
  return <main className="admin-login">
    <Head title={t('oauth_review')+' · AChrix'}/>
    <section className={panel+' w-full max-w-lg space-y-4 [overflow-wrap:anywhere]'}>
      <h1 className="text-xl font-semibold">{t('oauth_review')}</h1>
      <dl className="text-sm space-y-2">
        {[[t('account'),c.login],[t('oauth_client'),c.client],[t('oauth_resource'),c.resource],[t('oauth_callback'),c.callback]].map(([label,value])=>
          <div key={label}><dt className="admin-muted">{label}</dt><dd dir="ltr" className="font-medium">{value}</dd></div>)}
      </dl>
      {c.network&&<p className="text-sm font-medium">{t('oauth_network_intro')}</p>}
      <Permissions scope={c.scope} t={t}/>
      <p className="admin-muted text-sm">{t(c.network?'oauth_network_duration':'oauth_duration',{minutes:c.refresh_minutes})}</p>
      <form method="post" action={c.action} className="flex flex-wrap gap-3">
        <input type="hidden" name="_token" value={p.csrf}/>
        <button type="submit" className={secondary} name="decision" value="deny">{t('oauth_deny')}</button>
        <button type="submit" className={primary} name="decision" value="allow">{t('oauth_allow')}</button>
      </form>
    </section>
  </main>
}

export function Connections({p,t}:Params){
  const [busy,setBusy]=useState(false)
  const [metadata,setMetadata]=useState(false)
  const [confirm,setConfirm]=useState('')
  const settings=p.integration_settings
  const base=(p.selected_address||p.address).replace(/\/$/,'')
  function send(command:string,data:Record<string,string>={}){
    const url=new URL(p.navigation.save_settings)
    url.searchParams.set('action','connections')
    setBusy(true)
    router.post(url.toString(),{command,...data},{headers:{'X-CSRF-TOKEN':p.csrf},preserveScroll:true,
      onFinish:()=>{setBusy(false);setConfirm('')}})
  }
  function control(command:string,label:string,data:Record<string,string>={}){
    const id=JSON.stringify([command,data])
    const reviewing=confirm===id
    // Keep focus on the same button so a second Enter cancels the review.
    return <div className="flex flex-wrap gap-2">
      {reviewing&&<p role="alert" className="w-full text-sm">{t(label+'_confirm')}</p>}
      <button type="button" disabled={busy} className={secondary} onClick={()=>setConfirm(reviewing?'':id)}>
        {t(reviewing?'oauth_cancel':label)}
      </button>
      {reviewing&&<button type="button" disabled={busy} className={primary} onClick={()=>send(command,data)}>{t(label)}</button>}
    </div>
  }
  const network=p.target_kind==='control'
  const mine=p.connections?.length?<section className={panel+' space-y-3'}>
    <h2 className="font-semibold">{t('oauth_mine')}</h2>
    {p.connections.map(g=><div key={g.id} className="space-y-2 border-t border-[var(--admin-line)] pt-3 [overflow-wrap:anywhere]">
      <h3 className="font-medium" dir="ltr">{g.client_id}</h3>
      <p dir="ltr" className="text-sm">{g.resource}</p>
      <Permissions scope={g.scope} t={t}/>
      <p className="admin-muted text-sm">{t(g.pending?'oauth_pending':'oauth_expiry')} <time dateTime={g.expires_at}><bdi>{new Date(g.expires_at).toLocaleString(p.locale,{dateStyle:'medium',timeStyle:'long'})}</bdi></time></p>
      {control('disconnect','oauth_disconnect',{connection:g.id})}
    </div>)}
  </section>:null
  if(!settings)return mine
  return <><section className={panel+' space-y-4 [overflow-wrap:anywhere]'}>
    <h2 className="font-semibold">{t(network?'oauth_network':'oauth_settings')}</h2>
    {network&&<p className="text-sm">{t('oauth_network_intro')}</p>}
    <p className="admin-muted text-sm">{t(network?'oauth_network_settings_help':'oauth_intro')}</p>
    {settings.enabled?control('disable',network?'oauth_network_disable':'oauth_disable'):<button type="button" className={secondary} disabled={busy} onClick={()=>send('enable')}>{t(network?'oauth_network_enable':'oauth_enable')}</button>}
    {settings.enabled&&<>
      <dl className="text-sm space-y-2">{['/mcp','/api/openapi.json'].map(path=>
        <div key={path}><dt className="admin-muted">{path==='/mcp'?'MCP':'OpenAPI'}</dt><dd dir="ltr">{base+path}</dd></div>)}</dl>
      {settings.clients.map(c=><div key={c.client_id} className="space-y-2 border-t border-[var(--admin-line)] pt-3">
        <h3 dir="ltr" className="font-medium">{c.client_id}</h3>
        {c.redirect_uris.map((u,i)=><p key={i} dir="ltr" className="text-sm">{u}</p>)}
        {control('remove',network?'oauth_network_remove':'oauth_remove',{client_id:c.client_id})}
      </div>)}
      <form className="space-y-3 border-t border-[var(--admin-line)] pt-3" onSubmit={e=>{
        e.preventDefault()
        const form=e.currentTarget
        const values=new FormData(form)
        send('register',Object.fromEntries(Array.from(values,([k,v])=>[k,String(v)])))
      }}>
        <h3 className="font-medium">{t('oauth_add')}</h3>
        <label className="flex gap-2 items-center text-sm"><input type="checkbox" checked={metadata} onChange={e=>setMetadata(e.target.checked)}/>{t('oauth_import')}</label>
        {metadata?<label className="block text-sm">{t('oauth_metadata')}<textarea dir="ltr" className={inputClass} name="metadata" required rows={4}/></label>:<>
          <label className="block text-sm">{t('oauth_client')}<input className={inputClass} dir="ltr" name="client_id" required/></label>
          <label className="block text-sm">{t('oauth_callbacks')}<textarea className={inputClass} dir="ltr" name="callbacks" rows={2} required/></label>
        </>}
        <button type="submit" className={primary} disabled={busy}>{t('oauth_add')}</button>
      </form>
    </>}
  </section>{mine}</>
}
