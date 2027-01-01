// SPDX-License-Identifier: MPL-2.0
import { Head, router } from '@inertiajs/react'
import {useState} from 'react'
import type {Translate} from '../language'
import {inputClass, panel, primary, secondary} from './admin'

type Consent={full:boolean;renewable:boolean;refresh_minutes:number;network:boolean;client:string;callback:string;resource:string;scope:string;action:string;login:string}
type Policy='public'|'trusted'|'disabled'|'invalid'
type Client={client_id:string;redirect_uris:string[]}
type Grant={id:string;client_id:string;resource:string;expires_at:string;pending:boolean;scope:string}
export type ConnectionProps={
  locale:string
  target_kind?:string
  consent?:Consent
  connections?:Grant[]
  integration_settings?:{enabled:boolean;clients:Client[];cimd_https:Policy;file_https:Policy}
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
  ['theme:author','oauth_theme_author'],['theme:publish','oauth_theme_publish'],
  ['publication:manage','oauth_publication_manage'],
  ['locks:manage','oauth_locks_manage'],
  ['locks:recover','oauth_locks_recover'],
  ['media:read','oauth_media_read'],
  ['theme:archive','oauth_theme_archive'],
  ['accounts:manage','oauth_accounts_manage'],
  ['settings:manage','oauth_settings_manage'],
  ['profile:manage','oauth_profile_manage'],
  ['profile:associate','oauth_profile_associate'],
  ['connections:own','oauth_connections_own'],
  ['connections:manage','oauth_connections_manage'],
  ['operations:read','oauth_operations_read'],
  ['operations:run','oauth_operations_run'],
  ['inventory:read','oauth_inventory_read'],
  ['inventory:manage','oauth_inventory_manage'],
  ['sites:create','oauth_sites_create'],
  ['sites:availability','oauth_sites_availability']
] as const

function Permissions({scope,t}:{scope:string;t:Translate}){
  const granted=new Set(scope.split(' '))
  return <ul className="list-disc ps-5 text-sm space-y-1">
    {permissions.map(([key,label])=>granted.has(key)&&<li key={key}>{t(label)}</li>)}
  </ul>
}

export function ConsentPage({p,t}:Params){
  const c=p.consent!
  const offered=c.scope.split(' ')
  const [chosen,setChosen]=useState(offered)
  const selected=offered.filter(key=>chosen.includes(key))
  return <main className="admin-login" style={{maxWidth:760}}>
    <Head title={t('oauth_review')+' · AChrix'}/>
    <section className={panel+' w-full space-y-4 [overflow-wrap:anywhere]'}>
      <h1 className="text-xl font-semibold">{t('oauth_review')}</h1>
      <dl className="text-sm space-y-2">
        {[[t('account'),c.login],[t('oauth_client'),c.client],[t('oauth_resource'),c.resource],[t('oauth_callback'),c.callback]].map(([label,value])=>
          <div key={label}><dt className="admin-muted">{label}</dt><dd dir="ltr" className="font-medium">{value}</dd></div>)}
      </dl>
      {c.network&&<p className="text-sm font-medium">{t('oauth_network_intro')}</p>}
      {c.full&&<label className="flex items-center gap-2 font-semibold">
        <input type="checkbox" checked={selected.length===offered.length}
          onChange={e=>setChosen(e.target.checked?offered:[])}/>{t('oauth_full')}
      </label>}
      <ul className="grid gap-x-5 gap-y-2 text-sm sm:grid-cols-2">
        {permissions.map(([key,label])=>offered.includes(key)&&<li key={key}>
          <label className="flex items-start gap-2">
            <input className="mt-1" type="checkbox" value={key} checked={chosen.includes(key)}
              onChange={e=>setChosen(e.target.checked?[...chosen,key]:chosen.filter(k=>k!==key))}/>
            {t(label)}
          </label>
        </li>)}
      </ul>
      <p className="admin-muted text-sm">{c.renewable?t(c.network?'oauth_network_duration':'oauth_duration',{minutes:c.refresh_minutes}):t(c.network?'oauth_network_once':'oauth_once')}</p>
      <form method="post" action={c.action} className="flex flex-wrap gap-3">
        <input type="hidden" name="_token" value={p.csrf}/>
        <input type="hidden" name="selected" value={selected.join(' ')}/>
        <button type="submit" className={secondary} name="decision" value="deny">{t('oauth_deny')}</button>
        <button type="submit" className={primary} disabled={!selected.length} name="decision" value="allow">{t('oauth_allow')}</button>
      </form>
    </section>
  </main>
}

export function Connections({p,t,embedded=false}:Params&{embedded?:boolean}){
  const frame=embedded?'admin-card-pad':panel
  const [busy,setBusy]=useState(false)
  const [copied,setCopied]=useState('')
  async function copyAddress(value:string){
    try{await navigator.clipboard.writeText(value);setCopied(value)}
    catch{setCopied('manual')}
  }
  const [metadata,setMetadata]=useState(false)
  const [confirm,setConfirm]=useState('')
  const settings=p.integration_settings
  const base=(p.selected_address||p.address).replace(/\/$/,'')
  function send(command:string,data:Record<string,string>={}){
    const url=new URL(p.navigation.save_settings)
    url.searchParams.set('action','connections')
    setBusy(true)
    router.post(url.toString(),{command,...data},{headers:{'X-CSRF-TOKEN':p.csrf},preserveScroll:true,preserveState:true,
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
  const mine=p.connections?.length?<section className={frame+' space-y-3'+(embedded&&settings?' border-t border-[var(--admin-line)]':'')}>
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
  return <><section className={frame+' space-y-4 [overflow-wrap:anywhere]'}>
    <h2 className="font-semibold">{t(network?'oauth_network':'oauth_settings')}</h2>
    {network?<p className="text-sm">{t('oauth_network_intro')}</p>:<p className="text-sm">{t('current_site')} · <bdi dir="ltr">{base}</bdi></p>}
    <p className="admin-muted text-sm">{t(network?'oauth_network_settings_help':'oauth_intro')}</p>
    {settings.enabled?control('disable',network?'oauth_network_disable':'oauth_disable'):<button type="button" className={secondary} disabled={busy} onClick={()=>send('enable')}>{t(network?'oauth_network_enable':'oauth_enable')}</button>}
    {settings.enabled&&<>
      <p className="text-sm">{t('daily_mcp_help')}</p>
      <dl className="text-sm space-y-2">{['/mcp','/api/openapi.json'].map(path=>
        <div key={path}><dt className="admin-muted">{path==='/mcp'?'MCP':'OpenAPI'}</dt><dd className="flex flex-wrap items-center gap-2">
          <bdi dir="ltr" className="select-all">{base+path}</bdi>
          <button type="button" className={secondary} onClick={()=>void copyAddress(base+path)}>{t('daily_copy')} {path==='/mcp'?'MCP':'OpenAPI'}</button>
          {copied===base+path&&<span role="status">{t('daily_copied')}</span>}
        </dd></div>)}</dl>
      {copied==='manual'&&<p role="status">{t('daily_copy_manual')}</p>}
      <dl className="space-y-2 text-sm">
        {([['connection_metadata',settings.cimd_https],['connection_attachments',settings.file_https]] as const).map(([name,mode])=>
          <div key={name} className="flex flex-wrap items-center justify-between gap-2">
            <dt className="admin-muted">{t(name)}</dt>
            <dd className={mode==='invalid'?'text-amber-800':''}>{t('connection_policy_'+mode)}</dd>
          </div>)}
      </dl>
      <details className="text-sm">
        <summary className="admin-text-link cursor-pointer">{t('connection_setup_help')}</summary>
        <p className="mt-2">{t('connection_setup_manual')}</p>
        <ul className="mt-2 space-y-1">
          <li><code dir="ltr">ACHRIX_CIMD_HTTPS</code> · {t('connection_metadata')}</li>
          <li><code dir="ltr">ACHRIX_FILE_HTTPS</code> · {t('connection_attachments')}</li>
        </ul>
        <p className="mt-2">{t('connection_setup_operator')}</p>
      </details>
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
