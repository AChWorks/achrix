import {contentOrder, contentKinds, contentViews} from '../components/content-kinds'
import {AvatarContext,AvatarEditor,MyAvatar,AccountAvatar} from '../components/avatar'
import { ReviewDialog, ActionTarget, PageActions, primary, secondary, panel, inputClass, Loading, Status, Empty, Section } from '../components/admin'
import { Head, Link, router, useForm, usePage } from '@inertiajs/react'
import { lazy, Suspense, useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react'

import type { EditorialProps, Review } from './Editorial'
import {address,action,request,failureMessage,type Workspace} from '../workspace'
import {WorkspaceMemory,HistoryRestoration,CurrentHistoryView} from '../components/workspace-memory'
import { Check, Activity, FolderTree, Tags, Eye, EyeOff, Plus, ChevronRight, ChevronDown, ExternalLink,  Globe, Images, LayoutDashboard, LogOut, Menu, Palette, Settings as SettingsIcon, Users, ListChecks, X, type LucideIcon } from 'lucide-react'
import {Connections, ConsentPage, type ConnectionProps} from '../components/connections'
import Sites, { clearSiteList, overviewUrl, type Site } from './Sites'
import Overview, { type OverviewView } from './Overview'
import Operations, { type OperationsView } from './Operations'
import { translator, type Translate, type LanguageSource } from '../language'
const Editorial = lazy(() => import('./Editorial'))
const Taxonomy = lazy(() => import('./Taxonomy'))
const Themes = lazy(() => import('./Themes'))
type Grants = { administrator: boolean; content_read: boolean; draft_edit: boolean; theme_author: boolean; media_select: boolean }
type Account = { id: string; creation_id: string; epoch: string; credential_id: string | null; login: string | null; kind: 'local' | 'shared' | 'unlinked'; enabled: boolean; credential_enabled: boolean; grants: Grants }
type Actor = { id: string; login: string; grants: Grants; kind: 'local' | 'shared' }
type Identity = { id: string; login: string; enabled: boolean }
type Policy = { default_minutes: number; override_minutes: number | null; effective_minutes: number }
type Navigation = { home: string; accounts: string; settings: string; sign_in: string; sign_out: string; save_settings: string; create_local: string; create_shared: string; create_linked: string; set_grants: string; associate:string; recover_shared:string; switch_begin:string }
type Props = EditorialProps & ConnectionProps & {
  direction: 'ltr' | 'rtl'; languages: { code: string; name: string }[]; language_sources: LanguageSource[]
  address: string; scope: 'control' | 'site'; screen: string; csrf: string
  avatar?:string; avatar_owner?:string; account_avatars?:Record<string,string>
  actor?: Actor; selected_address?: string | null; target_kind?: 'control' | 'site'
  navigation: Navigation; login_options?: ('local' | 'shared')[]
  accounts?: Account[]; sites?: Site[]; shared_identities?: Identity[]; creation_id?: string; shared_creation_id?: string; link_creation_id?: string
  creation_context?: { installation: string; actor_scope: string; target_scope: string }
  creation_result?: { action: string; id: string; message: string; success: boolean } | null
  reassociation_result?: {site:string;account_id:string;epoch:string;shared_id:string;success:boolean}|null
  switch_destinations?: { id:string; address:string }[]; switch_action?:string;
  overview?: OverviewView; operations?: OperationsView; can_associate?: boolean; policy?: Policy; notice?: string | null; error?: string | null; errors?: Record<string, string | string[]>
}


function Field({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return <div className="space-y-1.5"><label htmlFor={id} className="block text-sm font-medium text-slate-800">{label}</label>{children}</div>
}
function PasswordField({ id, label, value, change, t, autoComplete }: { id: string; label: string; value: string; change: (s: string) => void; t: Translate; autoComplete: string }) {
  const [visible, setVisible] = useState(false)
  const Icon=visible?EyeOff:Eye
  return <Field id={id} label={label}>
    <div className="flex items-stretch rounded-lg border admin-field-boundary bg-white focus-within:border-[var(--admin-focus)]">
      <input className="min-w-0 flex-1 rounded-s-lg px-3 py-2.5 text-sm text-slate-900" id={id} type={visible ? 'text' : 'password'} dir="auto" autoComplete={autoComplete} value={value} onChange={(event) => change(event.target.value)} required />
      <button className="shrink-0 rounded-e-lg px-3 text-xs font-medium text-slate-700 hover:bg-slate-100" type="button" title={t(visible ? 'hide_password' : 'show_password')} aria-label={t(visible ? 'hide_password' : 'show_password')} onClick={() => setVisible(!visible)}><Icon size={18} aria-hidden="true"/></button>
    </div>
  </Field>
}
function Feedback({ p, t }: { p: Props; t: Translate }) {
  return <>
    {p.notice && <p role="status" className="rounded-lg border border-slate-200 bg-white p-3 text-sm">{t(p.notice)}</p>}
    {(p.error || (p.errors && Object.keys(p.errors).length > 0)) && <p role="alert" className="rounded-lg border border-red-200 bg-red-50 p-3 text-sm text-red-900">{t(p.error || (p.screen === 'login' ? 'login_failed' : 'invalid_form'))}</p>}
  </>
}
function LanguageSelect({ p, t }: { p: Props; t: Translate }) {
  return <div className="flex items-center gap-2">
    <label htmlFor="interface-language" className="sr-only sm:not-sr-only text-sm text-slate-600">{t('language')}</label>
    <select id="interface-language" aria-label={t('language')} className="max-w-32 rounded-lg border admin-field-boundary bg-white px-2 py-1.5 text-sm" value={p.locale} onChange={(event) => {
      const url = new URL(window.location.href)
      url.searchParams.set('lang', event.target.value)
      router.get(url.toString(), {}, { preserveState: true, preserveScroll: true, replace: true })
    }}>{p.languages.map((language) => <option key={language.code} value={language.code}>{language.name}</option>)}</select>
  </div>
}
const headers = (p: Props) => ({ 'X-CSRF-TOKEN': p.csrf })
function Login({ p, t }: { p: Props; t: Translate }) {
  const options = p.login_options || ['local']
  const form = useForm({ login: '', password: '', namespace: options.length === 1 ? options[0] : '' })
  function submit(event: FormEvent) {
    event.preventDefault()
    form.post(p.navigation.sign_in, { headers: headers(p), preserveScroll: true, onFinish: () => form.reset('password') })
  }
  return <main className="admin-login">
    <div className="w-full max-w-md space-y-5">
      <Head title={t('sign_in')+' · AChrix'}/>
      <div className="admin-brand admin-auth-brand justify-center" dir="ltr"><span className="admin-mark" aria-hidden="true">A</span>AChrix</div>
      <section className={panel + ' space-y-5'}>
        <header className="text-center admin-login-heading">
          <h1 className="text-xl font-semibold">{t(p.scope==='control'?'sign_in_to_control':'sign_in')}</h1>
          <p className="admin-muted mt-1 text-sm [overflow-wrap:anywhere]" dir="ltr">{p.address}</p>
        </header>
        <Feedback p={p} t={t} />
        <form onSubmit={submit} className="space-y-5">
          {options.length > 1 && <Field id="login-type" label={t('account_type')}><select className={inputClass} id="login-type" required value={form.data.namespace} onChange={(e) => form.setData('namespace', e.target.value)}><option value="">{t('select_account_type')}</option>{options.map((option) => <option key={option} value={option}>{t(option)}</option>)}</select></Field>}
          <Field id="login-username" label={t('username')}><input id="login-username" className={inputClass} dir="auto" autoComplete="username" value={form.data.login} onChange={(e) => form.setData('login', e.target.value)} required /></Field>
          <PasswordField id="login-password" label={t('password')} value={form.data.password} change={(value) => form.setData('password', value)} t={t} autoComplete="current-password" />
          <button disabled={form.processing} type="submit" className={primary + ' w-full'}>{t(form.processing?'signing_in':'sign_in')}</button>
        </form>
      </section>
      <div className="flex justify-center"><LanguageSelect p={p} t={t}/></div>
    </div>
  </main>
}
const grantFields = [
  {key:'administrator',label:'administrator',siteOnly:false},
  {key:'content_read',label:'read_content',siteOnly:false},
  {key:'draft_edit',label:'edit_drafts',siteOnly:false},
  {key:'theme_author',label:'theme_author',siteOnly:true},
  {key:'media_select',label:'daily_media_select',siteOnly:true},
] as const

function GrantFields({ prefix, value, change, t, disabled, site }: { prefix: string; value: Grants; change: (g: Grants) => void; t: Translate; disabled?: boolean; site: boolean }) {
  return <fieldset className="grid min-w-0 gap-2 sm:grid-cols-2" disabled={disabled}>
    <legend className="mb-1 text-sm font-medium">{t('permissions')}</legend>
    {grantFields.filter(field=>site||!field.siteOnly).map(({key,label})=>{
      const inherited=key!=='administrator'&&value.administrator
      return <label className="flex items-center gap-2 text-sm" key={key} htmlFor={prefix+'-'+key}>
        <input type="checkbox" id={prefix+'-'+key} className="size-4 shrink-0 accent-[var(--admin-brand)]"
          checked={inherited||value[key]} disabled={inherited} onChange={event=>change({...value,[key]:event.target.checked})}/>
        {t(label)}
      </label>
    })}
  </fieldset>
}
function GrantSummary({ grants, t }: { grants: Grants; t: Translate }) {
  const values = grants.administrator ? [t('administrator')] : grantFields.filter(({key})=>grants[key]).map(({label})=>t(label))
  return <span>{values.join(' · ') || t('member')}</span>
}
const member: Grants = {administrator:false,content_read:true,draft_edit:false,theme_author:false,media_select:false}
function AccountEditor({ p, t, account, close }: { p: Props; t: Translate; account: Account; close: () => void }) {
  // Demotion requires an explicit choice to retain ready-image access.
  const form = useForm({account_id: account.id, ...account.grants, media_select: !account.grants.administrator && account.grants.media_select})
  return <form className="space-y-3 rounded-lg bg-slate-50 p-4" onSubmit={(e) => {
    e.preventDefault()
    form.post(p.navigation.set_grants, { headers: headers(p), preserveScroll:true, onSuccess: (page) => { if (page.props.notice === 'grants_saved') close() } })
  }}>
    <GrantFields site={p.target_kind==='site'} prefix={'grant-'+account.id} value={form.data} change={(g) => form.setData({...form.data,...g})} t={t} />
    <div className="flex flex-wrap gap-2"><button className={primary} disabled={form.processing}>{t(form.processing?'saving':'save')}</button><button className={secondary} type="button" onClick={close}>{t('close')}</button></div>
  </form>
}
function RecoverAccount({p,t,account,close}:{p:Props;t:Translate;account:Account;close:()=>void}) {
  const identities=(p.shared_identities||[]).filter(i=>i.enabled&&!p.accounts?.some(a=>a.kind==='shared'&&a.credential_id===i.id))
  const form=useForm({account_id:account.id,epoch:account.epoch,shared_id:'',confirmed:false})
  const [uncertain,setUncertain]=useState(false)
  return <form className="rounded-lg border border-slate-200 bg-slate-50 p-4 space-y-4" onSubmit={e=>{
    e.preventDefault()
    if(uncertain||!form.data.confirmed)return
    form.post(p.navigation.recover_shared,{
      headers:headers(p),preserveScroll:true,
      onSuccess:page=>{
        const next=page.props as unknown as Props
        const result=next.reassociation_result
        if(result?.success&&result.account_id===account.id&&result.epoch===form.data.epoch&&result.shared_id===form.data.shared_id&&next.creation_context?.target_scope==='site:'+result.site&&next.accounts?.some(a=>a.id===account.id&&a.kind==='shared'&&a.credential_id===form.data.shared_id))close()
        else setUncertain(true)
      },
      onHttpException:()=>{setUncertain(true);return false},
      onNetworkError:()=>{setUncertain(true);return false},
      onError:()=>setUncertain(true),onCancel:()=>setUncertain(true),
    })
  }}>
    <h3 className="font-medium">{t('recover_account')} · {t('account_id')} <bdi>{account.id}</bdi></h3>
    <p className="text-sm text-slate-600">{t('recovery_help')}</p>
    {uncertain?<><p role="status" className="text-sm">{t('request_failed')}</p><button type="button" className={secondary} onClick={()=>router.get(p.navigation.accounts,{}, {preserveScroll:true,preserveState:false})}>{t('review_accounts')}</button></>:
      identities.length?<><Field id={'recover-'+account.id} label={t('shared_identities')}><select id={'recover-'+account.id} className={inputClass} required value={form.data.shared_id} onChange={e=>form.setData({...form.data,shared_id:e.target.value,confirmed:false})}><option value="">{t('choose_identity')}</option>{identities.map(i=><option key={i.id} value={i.id}>{i.login}</option>)}</select></Field>
      <label className="flex items-start gap-2 text-sm"><input className="mt-1 size-4 shrink-0 accent-[var(--admin-brand)]" type="checkbox" checked={form.data.confirmed} onChange={e=>form.setData('confirmed',e.target.checked)} required/>{t('confirm_recovery')}</label>
      <button type="submit" className={primary} disabled={form.processing||!form.data.confirmed||!form.data.shared_id}>{t('recover_account')}</button></>:<p className="text-sm">{t('no_identities')}</p>}
    <button type="button" className={secondary} onClick={close} disabled={form.processing}>{t('close')}</button>
  </form>
}
function AssociateAccount({p,t}:{p:Props;t:Translate}) {
  const [open,setOpen]=useState(false)
  const [uncertain,setUncertain]=useState(false)
  const form=useForm({login:'',current_password:'',password:'',confirmed:false})
  return <section className={panel+' space-y-4'}>
    <h2 className="text-lg font-semibold">{t('associate_account')}</h2>
    <p className="text-sm text-slate-600">{t('association_help')}</p>
    {!open?<button type="button" className={secondary} onClick={()=>setOpen(true)}>{t('associate_account')}</button>:
      <form className="space-y-4" onSubmit={e=>{
        e.preventDefault()
        if(uncertain||!form.data.confirmed)return
        form.post(p.navigation.associate,{
          headers:headers(p),preserveScroll:true,
          onSuccess:page=>{
            const next=page.props as unknown as Props
            if(next.notice==='associated'&&next.actor?.id===p.actor?.id&&next.actor?.kind==='shared'&&next.actor?.login===form.data.login)setOpen(false)
            else if(next.error!=='confirm_association'&&next.error!=='invalid_form')setUncertain(true)
          },
          onError:()=>setUncertain(true),onCancel:()=>setUncertain(true),
          onHttpException:()=>{setUncertain(true);return false},
          onNetworkError:()=>{setUncertain(true);return false},
          onFinish:()=>form.reset('current_password','password','confirmed'),
        })
      }}>
        {uncertain?<><p role="status" className="text-sm">{t('association_uncertain')}</p><button type="button" className={secondary} onClick={()=>router.get(p.navigation.home,{}, {preserveState:false})}>{t('review_account')}</button></>:
        <><PasswordField id="associate-current" label={t('local_password')} value={form.data.current_password} change={s=>form.setData('current_password',s)} t={t} autoComplete="current-password"/>
        <Field id="associate-login" label={t('shared_username')}><input id="associate-login" className={inputClass} dir="auto" required autoComplete="username" value={form.data.login} onChange={e=>form.setData({...form.data,login:e.target.value,confirmed:false})}/></Field>
        <PasswordField id="associate-password" label={t('shared_password')} value={form.data.password} change={s=>form.setData('password',s)} t={t} autoComplete="current-password"/>
        <label className="flex items-start gap-2 text-sm"><input type="checkbox" className="mt-1 size-4 shrink-0 accent-[var(--admin-brand)]" required checked={form.data.confirmed} onChange={e=>form.setData('confirmed',e.target.checked)}/>{t('confirm_association')}</label>
        <p className="text-xs text-slate-600">{t('association_uncertain')}</p>
        <button type="submit" className={primary} disabled={form.processing||!form.data.confirmed}>{t('associate_account')}</button></>}
        <button type="button" className={secondary} disabled={form.processing} onClick={()=>{form.reset();setOpen(false);setUncertain(false)}}>{t('close')}</button>
      </form>}
  </section>
}
function AccountList({ p, t }: { p: Props; t: Translate }) {
  const [editing,setEditing] = useState<string|null>(null)
  const [recovering,setRecovering] = useState<string|null>(null)
  const opener=useRef<HTMLButtonElement|null>(null)
  function close(){
    setEditing(null)
    setRecovering(null)
    opener.current?.focus()
  }
  return <Section title={t('accounts')}>
    {!p.accounts?.length?<Empty>{t('no_accounts')}</Empty>:
      <div className="admin-account-table"><table className="admin-table admin-accounts" aria-label={t('accounts')}>
        <thead><tr>{['username','account_type','permissions','status','account_actions'].map(key=><th key={key} scope="col"><span className={key==='account_actions'?'sr-only':''}>{t(key)}</span></th>)}</tr></thead>
        {p.accounts.map(account=>{
          const edit=editing===account.id
          const recover=recovering===account.id&&account.kind==='unlinked'
          return <tbody key={account.id}>
            <tr>
              <td>
                <div className="flex items-center gap-2"><AccountAvatar p={p} id={account.id}/>
                {account.login?<bdi className="whitespace-pre-wrap font-semibold">{account.login}</bdi>:
                  <span className="font-semibold">{t('account_id')} <bdi>{account.id}</bdi></span>}</div>
                <details className="admin-muted mt-1 text-xs">
                  <summary className="cursor-pointer py-1">{t('details')}</summary>
                  {account.login&&<p>{t('account_id')} <bdi>{account.id}</bdi></p>}
                  <p>{t('account_epoch')} <bdi>{account.epoch}</bdi></p>
                </details>
              </td>
              <td>{t(account.kind)}</td>
              <td><GrantSummary grants={account.grants} t={t}/></td>
              <td><div className="flex flex-wrap gap-1">
                <Status tone={account.enabled&&account.credential_enabled?'success':'neutral'}>{t(account.enabled?'active':'disabled')}</Status>
                {!account.credential_enabled&&<Status tone="warning">{t('credential_disabled')}</Status>}
              </div></td>
              <td><div className="flex flex-wrap gap-2">
                <button type="button" className="admin-button admin-ghost" aria-expanded={edit} onClick={event=>{
                  opener.current=event.currentTarget
                  setRecovering(null)
                  setEditing(edit?null:account.id)
                }}>{t(edit?'close':'manage')}</button>
                {account.kind==='unlinked'&&p.scope==='control'&&p.target_kind==='site'&&
                  <button type="button" className={secondary} aria-expanded={recover} onClick={event=>{
                    opener.current=event.currentTarget
                    setEditing(null)
                    setRecovering(recover?null:account.id)
                  }}>{t('recover_account')}</button>}
              </div></td>
            </tr>
            {(edit||recover)&&<tr><td colSpan={5}>
              {edit?<AccountEditor p={p} t={t} account={account} close={close}/>:
                <RecoverAccount key={account.id+':'+account.epoch} p={p} t={t} account={account} close={close}/>}
            </td></tr>}
          </tbody>
        })}
      </table></div>}
  </Section>
}

type CreationKind = 'local' | 'shared' | 'linked'
type CreationIntent = Grants & {creation_id:string; login:string; shared_id:string}
type CreationDraft = CreationIntent & {password:string; password_confirmation:string}

const intent = (d:CreationIntent):CreationIntent => ({
  creation_id:d.creation_id, login:d.login, shared_id:d.shared_id,
  administrator:d.administrator,
  content_read:d.administrator || d.content_read,
  draft_edit:d.administrator || d.draft_edit,
  theme_author:d.administrator || !!d.theme_author,
  media_select:d.administrator || !!d.media_select,
})
const draft = (d:CreationIntent):CreationDraft => ({...d,password:'',password_confirmation:''})
const creationId = (p:Props,kind:CreationKind) =>
  (kind==='shared'?p.shared_creation_id:kind==='linked'?p.link_creation_id:p.creation_id)||''
const emptyIntent = (p:Props,kind:CreationKind):CreationIntent =>
  ({creation_id:creationId(p,kind),login:'',shared_id:'',...member})
const creationUrl = (p:Props,kind:CreationKind) =>
  kind==='shared'?p.navigation.create_shared:kind==='linked'?p.navigation.create_linked:p.navigation.create_local

// These are scoped, non-secret form inputs, not an acknowledgement,
// credential store or grant. The owning operation still verifies authority,
// exact retained state and, for credentials, the password on every retry.
function creationKey(p:Props,kind:CreationKind) {
  const c=p.creation_context
  if(!c||!p.actor||p.screen!=='accounts') return null
  return JSON.stringify(['achrix.creation',c.installation,c.actor_scope,p.actor.id,
    kind==='shared'?'control':c.target_scope,kind])
}
const pendingInMemory = new Map<string,CreationIntent|null>()
function readPending(key:string):CreationIntent|null {
  if(pendingInMemory.has(key))return pendingInMemory.get(key)??null
  try {
    const value=JSON.parse(sessionStorage.getItem(key)||'null')
    if(value&&typeof value.creation_id==='string'&&typeof value.login==='string'&&
      typeof value.shared_id==='string'&&typeof value.administrator==='boolean'&&
      typeof value.content_read==='boolean'&&typeof value.draft_edit==='boolean'&&(value.theme_author===undefined||typeof value.theme_author==='boolean')&&
      (value.media_select===undefined||typeof value.media_select==='boolean'))return intent(value)
  } catch { /* Browser storage is best effort; the mounted document also retains the intent. */ }
  return null
}
function savePending(key:string,value:CreationIntent|null) {
  pendingInMemory.set(key,value)
  try {
    if(value)sessionStorage.setItem(key,JSON.stringify(intent(value)))
    else sessionStorage.removeItem(key)
  } catch { /* No credential or operation acknowledgement is persisted here. */ }
}

function retainedConflict(p:Props,kind:CreationKind,d:CreationIntent) {
  if(kind==='shared') {
    const row=p.shared_identities?.find(i=>i.id===d.creation_id)
    return !!row&&(!row.enabled||row.login!==d.login)
  }
  const row=p.accounts?.find(a=>a.creation_id===d.creation_id)
  if(kind==='linked'&&!p.shared_identities?.some(i=>i.id===d.shared_id&&i.enabled))return true
  if(!row)return false
  return !row.enabled||!row.credential_enabled||
    row.grants.administrator!==d.administrator||row.grants.content_read!==d.content_read||
    row.grants.draft_edit!==d.draft_edit||row.grants.theme_author!==d.theme_author||row.grants.media_select!==d.media_select||
    (kind==='linked'?(row.kind!=='shared'||row.credential_id!==d.shared_id):
      (row.kind!=='local'||row.credential_id!==d.creation_id||row.login!==d.login))
}

function useCreation(p:Props,kind:CreationKind) {
  const key=creationKey(p,kind)!
  const [pending,setPending]=useState<CreationIntent|null>(()=>readPending(key))
  const [data,setData]=useState<CreationDraft>(()=>draft(pending??emptyIntent(p,kind)))
  const [processing,setProcessing]=useState(false)
  const [message,setMessage]=useState<string|null>(null)
  const active=useRef(false)
  function change(values:Partial<CreationDraft>) {if(values.login!==undefined&&message==='daily_login_taken')setMessage(null);setData(d=>({...d,...values}))}
  function remember(value:CreationIntent) {
    savePending(key,value)
    setPending(value)
  }
  function clear(operation:CreationIntent) {
    // A late callback from an old mount must not erase a newer operation.
    if(readPending(key)?.creation_id===operation.creation_id)savePending(key,null)
    setPending(value=>value?.creation_id===operation.creation_id?null:value)
  }
  function finish() {
    active.current=false
    setProcessing(false)
    setData(d=>({...d,password:'',password_confirmation:''}))
  }
  function begin() {
    if(active.current)return false
    active.current=true
    setProcessing(true)
    setMessage(null)
    return true
  }
  function freshPage(value:unknown):Props|null {
    const next=value as Props
    return creationKey(next,kind)===key&&Array.isArray(next.accounts)&&
      (kind==='local'||Array.isArray(next.shared_identities))?next:null
  }
  function post(next:Props,operation:CreationIntent,recovery:boolean,secrets:{password:string;password_confirmation:string}) {
    const {creation_id,login,shared_id,administrator,content_read,draft_edit,theme_author,media_select}=operation
    const grants={administrator,content_read,draft_edit,theme_author,media_select}
    const body=kind==='linked'?{creation_id,shared_id,...grants}:
      {creation_id,login,...secrets,...grants}
    router.post(creationUrl(next,kind),body,{
      headers:headers(next),preserveScroll:true,preserveState:true,
      onSuccess:page=>{
        const current=freshPage(page.props)
        const result=current?.creation_result
        // Generic flash notices, other forms, login redirects or a lost
        // redirect are not acknowledgements of this operation.
        if(!current||result?.id!==creation_id||result.action!=='create-'+kind) {
          setMessage('request_failed')
          return
        }
        if(result.success&&(result.message==='created'||result.message==='retained')) {
          clear(operation)
          setData(draft(emptyIntent(current,kind)))
        } else if(!result.success) {
          // A known refusal of a retry does not resolve the earlier
          // uncertain outcome. Keep its exact identity for reconciliation.
          if(!recovery){
            clear(operation)
            if(kind==='local'&&result.message==='creation_conflict'&&current.accounts?.some(a=>a.kind==='local'&&a.login===login)){
              setMessage('daily_login_taken')
            }
          }
        } else setMessage('request_failed')
      },
      onError:()=>setMessage('request_failed'),
      onHttpException:()=>{setMessage('request_failed');return false},
      onNetworkError:()=>{setMessage('request_failed');return false},
      onCancel:()=>setMessage('request_failed'),
      onFinish:finish,
    })
  }
  function refresh(operation:CreationIntent,startNew:boolean,secrets:{password:string;password_confirmation:string}) {
    let posting=false
    // Read the actual authorized owner/target again, even if the visible
    // Inertia history already contains an Accounts snapshot.
    router.get(p.navigation.accounts,{},{
      preserveScroll:true,preserveState:true,
      onSuccess:page=>{
        const current=freshPage(page.props)
        if(!current){setMessage('request_failed');return}
        if(startNew){
          // Deliberate operator abandonment, after showing current state;
          // never automatically assign a new ID to an uncertain retry.
          clear(operation)
          setData(draft(emptyIntent(current,kind)))
          return
        }
        if(retainedConflict(current,kind,operation)){setMessage('creation_conflict');return}
        // An absent row is not proof the original request never committed.
        // The same ID and owning operation handle absence, races and drift.
        posting=true
        post(current,operation,true,secrets)
      },
      onError:()=>setMessage('request_failed'),
      onHttpException:()=>{setMessage('request_failed');return false},
      onNetworkError:()=>{setMessage('request_failed');return false},
      onCancel:()=>setMessage('request_failed'),
      onFinish:()=>{if(!posting)finish()},
    })
  }
  function submit(event:FormEvent) {
    event.preventDefault()
    if(!begin())return
    const secrets={password:data.password,password_confirmation:data.password_confirmation}
    if(pending)refresh(pending,false,secrets)
    else {
      const operation=intent(data)
      remember(operation)
      post(p,operation,false,secrets)
    }
  }
  function startNew() {
    if(pending&&begin())refresh(pending,true,{password:'',password_confirmation:''})
  }
  return {data,change,processing,pending,message,submit,startNew}
}
function CreationFeedback({form,t,kind}:{form:ReturnType<typeof useCreation>;t:Translate;kind:CreationKind}) {
  if(form.processing)return <p role="status" className="admin-muted text-sm">{t('saving')}</p>
  return <>
    {form.message&&form.message!=='request_failed'&&form.message!=='daily_login_taken'&&<p role="alert" className="text-sm text-red-900">{t(form.message)}</p>}
    {form.pending&&<p role="status" className="admin-notice admin-notice-warning">{t('request_failed')}{kind!=='linked'&&' '+t('retry_password')}</p>}
  </>
}
function CreationButtons({form,t,label}:{form:ReturnType<typeof useCreation>;t:Translate;label:string}) {
  return <div className="flex flex-wrap gap-2">
    <button className={primary} disabled={form.processing}>{t(form.pending?'retry_creation':label)}</button>
    {form.pending&&<button className={secondary} type="button" disabled={form.processing} onClick={form.startNew}>{t('start_new_creation')}</button>}
  </div>
}
function CreateAccount({ p,t,shared=false }: { p:Props;t:Translate;shared?:boolean }) {
  const kind=shared?'shared':'local'
  const form=useCreation(p,kind)
  const prefix=shared?'shared-create':'local-create'
  return <section className={panel+' space-y-4'}>
    <h2 className="text-lg font-semibold">{t(shared?'create_shared_identity':'create_account')}</h2>
    {shared&&<p className="text-sm text-slate-600">{t('shared_identity_help')}</p>}
    <CreationFeedback form={form} t={t} kind={kind}/>
    <form className="space-y-4" onSubmit={form.submit}>
      <Field id={prefix+'-login'} label={t('username')}><input className={inputClass} dir="auto" autoComplete="off" id={prefix+'-login'} aria-invalid={form.message==='daily_login_taken'} aria-describedby={form.message==='daily_login_taken'?prefix+'-taken':undefined} required disabled={form.processing||!!form.pending} value={form.data.login} onChange={(e)=>form.change({login:e.target.value})}/></Field>
      {form.message==='daily_login_taken'&&<p id={prefix+'-taken'} role="alert" className="text-sm text-red-900">{t(form.message)}</p>}
      <div className="grid gap-4 md:grid-cols-2">
        <PasswordField id={prefix+'-password'} label={t('password')} value={form.data.password} change={(s)=>form.change({password:s})} t={t} autoComplete="new-password"/>
        <PasswordField id={prefix+'-confirm'} label={t('confirm_password')} value={form.data.password_confirmation} change={(s)=>form.change({password_confirmation:s})} t={t} autoComplete="new-password"/>
      </div>
      <p className="text-xs text-slate-600">{t('password_requirements')}</p>
      {!shared&&<GrantFields site={p.target_kind==='site'} prefix={prefix} value={form.data} change={form.change} t={t} disabled={form.processing||!!form.pending}/>}
      <CreationButtons form={form} t={t} label={shared?'create_shared_identity':'create_account'}/>
    </form>
  </section>
}
function LinkIdentity({ p,t }: { p:Props;t:Translate }) {
  const identities=(p.shared_identities||[]).filter((i)=>i.enabled)
  const form=useCreation(p,'linked')
  const unavailable=form.pending&&!identities.some(i=>i.id===form.pending?.shared_id)
  return <section className={panel+' space-y-4'}>
    <h2 className="text-lg font-semibold">{t('link_shared_identity')}</h2>
    <CreationFeedback form={form} t={t} kind="linked"/>
    {!identities.length&&!form.pending?<p className="text-sm text-slate-600">{t('no_identities')}</p>:<form className="space-y-4" onSubmit={form.submit}>
      <Field id="link-identity" label={t('shared_identities')}><select id="link-identity" className={inputClass} required disabled={form.processing||!!form.pending} value={form.data.shared_id} onChange={(e)=>form.change({shared_id:e.target.value})}><option value="">{t('choose_identity')}</option>{unavailable&&<option value={form.pending?.shared_id}>{t('credential_disabled')}</option>}{identities.map((i)=><option key={i.id} value={i.id}>{i.login}</option>)}</select></Field>
      <GrantFields site={p.target_kind==='site'} prefix="link-grants" value={form.data} change={form.change} t={t} disabled={form.processing||!!form.pending}/>
      <CreationButtons form={form} t={t} label="link_shared_identity"/>
    </form>}
  </section>
}
function Accounts({p,t}:{p:Props;t:Translate}) {
  const site=p.target_kind==='site'
  const actions:CreationKind[]=p.scope!=='control'?['local']:site?['local','linked','shared']:['local','shared']
  const labels={local:'create_account',linked:'link_shared_identity',shared:'create_shared_identity'}
  // Keep each form mounted. More than one kind can have an unresolved receipt.
  const [expanded,setExpanded]=useState(()=>actions.filter(kind=>readPending(creationKey(p,kind)!)))
  return <div className="admin-account-workspace space-y-4">
    <PageActions>
        {actions.map(kind=><button type="button" key={kind} aria-expanded={expanded.includes(kind)}
          aria-controls={'create-'+kind} className={kind==='local'?primary:secondary}
          onClick={()=>setExpanded(old=>old.includes(kind)?old.filter(item=>item!==kind):[...old,kind])}>
          {kind==='local'&&<Plus size={17} aria-hidden="true"/>}{t(labels[kind])}
        </button>)}
    </PageActions>
    {actions.map(kind=><div key={kind} id={'create-'+kind} hidden={!expanded.includes(kind)}>
      {kind==='linked'?<LinkIdentity p={p} t={t}/>:<CreateAccount p={p} t={t} shared={kind==='shared'}/>}
    </div>)}
    <AccountList p={p} t={t}/>
  </div>
}
function SessionSettings({p,t}:{p:Props;t:Translate}) {
  const policy=p.policy!
  function duration(minutes:number){
    if(!Number.isSafeInteger(minutes)||minutes<1)return ''
    const parts=[['day',Math.floor(minutes/1440)],['hour',Math.floor(minutes%1440/60)],['minute',minutes%60]] as const
    return parts.filter(([,count])=>count>0).map(([unit,count])=>new Intl.NumberFormat(p.locale,{style:'unit',unit,unitDisplay:'long'}).format(count)).join(' ')
  }
  const site=p.target_kind==='site'
  const form=useForm({minutes:String(policy.effective_minutes),inherit:site&&policy.override_minutes===null})
  useEffect(()=>{form.setData({minutes:String(policy.effective_minutes),inherit:site&&policy.override_minutes===null})},[policy.effective_minutes,policy.override_minutes,site])
  return <section className="admin-card-pad space-y-4">
    <h2 className="text-lg font-semibold">{t('settings_sessions')}</h2>
    <p className="admin-notice">{t('session_immediate')}</p>
    <dl className="grid gap-2 rounded-lg bg-slate-50 p-4 text-sm"><div className="flex flex-wrap justify-between gap-2"><dt>{t('effective_idle')}</dt><dd className="font-medium"><bdi>{new Intl.NumberFormat(p.locale).format(policy.effective_minutes)}</bdi> · {duration(policy.effective_minutes)}</dd></div>{site&&<div className="flex flex-wrap justify-between gap-2"><dt>{t('default_idle')}</dt><dd><bdi>{new Intl.NumberFormat(p.locale).format(policy.default_minutes)}</bdi> · {duration(policy.default_minutes)}</dd></div>}</dl>
    <p className="text-sm text-slate-600">{t('settings_help')}</p>
    <form className="space-y-4" onSubmit={(e)=>{
      e.preventDefault()
      form.transform((data)=>({inherit:data.inherit,minutes:data.inherit?null:Number(data.minutes)}))
      form.post(p.navigation.save_settings,{headers:headers(p),preserveScroll:true,preserveState:true})
    }}>
      <label className="flex items-center gap-2 text-sm"><input type="checkbox" className="size-4 shrink-0 accent-[var(--admin-brand)]" checked={form.data.inherit} onChange={(e)=>form.setData('inherit',e.target.checked)}/>{t(site?'inherit':'restore_default')}</label>
      {!form.data.inherit&&<Field id="session-minutes" label={t('session_idle')}><input className={inputClass} id="session-minutes" type="number" inputMode="numeric" min={1} step={1} required value={form.data.minutes} onChange={(e)=>form.setData('minutes',e.target.value)}/></Field>}
      {!form.data.inherit&&<output className="block text-sm admin-muted" htmlFor="session-minutes">{duration(Number(form.data.minutes))}</output>}
      <button className={primary} disabled={form.processing}>{t(form.processing?'saving':'save')}</button>
    </form>
  </section>
}
// Capture only the transient correlation value on a full-page handoff.
// Never put it in Inertia state, persistent browser storage or a URL query.
const switchLocator = (() => {
  const url = new URL(window.location.href)
  if (!['switch-prepare', 'switch-authorize', 'switch-complete'].includes(url.searchParams.get('action') || '')) return ''
  const value = url.hash.slice(1)
  window.history.replaceState(window.history.state, '', url.pathname + url.search)
  return value
})()

function Switching({p,t}:{p:Props;t:Translate}) {
  const form = useRef<HTMLFormElement>(null)
  const sent = useRef(false)
  useEffect(() => {
    if (switchLocator && form.current && !sent.current) {
      sent.current = true
      form.current.requestSubmit()
    }
  }, [])
  return <main className="flex min-h-dvh items-center justify-center p-4"><section className={panel+' w-full max-w-md space-y-4'}>
    <Head title={t('switch_site')+' · AChrix'}/>
    <div className="admin-brand admin-auth-brand" dir="ltr"><span className="admin-mark" aria-hidden="true">A</span>AChrix</div>
    <h1 className="text-xl font-semibold">{t(switchLocator?'switching_site':'switch_site')}</h1>
    {!switchLocator&&<p role="alert" className="admin-notice admin-notice-warning">{t('switch_unavailable')}</p>}
    <p className="break-all text-sm text-slate-600"><bdi>{p.address}</bdi></p>
    {switchLocator&&<form ref={form} method="post" action={p.switch_action}>
      <input type="hidden" name="_token" value={p.csrf}/><input type="hidden" name="flow" value={switchLocator}/>
      <button className={primary} type="submit">{t('continue_switch')}</button>
    </form>}
    <a className={secondary} href={p.navigation.home}>{t('overview')}</a>
  </section></main>
}
function SiteSwitcher({p,t,mobile,events}:{p:Props;t:Translate;mobile:boolean;events:Pick<React.ComponentProps<typeof Link>,'onSuccess'|'onHttpException'|'onNetworkError'>}){
  const ctx=p.editorial_context
  const control=p.scope==='control'
  const target=ctx?.public_address||p.selected_address||p.address
  const title=t(control&&!ctx?'control':'current_site')
  const active=ctx?.site
  const sites=(p.sites||[]).filter(site=>site.enabled)
  const shared=p.switch_destinations||[]
  const enabled=control?sites.length>1:shared.length>0
  const [open,setOpen]=useState(false)
  const [titles,setTitles]=useState<Record<string,string>>({})
  const box=useRef<HTMLDivElement>(null)
  const trigger=useRef<HTMLButtonElement>(null)
  const id=mobile?'mobile-switch-sites':'switch-sites'
  useEffect(()=>{
    if(!open)return
    const outside=(e:Event)=>{if(!box.current?.contains(e.target as Node))setOpen(false)}
    const close=()=>setOpen(false)
    const drawer=box.current?.closest('dialog')
    drawer?.addEventListener('close',close)
    document.addEventListener('pointerdown',outside)
    document.addEventListener('focusin',outside)
    const abort=new AbortController()
    const url=new URL(p.address)
    url.searchParams.set('action','switch-titles')
    fetch(url,{signal:abort.signal,cache:'no-store',redirect:'error',headers:{Accept:'application/json'}})
      .then(r=>r.ok?r.json():{}).then(data=>{if(!abort.signal.aborted)setTitles(data)}).catch(()=>{})
    return ()=>{
      abort.abort()
      drawer?.removeEventListener('close',close)
      document.removeEventListener('pointerdown',outside)
      document.removeEventListener('focusin',outside)
    }
  },[open,p.address])
  const label=active&&titles[active]||title
  const face=<><span className="admin-icon-tile"><Globe size={17} aria-hidden="true"/></span>
    <span className="min-w-0 flex-1"><strong className="block truncate"><bdi>{label}</bdi></strong>
    <bdi dir="ltr" className="admin-muted block truncate text-xs">{siteLabel(target)}</bdi></span></>
  if(!enabled)return <Link {...events} className="admin-site" title={target} href={control||!ctx?p.navigation.home:address(ctx,{view:'overview'})}>{face}</Link>
  function item(key:string,url:string,current:boolean){
    const [host,...path]=siteLabel(url).split('/')
    return <><Globe size={16} aria-hidden="true"/><span className="min-w-0 grow">
      {titles[key]&&<strong className="block"><bdi>{titles[key]}</bdi></strong>}
      <bdi className="admin-destination-url" title={url} dir="ltr"><span className="block">{host}</span>{path.length>0&&<span className="block">/{path.join('/')}</span>}</bdi></span>{current&&<Check size={16} aria-hidden="true"/>}</>
  }
  return <div className="admin-switch" ref={box} onKeyDown={e=>{
    if(open&&e.key==='Escape'){e.preventDefault();e.stopPropagation();setOpen(false);trigger.current?.focus()}
  }}>
    <button ref={trigger} className="admin-site text-start" title={target} type="button" aria-controls={id} aria-expanded={open}
      aria-label={t('switch_site')+': '+target} onClick={()=>setOpen(!open)}>
      {face}<ChevronDown size={15} aria-hidden="true" className={open?'rotate-180':''}/>
    </button>
    {open&&<div id={id} className="admin-destinations" role="group" aria-label={t('switch_site')}>
      {control?sites.map(site=>site.id===active?
        <div key={site.id} aria-current="true">{item(site.id,site.public_address,true)}</div>:
        <Link key={site.id} {...events} onClick={()=>setOpen(false)} href={overviewUrl(site)}>{item(site.id,site.public_address,false)}</Link>):
        <>
          <div aria-current="true">{item(active!,p.address,true)}</div>
          {shared.map(site=><form key={site.id} method="post" action={p.navigation.switch_begin}>
            <input type="hidden" name="_token" value={p.csrf}/><input type="hidden" name="site" value={site.id}/>
            <button type="submit" aria-label={t('switch_site')+': '+site.address}>{item(site.id,site.address,false)}</button>
          </form>)}
        </>}
    </div>}
  </div>
}
type NavItem = {name:string;href:string;icon:LucideIcon}
function siteLabel(address:string) {
  try {
    const url=new URL(address)
    return url.host+(url.pathname==='/'?'':url.pathname)
  } catch { return address }
}
function ViewSite({ctx,t,confirmed}:{ctx:Workspace;t:Translate;confirmed:boolean}){
  const [message,setMessage]=useState('')
  const sequence=useRef(0)
  function close(){sequence.current++;setMessage('')}
  const checking=message==='loading_editorial'
  const label=t('nav_view_site')
  const icon=<><ExternalLink size={19} aria-hidden="true"/><span className="max-[760px]:hidden">{label}</span></>
  const link=<a className="admin-button admin-ghost" aria-label={label} href={ctx.public_address} target="_blank" rel="noopener noreferrer" title={ctx.public_address}>{icon}</a>
  if(confirmed||!ctx.can_publish)return link
  async function check(){
    const current=++sequence.current
    setMessage('loading_editorial')
    try{
      const review=await request<Review>(action(ctx,'publication-review'),ctx)
      if(sequence.current!==current)return
      setMessage(!review.serving_configured?'serving_not_configured':review.generation_status==='unpublished'?'first_publication_help':'overview_publication_'+review.generation_status)
    }catch(error){if(sequence.current===current)setMessage(failureMessage(error,'overview_publication_unavailable'))}
  }
  return <>
    <button type="button" className="admin-button admin-ghost" aria-haspopup="dialog" aria-label={label} title={ctx.public_address} onClick={()=>void check()}>{icon}</button>
    {message&&<ReviewDialog title={label} close={close}>
      <p dir="ltr" className="admin-muted break-all">{ctx.public_address}</p>
      <p role="status">{t(message)}</p>
      <div className="admin-actions justify-end">
        <button type="button" autoFocus className={secondary} onClick={close}>{t('close')}</button>
        {message==='overview_publication_confirmed'?<a className={primary} href={ctx.public_address} target="_blank" rel="noopener noreferrer" onClick={close}>{label}</a>:!checking&&<Link className={primary} href={address(ctx,{view:'publication'})} onSuccess={()=>setMessage('')}>{t('review_publication')}</Link>}
      </div>
    </ReviewDialog>}
  </>
}
function Shell({p,t,children}:{p:Props;t:Translate;children:ReactNode}) {
  const actor=p.actor!
  const ctx=p.editorial_context
  const target=ctx?.public_address||p.selected_address||p.address
  const admin=actor.grants.administrator
  const control=p.scope==='control'
  const logout=useForm({})
  const editorialUrl=(view:string)=>ctx?address(ctx,{view}):p.navigation.home
  const overviewUrl=ctx?editorialUrl('overview'):p.navigation.home
  const groups:{label?:string;items:NavItem[]}[]=[
    {items:[ctx||!control||!admin?{name:'overview',href:overviewUrl,icon:LayoutDashboard}:{name:'sites',href:p.navigation.home,icon:Globe}]},
    {label:'nav_content',items:ctx?[
      ...(ctx.can_read||ctx.can_edit?contentOrder.flatMap(kind=>{
        const {view,icon}=contentKinds[kind]
        return [{name:view,href:editorialUrl(view),icon},...(kind==='post'&&ctx.can_read?[
          {name:'categories',href:editorialUrl('categories'),icon:FolderTree},
          {name:'tags',href:editorialUrl('tags'),icon:Tags},
        ]:[])]
      }):[]),
      ...(ctx.can_media?[{name:'media',href:editorialUrl('media'),icon:Images}]:[])
    ]:[]},
    {label:'nav_site',items:ctx?[
      ...(ctx.can_theme?[{name:'themes',href:editorialUrl('themes'),icon:Palette}]:[]),
      ...(ctx.can_publish?[{name:'publication',href:editorialUrl('publication'),icon:ListChecks}]:[])
    ]:[]},
    {label:'nav_administration',items:admin?[
      {name:'accounts',href:p.navigation.accounts,icon:Users},
      {name:'settings',href:p.navigation.settings,icon:SettingsIcon},
      ...(ctx?[{name:'operations',href:editorialUrl('operations'),icon:Activity}]:[])
    ]:[]},
  ]
  const [actions,setActions]=useState<HTMLDivElement|null>(null)
  const editing=!!(p.open_revision||p.new_content_id)
  const introductions:Record<string,string|undefined>={
    overview:ctx?'overview_intro':undefined,sites:'choose_site',
    posts:editing?undefined:'editor_posts_intro',pages:editing?undefined:'editor_pages_intro',
    accounts:p.target_kind==='site'?'accounts_site_help':'accounts_control_help',
    operations:'operations_intro',settings:p.target_kind==='control'&&p.integration_settings?'settings_control_intro':ctx&&p.public_settings?'settings_intro':'settings_sessions',publication:'publication_help',
    themes:'themes_intro',media:'media_intro',categories:'tax_categories_intro',tags:'tax_tags_intro',
  }
  const intro=introductions[p.screen]
  const drawer=useRef<HTMLDialogElement>(null)
  const heading=useRef<HTMLHeadingElement>(null)
  const pageUrl=usePage().url
  const routeKey=useMemo(()=>{
    const url=new URL(pageUrl,window.location.origin)
    url.searchParams.delete('lang')
    return url.pathname+'?'+url.searchParams.toString()
  },[pageUrl])
  const previousRoute=useRef(routeKey)
  const [visiting,setVisiting]=useState(false)
  const [navigationError,setNavigationError]=useState('')
  const navigationAlert=useRef<HTMLParagraphElement>(null)
  function failedVisit(message:string){
    drawer.current?.close()
    setNavigationError(message)
    requestAnimationFrame(()=>navigationAlert.current?.focus())
    return false
  }
  // Apply only to navigation. Mutation and recovery handlers own their
  // responses, including an unconfirmed session transition.
  const navigationEvents={
    onHttpException:({status}:{status:number})=>{
      if(status===403)return failedVisit('nav_forbidden')
      if(status===404)return failedVisit('nav_unavailable')
    },
    onNetworkError:()=>failedVisit('nav_disconnected'),
    onSuccess:()=>{drawer.current?.close();setNavigationError('')},
  }
  useEffect(()=>{
    const start=router.on('start',event=>{if(event.detail.visit.method==='get')setVisiting(true)})
    const finish=router.on('finish',event=>{if(event.detail.visit.method==='get')setVisiting(false)})
    return ()=>{start();finish()}
  },[])
  useEffect(()=>{
    if(previousRoute.current!==routeKey){
      previousRoute.current=routeKey
      setNavigationError('')
      drawer.current?.close()
      if(!document.activeElement?.closest('.admin-filter'))heading.current?.focus({preventScroll:true})
    }
  },[routeKey])
  useEffect(()=>{
    const wide=window.matchMedia('(width > 760px)')
    const close=()=>{if(wide.matches)drawer.current?.close()}
    wide.addEventListener('change',close)
    return ()=>wide.removeEventListener('change',close)
  },[])
  function navigation(mobile:boolean) {
    return <aside className="admin-sidebar">
      <div className="flex items-start justify-between gap-2">
        <Link {...navigationEvents} href={p.navigation.home} className="admin-brand"><span className="admin-mark" aria-hidden="true">A</span>AChrix</Link>
        {mobile&&<button type="button" autoFocus className="admin-button admin-secondary" aria-label={t('close')} onClick={()=>drawer.current?.close()}><X size={19} aria-hidden="true"/></button>}
      </div>
      <SiteSwitcher key={routeKey} p={p} t={t} mobile={mobile} events={navigationEvents}/>
      <nav aria-label={t('management')} className="admin-nav">
        {groups.filter(group=>group.items.length>0).map((group,i)=><div key={group.label||i} className="admin-nav-group">
          {group.label&&<p className="admin-nav-label">{t(group.label)}</p>}
          {group.items.map(({name,href,icon:Icon})=><Link key={name} href={href} {...navigationEvents} aria-current={p.screen===name?'page':undefined} className={name==='categories'||name==='tags'?'admin-nav-link admin-nav-sub':'admin-nav-link'}><Icon size={19} strokeWidth={1.8} aria-hidden="true"/>{t(name)}</Link>)}
        </div>)}
      </nav>
      {control&&ctx&&<div className="mt-auto pt-6"><Link {...navigationEvents} className="admin-nav-link" href={p.navigation.home}><Globe size={19} aria-hidden="true"/>{t('back_to_sites')}</Link></div>}
    </aside>
  }
  const [avatar,setAvatar]=useState(p.avatar||'0')
  const [editingAvatar,editAvatar]=useState(false)
  useEffect(()=>setAvatar(p.avatar||'0'),[p.avatar])
  return <AvatarContext.Provider value={{value:avatar,open:()=>editAvatar(true)}}>
    {editingAvatar&&<AvatarEditor p={p} t={t} initial={avatar} close={()=>editAvatar(false)} save={next=>{setAvatar(next);editAvatar(false)}}/>}
    <div className="admin-shell">
    {navigation(false)}
    <dialog ref={drawer} className="admin-drawer" aria-label={t('management')} onClick={event=>{if(event.target===event.currentTarget)drawer.current?.close()}}>
      {navigation(true)}
    </dialog>
    <div className="admin-workspace">
      <header className="admin-topbar">
        <div className="admin-topbar-context flex min-w-0 items-center gap-3">
          <button className="admin-button admin-ghost admin-menu-toggle" type="button" aria-label={t('nav_open')} onClick={()=>drawer.current?.showModal()}><Menu size={20} aria-hidden="true"/></button>
          <span className="admin-crumb">{t(control?'control':'nav_site')}<ChevronRight size={19} className="rtl:rotate-180" aria-hidden="true"/></span>
          <div className="min-w-0"><strong className="block truncate">{t(p.screen)}</strong><span className="admin-mobile-site" title={target}><bdi dir="ltr">{siteLabel(target)}</bdi></span></div>
        </div>
        <div className="admin-top-actions">
          {ctx&&<ViewSite key={JSON.stringify([ctx.site,ctx.actor_key,routeKey])} ctx={ctx} t={t} confirmed={p.overview?.publication?.status==='confirmed'}/>}
          <LanguageSelect p={p} t={t}/>
          <span className="admin-user"><MyAvatar t={t}/><bdi title={actor.login} className="max-w-32 truncate">{actor.login}</bdi></span>
          <form onSubmit={e=>{e.preventDefault();logout.post(p.navigation.sign_out,{headers:headers(p)})}}><button className="admin-button admin-ghost" aria-label={t('sign_out')} title={t('sign_out')} disabled={logout.processing}><LogOut size={18} aria-hidden="true"/></button></form>
        </div>
      </header>
      <main className="admin-main" aria-busy={visiting}>
        <div className="admin-heading">
          <div className="min-w-0">
            <h1 ref={heading} tabIndex={-1}>{t(p.screen)}</h1>
            {intro&&<p className="admin-muted">{t(intro)}</p>}
            {p.selected_address&&<p className="admin-muted text-sm">{t('management_address')} · <bdi dir="ltr">{p.selected_address}</bdi></p>}
          </div>
          <div className="admin-actions" ref={setActions}/>
        </div>
        {visiting&&<p role="status" className="sr-only">{t('loading_editorial')}</p>}
        <div className="space-y-5">
          {navigationError&&<p ref={navigationAlert} role="alert" tabIndex={-1} className="admin-notice admin-notice-warning">{t(navigationError)}</p>}
          <Feedback p={p} t={t}/>
          <ActionTarget.Provider value={actions}><WorkspaceMemory scope={JSON.stringify([p.scope,actor.id,actor.kind,actor.grants,ctx?.site,ctx?.actor_key,p.address])} themeAuthority={ctx}>{children}</WorkspaceMemory></ActionTarget.Provider>
        </div>
      </main>
    </div>
  </div></AvatarContext.Provider>
}
function Management(p:Props) {
  useEffect(()=>{if(!p.actor||p.screen==='login'||p.screen==='switching')clearSiteList()},[p.actor,p.screen])
  const query=new URL(usePage().url,window.location.origin).searchParams
  const t=useMemo(()=>translator(p.language_sources),[p.language_sources])
  if(p.screen==='switching')return <Switching p={p} t={t}/>
  if(p.screen==='authorize'&&p.consent)return <ConsentPage p={p} t={t}/>
  if(p.screen==='login'||!p.actor)return <Login p={p} t={t}/>
  const ctx=p.editorial_context
  const actor=p.actor
  const target=p.selected_address||p.address
  const editorialUrl=(view:string)=>ctx?address(ctx,{view}):p.navigation.home
  return <>
    <Head title={t(p.screen)+' · AChrix'}/>
    {p.screen==='overview'&&p.scope==='control'&&!ctx&&!actor.grants.administrator&&<p className="admin-notice">{t('control_limited')}</p>}
    {p.screen==='overview'&&ctx&&p.overview&&<CurrentHistoryView t={t}><Overview ctx={ctx} value={p.overview} schedules={p.post_schedules} locale={p.locale} t={t}/></CurrentHistoryView>}
    {p.screen==='overview'&&p.can_associate&&<AssociateAccount p={p} t={t}/>}
    {p.screen==='overview'&&<details className={panel}><summary className="cursor-pointer font-medium">{t('account')}</summary><div className="mt-3 space-y-2"><MyAvatar t={t} large/><p className="text-sm text-slate-600">{t('signed_in_as')}</p><p className="text-lg font-semibold"><bdi className="whitespace-pre-wrap break-all">{actor.login}</bdi></p><p className="text-sm text-slate-600">{t('account_id')} <bdi>{actor.id}</bdi> · {t(actor.kind)}</p><GrantSummary grants={actor.grants} t={t}/></div></details>}
    {p.screen==='sites'&&<Sites key={p.address+':'+p.actor?.id} p={p} t={t}/>}
    {p.screen==='accounts'&&<Accounts key={creationKey(p,'local')??target} p={p} t={t}/>}
    {p.screen==='operations'&&p.operations&&ctx&&<Operations key={[p.operations.site,ctx.actor_key].join(':')} ctx={ctx} value={p.operations} t={t} back={p.navigation.settings} publication={editorialUrl('publication')} />}
    {p.screen==='settings'&&(ctx&&p.public_settings?
      <Suspense fallback={<Loading t={t}/>}>
        <Editorial key={[ctx.site,ctx.actor_key,'settings'].join(':')} p={p} t={t} sessions={p.policy&&<SessionSettings p={p} t={t}/>} connections={(p.integration_settings||p.connections)&&<Connections key={target} p={p} t={t} embedded/>}/>
      </Suspense>:p.policy&&<div className="admin-card"><SessionSettings key={target} p={p} t={t}/></div>)}
    {!(p.screen==='settings'&&ctx&&p.public_settings)&&(p.integration_settings||p.connections)&&<Connections key={target} p={p} t={t}/>}
    {p.screen==='settings'&&ctx&&actor.grants.administrator&&<div className="admin-editor-actions">
      <p className="admin-muted text-sm">{t('operations_intro')}</p>
      <Link href={editorialUrl('operations')} className={secondary}><Activity size={17} aria-hidden="true"/>{t('operations_open')}</Link>
    </div>}
    {ctx&&ctx.can_read&&(p.screen==='categories'||p.screen==='tags')&&<CurrentHistoryView t={t}>
      <Suspense fallback={<Loading t={t}/>}><Taxonomy key={JSON.stringify([ctx.site,ctx.actor_key,p.screen])} ctx={ctx} locale={p.locale} t={t} kind={p.screen==='tags'?'tag':'category'}/></Suspense>
    </CurrentHistoryView>}
    {ctx&&p.screen==='themes'&&p.theme_view&&<Suspense fallback={<Loading t={t}/>}><Themes key={JSON.stringify([ctx.site,ctx.actor_key])} p={p} t={t}/></Suspense>}
    {/* The first confirmed save adopts its content URL in place. Keep the
        editor mounted during locale visits, including that first saved entry. */}
    {ctx&&[...contentViews,'media','publication'].includes(p.screen)&&<Suspense fallback={<Loading t={t}/>}><Editorial key={[ctx.site,ctx.actor_key,p.screen,query.get('revision'),p.open_revision||p.new_content_id?'editor':''].join(':')} p={p} t={t}/></Suspense>}
  </>
}
// Inertia's persistent layout keeps only the shell across ordinary visits.
// Its identity is scoped to the actual actor and selected site. Page/editor
// state keeps the established remount and exact workspace identity rules.
function ManagementLayout({children,...p}:Props&{children:ReactNode}) {
  const t=useMemo(()=>translator(p.language_sources),[p.language_sources])
  useEffect(()=>{document.documentElement.lang=p.locale;document.documentElement.dir=p.direction},[p.locale,p.direction])
  const ctx=p.editorial_context
  return <HistoryRestoration>{p.screen==='login'||p.screen==='switching'||!p.actor?children:
    <Shell key={JSON.stringify([p.scope,p.actor.id,p.actor.kind,ctx?.actor_key,ctx?.site,p.address])} p={p} t={t}>{children}</Shell>}
  </HistoryRestoration>
}
export default Object.assign(Management,{layout:ManagementLayout})
