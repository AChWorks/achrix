import { Link, router, useForm } from '@inertiajs/react'
import { useEffect, useState, type FormEvent, type ReactNode } from 'react'

type Grants = { administrator: boolean; content_read: boolean; draft_edit: boolean }
type Account = { id: string; login: string | null; kind: 'local' | 'shared' | 'unlinked'; enabled: boolean; credential_enabled: boolean; grants: Grants }
type Actor = { id: string; login: string; grants: Grants }
type Site = { id: string; public_address: string; management_address: string; enabled: boolean; manage_url: string }
type Identity = { id: string; login: string; enabled: boolean }
type Policy = { default_minutes: number; override_minutes: number | null; effective_minutes: number }
type Navigation = { home: string; accounts: string; settings: string; sign_in: string; sign_out: string; save_settings: string; create_local: string; create_shared: string; create_linked: string; set_grants: string }
type Props = {
  locale: string; direction: 'ltr' | 'rtl'; languages: { code: string; name: string }[]; messages: Record<string, string>
  address: string; scope: 'control' | 'site'; screen: string; csrf: string
  actor?: Actor; selected_address?: string | null; target_kind?: 'control' | 'site'
  navigation: Navigation; login_options?: ('local' | 'shared')[]
  accounts?: Account[]; sites?: Site[]; shared_identities?: Identity[]; creation_id?: string; shared_creation_id?: string; link_creation_id?: string
  policy?: Policy; notice?: string | null; error?: string | null; errors?: Record<string, string | string[]>
}
type Translate = (key: string) => string

const inputClass = 'block w-full rounded-lg border border-slate-300 bg-white px-3 py-2.5 text-slate-900 shadow-sm'
const primary = 'inline-flex min-h-11 items-center justify-center rounded-lg bg-slate-800 px-4 py-2 font-medium text-white hover:bg-slate-700'
const secondary = 'inline-flex min-h-11 items-center justify-center rounded-lg border border-slate-300 bg-white px-4 py-2 font-medium text-slate-800 hover:bg-slate-100'
const panel = 'rounded-xl border border-slate-200 bg-white p-5 shadow-sm sm:p-6'

function Field({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return <div className="space-y-1.5"><label htmlFor={id} className="block text-sm font-medium text-slate-800">{label}</label>{children}</div>
}
function PasswordField({ id, label, value, change, t, autoComplete }: { id: string; label: string; value: string; change: (s: string) => void; t: Translate; autoComplete: string }) {
  const [visible, setVisible] = useState(false)
  return <Field id={id} label={label}>
    <div className="flex items-stretch rounded-lg border border-slate-300 bg-white shadow-sm focus-within:ring-1 focus-within:ring-slate-500">
      <input className="min-w-0 flex-1 rounded-s-lg px-3 py-2.5 text-slate-900" id={id} type={visible ? 'text' : 'password'} dir="auto" autoComplete={autoComplete} value={value} onChange={(event) => change(event.target.value)} required />
      <button className="shrink-0 rounded-e-lg px-3 text-xs font-medium text-slate-700 hover:bg-slate-100" type="button" aria-pressed={visible} aria-label={t(visible ? 'hide_password' : 'show_password')} onClick={() => setVisible(!visible)}>{t(visible ? 'hide_password' : 'show_password')}</button>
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
    <label htmlFor="interface-language" className="text-sm text-slate-600">{t('language')}</label>
    <select id="interface-language" className="rounded-lg border border-slate-300 bg-white px-2 py-1.5 text-sm" value={p.locale} onChange={(event) => {
      const url = new URL(window.location.href)
      url.searchParams.set('lang', event.target.value)
      router.get(url.toString(), {}, { preserveState: true, preserveScroll: true })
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
  return <main className="flex min-h-dvh flex-col items-center justify-center gap-5 p-4 sm:p-8">
    <div className="w-full max-w-md space-y-5">
      <header className="text-center">
        <div className="mx-auto mb-3 flex size-12 items-center justify-center rounded-xl bg-slate-800 text-xl font-semibold text-white" aria-hidden="true">A</div>
        <p className="text-2xl font-semibold tracking-tight">AChrix</p>
        <h1 className="mt-2 text-lg font-medium">{t(p.scope === 'control' ? 'sign_in_to_control' : 'sign_in_to_site')}</h1>
        <p className="mt-1 break-all text-sm text-slate-500" dir="ltr">{p.address}</p>
      </header>
      <section className={panel + ' space-y-5'}>
        <Feedback p={p} t={t} />
        <form onSubmit={submit} className="space-y-5">
          <Field id="login-username" label={t('username')}><input id="login-username" className={inputClass} dir="auto" autoComplete="username" value={form.data.login} onChange={(e) => form.setData('login', e.target.value)} required /></Field>
          <PasswordField id="login-password" label={t('password')} value={form.data.password} change={(value) => form.setData('password', value)} t={t} autoComplete="current-password" />
          {options.length > 1 && <Field id="login-type" label={t('account_type')}><select className={inputClass} id="login-type" required value={form.data.namespace} onChange={(e) => form.setData('namespace', e.target.value)}><option value="">{t('select_account_type')}</option>{options.map((option) => <option key={option} value={option}>{t(option)}</option>)}</select></Field>}
          <button disabled={form.processing} type="submit" className={primary + ' w-full'}>{t('sign_in')}</button>
        </form>
      </section>
      <div className="flex justify-center"><LanguageSelect p={p} t={t}/></div>
    </div>
  </main>
}
function GrantFields({ prefix, value, change, t }: { prefix: string; value: Grants; change: (g: Grants) => void; t: Translate }) {
  return <fieldset className="space-y-2">
    <legend className="mb-1 text-sm font-medium">{t('permissions')}</legend>
    {(['administrator','content_read','draft_edit'] as const).map((key) => <label className="flex items-center gap-2 text-sm" key={key} htmlFor={prefix + '-' + key}><input type="checkbox" id={prefix + '-' + key} className="size-4 accent-slate-800" checked={key !== 'administrator' && value.administrator ? true : value[key]} disabled={key !== 'administrator' && value.administrator} onChange={(event) => change({...value, [key]:event.target.checked})} />{t(key === 'content_read' ? 'read_content' : key === 'draft_edit' ? 'edit_drafts' : key)}</label>)}
  </fieldset>
}
function GrantSummary({ grants, t }: { grants: Grants; t: Translate }) {
  const values = grants.administrator ? [t('administrator')] : [grants.content_read && t('read_content'), grants.draft_edit && t('edit_drafts')].filter(Boolean)
  return <span>{values.join(' · ') || t('member')}</span>
}
const member: Grants = {administrator:false,content_read:true,draft_edit:false}
function AccountEditor({ p, t, account, close }: { p: Props; t: Translate; account: Account; close: () => void }) {
  const form = useForm({account_id: account.id, ...account.grants})
  return <form className="mt-3 space-y-3 rounded-lg bg-slate-50 p-4" onSubmit={(e) => {
    e.preventDefault()
    form.post(p.navigation.set_grants, { headers: headers(p), preserveScroll:true, onSuccess: (page) => { if (page.props.notice === 'grants_saved') close() } })
  }}>
    <GrantFields prefix={'grant-'+account.id} value={form.data} change={(g) => form.setData({...form.data,...g})} t={t} />
    <div className="flex flex-wrap gap-2"><button className={primary} disabled={form.processing}>{t('save')}</button><button className={secondary} type="button" onClick={close}>{t('close')}</button></div>
  </form>
}
function AccountList({ p, t }: { p: Props; t: Translate }) {
  const [editing,setEditing] = useState<string|null>(null)
  return <section className={panel}>
    <h2 className="mb-4 text-lg font-semibold">{t('accounts')}</h2>
    {!p.accounts?.length ? <p className="text-slate-500">{t('no_accounts')}</p> : <div className="divide-y divide-slate-200">
      {p.accounts.map((account) => <div className="py-3" key={account.id}>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0"><p className="font-medium"><bdi className="whitespace-pre-wrap break-all">{account.login || t('unlinked')}</bdi></p><p className="text-sm text-slate-500">{t(account.kind)} · {t('account_id')} <bdi>{account.id}</bdi></p></div>
          <div className="text-sm text-slate-700"><p>{t(account.enabled ? 'active':'disabled')}{!account.credential_enabled && ' · '+t('credential_disabled')}</p><GrantSummary grants={account.grants} t={t} /></div>
          <button type="button" className={secondary+' text-sm'} onClick={() => setEditing(editing===account.id?null:account.id)} aria-expanded={editing===account.id}>{t('edit_grants')}</button>
        </div>
        {editing===account.id && <AccountEditor p={p} t={t} account={account} close={()=>setEditing(null)}/>}
      </div>)}
    </div>}
  </section>
}
function CreateAccount({ p,t,shared=false }: { p:Props;t:Translate;shared?:boolean }) {
  const form = useForm({creation_id: shared ? p.shared_creation_id || '' : p.creation_id || '', login:'', password:'', password_confirmation:'', ...member})
  const prefix = shared?'shared-create':'local-create'
  function submit(e:FormEvent) {
    e.preventDefault()
    form.post(shared?p.navigation.create_shared:p.navigation.create_local, {
      headers:headers(p),preserveScroll:true,
      onSuccess:(page)=>{
        if (page.props.notice === 'created' || page.props.notice === 'retained') {
          const id=page.props[shared?'shared_creation_id':'creation_id']
          if(typeof id==='string') form.setData({creation_id:id,login:'',password:'',password_confirmation:'',...member})
        }
      },
      onFinish:()=>form.reset('password','password_confirmation'),
    })
  }
  return <section className={panel+' space-y-4'}>
    <h2 className="text-lg font-semibold">{t(shared?'create_shared_identity':'create_account')}</h2>
    {shared&&<p className="text-sm text-slate-600">{t('shared_identity_help')}</p>}
    <form className="space-y-4" onSubmit={submit}>
      <Field id={prefix+'-login'} label={t('username')}><input className={inputClass} dir="auto" autoComplete="off" id={prefix+'-login'} required value={form.data.login} onChange={(e)=>form.setData('login',e.target.value)}/></Field>
      <PasswordField id={prefix+'-password'} label={t('password')} value={form.data.password} change={(s)=>form.setData('password',s)} t={t} autoComplete="new-password"/>
      <p className="text-xs text-slate-600">{t('password_requirements')}</p>
      <PasswordField id={prefix+'-confirm'} label={t('confirm_password')} value={form.data.password_confirmation} change={(s)=>form.setData('password_confirmation',s)} t={t} autoComplete="new-password"/>
      {!shared&&<GrantFields prefix={prefix} value={form.data} change={(g)=>form.setData({...form.data,...g})} t={t}/>}
      <button className={primary} disabled={form.processing}>{t(shared?'create_shared_identity':'create_account')}</button>
    </form>
  </section>
}
function LinkIdentity({ p,t }: { p:Props;t:Translate }) {
  const identities=(p.shared_identities||[]).filter((i)=>i.enabled)
  const form=useForm({creation_id:p.link_creation_id||'',shared_id:'',...member})
  return <section className={panel+' space-y-4'}>
    <h2 className="text-lg font-semibold">{t('link_shared_identity')}</h2>
    {!identities.length?<p className="text-sm text-slate-600">{t('no_identities')}</p>:<form className="space-y-4" onSubmit={(event)=>{
      event.preventDefault()
      form.post(p.navigation.create_linked,{headers:headers(p),preserveScroll:true,onSuccess:(page)=>{
        if((page.props.notice==='created'||page.props.notice==='retained')&&typeof page.props.link_creation_id==='string')form.setData({creation_id:page.props.link_creation_id,shared_id:'',...member})
      }})
    }}>
      <Field id="link-identity" label={t('shared_identities')}><select id="link-identity" className={inputClass} required value={form.data.shared_id} onChange={(e)=>form.setData('shared_id',e.target.value)}><option value="">{t('choose_identity')}</option>{identities.map((i)=><option key={i.id} value={i.id}>{i.login}</option>)}</select></Field>
      <GrantFields prefix="link-grants" value={form.data} change={(g)=>form.setData({...form.data,...g})} t={t}/>
      <button className={primary} disabled={form.processing}>{t('link_shared_identity')}</button>
    </form>}
  </section>
}
function Accounts({p,t}:{p:Props;t:Translate}) {
  return <div className="space-y-5">
    <AccountList p={p} t={t}/>
    <div className="grid gap-5 xl:grid-cols-2"><CreateAccount p={p} t={t}/>{p.scope==='control'&&p.target_kind==='site'&&<LinkIdentity p={p} t={t}/>}</div>
    {p.scope==='control'&&<CreateAccount p={p} t={t} shared/>}
  </div>
}
function Settings({p,t}:{p:Props;t:Translate}) {
  const policy=p.policy!
  const site=p.target_kind==='site'
  const form=useForm({minutes:String(policy.effective_minutes),inherit:site&&policy.override_minutes===null})
  useEffect(()=>{form.setData({minutes:String(policy.effective_minutes),inherit:site&&policy.override_minutes===null})},[policy.effective_minutes,policy.override_minutes,site])
  return <section className={panel+' max-w-xl space-y-5'}>
    <h2 className="text-lg font-semibold">{t('settings')}</h2>
    <dl className="grid gap-2 rounded-lg bg-slate-50 p-4 text-sm"><div className="flex flex-wrap justify-between gap-2"><dt>{t('effective_idle')}</dt><dd className="font-medium">{new Intl.NumberFormat(p.locale).format(policy.effective_minutes)}</dd></div>{site&&<div className="flex flex-wrap justify-between gap-2"><dt>{t('default_idle')}</dt><dd>{new Intl.NumberFormat(p.locale).format(policy.default_minutes)}</dd></div>}</dl>
    <p className="text-sm text-slate-600">{t('settings_help')}</p>
    <form className="space-y-4" onSubmit={(e)=>{
      e.preventDefault()
      form.transform((data)=>({inherit:data.inherit,minutes:data.inherit?null:Number(data.minutes)}))
      form.post(p.navigation.save_settings,{headers:headers(p),preserveScroll:true})
    }}>
      <label className="flex items-center gap-2"><input type="checkbox" className="size-4 accent-slate-800" checked={form.data.inherit} onChange={(e)=>form.setData('inherit',e.target.checked)}/>{t(site?'inherit':'restore_default')}</label>
      {!form.data.inherit&&<Field id="session-minutes" label={t('session_idle')}><input className={inputClass} id="session-minutes" type="number" inputMode="numeric" min={1} step={1} required value={form.data.minutes} onChange={(e)=>form.setData('minutes',e.target.value)}/></Field>}
      <button className={primary} disabled={form.processing}>{t('save')}</button>
    </form>
  </section>
}
function Sites({p,t}:{p:Props;t:Translate}) {
  return <section className={panel}>
    <h2 className="text-lg font-semibold">{t('sites')}</h2><p className="mt-1 text-sm text-slate-600">{t('choose_site')}</p>
    {!p.sites?.length?<p className="mt-4 text-sm">{t('no_sites')}</p>:<div className="mt-4 divide-y divide-slate-200">{p.sites.map((site)=><div className="flex flex-wrap items-center justify-between gap-4 py-4" key={site.id}>
      <div className="min-w-0 space-y-1"><p className="break-all font-medium"><bdi>{site.public_address}</bdi></p><p className="break-all text-sm text-slate-600"><bdi>{site.management_address}</bdi></p><p className="text-sm text-slate-500">{t(site.enabled?'active':'disabled')}</p></div>
      {site.enabled&&<Link className={secondary} href={site.manage_url}>{t('manage')}</Link>}
    </div>)}</div>}
  </section>
}
function Shell({p,t}:{p:Props;t:Translate}) {
  const actor=p.actor!
  const target=p.selected_address||p.address
  const admin=actor.grants.administrator
  const control=p.scope==='control'
  const logout=useForm({})
  const homeScreen=control&&admin?'sites':'overview'
  const items=[{name:homeScreen,href:p.navigation.home},...(admin?[{name:'accounts',href:p.navigation.accounts},{name:'settings',href:p.navigation.settings}]:[])]
  return <div className="min-h-dvh">
    <header className="border-b border-slate-200 bg-white px-4 py-4 sm:px-6">
      <div className="mx-auto flex max-w-screen-2xl flex-wrap items-center justify-between gap-4">
        <Link href={p.navigation.home} className="text-xl font-semibold">AChrix</Link>
        <div className="flex flex-wrap items-center gap-4"><LanguageSelect p={p} t={t}/><bdi className="whitespace-pre-wrap break-all text-sm font-medium">{actor.login}</bdi><form onSubmit={(e)=>{e.preventDefault();logout.post(p.navigation.sign_out,{headers:headers(p)})}}><button className={secondary+' text-sm'} disabled={logout.processing}>{t('sign_out')}</button></form></div>
      </div>
    </header>
    <div className="mx-auto grid max-w-screen-2xl gap-5 p-4 sm:p-6 md:grid-cols-[minmax(12rem,16rem)_minmax(0,1fr)]">
      <aside className="space-y-4"><div className={panel+' p-4'}><p className="text-xs font-medium text-slate-500">{t(control&&!p.selected_address?'control':'current_site')}</p><p className="mt-2 break-all text-sm font-medium" dir="ltr">{target}</p></div>
        <nav aria-label={t('management')} className="flex flex-wrap gap-1 md:flex-col">
          {items.map((item)=><Link key={item.name} href={item.href} aria-current={p.screen===item.name?'page':undefined} className={'rounded-lg px-3 py-2.5 text-sm font-medium '+(p.screen===item.name?'bg-slate-800 text-white':'text-slate-700 hover:bg-slate-200')}>{t(item.name)}</Link>)}
        </nav>
      </aside>
      <main className="min-w-0 space-y-5">
        {p.selected_address&&<Link className="inline-flex text-sm font-medium text-slate-700 underline underline-offset-4" href={p.navigation.home}>{t('back_to_sites')}</Link>}
        <header><h1 className="text-2xl font-semibold tracking-tight">{t(p.screen)}</h1><p className="mt-1 break-all text-sm text-slate-500"><bdi>{target}</bdi></p></header>
        <Feedback p={p} t={t}/>
        {p.screen==='overview'&&<section className={panel+' space-y-2'}><p className="text-sm text-slate-600">{t('signed_in_as')}</p><p className="text-xl font-semibold"><bdi className="whitespace-pre-wrap break-all">{actor.login}</bdi></p><GrantSummary grants={actor.grants} t={t}/></section>}
        {p.screen==='sites'&&<Sites p={p} t={t}/>}
        {p.screen==='accounts'&&<Accounts key={target} p={p} t={t}/>}
        {p.screen==='settings'&&p.policy&&<Settings key={target} p={p} t={t}/>}
      </main>
    </div>
  </div>
}
export default function Management(p:Props) {
  const t:Translate=(key)=>p.messages[key]??key
  useEffect(()=>{document.documentElement.lang=p.locale;document.documentElement.dir=p.direction},[p.locale,p.direction])
  return p.screen==='login'||!p.actor?<Login p={p} t={t}/>:<Shell p={p} t={t}/>
}
