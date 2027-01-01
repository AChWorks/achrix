// SPDX-License-Identifier: MPL-2.0
import {formattedDate} from '../components/content-state'
import {Link} from '@inertiajs/react'
import {lazy,Suspense,useState} from 'react'
import {ReviewDialog,inputClass,primary,secondary} from '../components/admin'
import {type ThemeView} from '../components/themes'
import {useLeaveGuard} from '../components/admin-hooks'
import {MenuChecks,type MenuCheck} from '../components/menu-checks'
import {MenuEditor} from '../components/navigation'
import {RoutingFields} from '../components/public-routing'
import {MediaPicker} from '../components/media'
import {appendCursorRows,action,address as link,request,known,failureMessage,type Workspace} from '../workspace'
import {IdentityPreview,SettingsChanges,type PublicSettingsValue as Settings,type PublicSettingsView} from './Editorial'
import type {Translate} from '../language'
import type {Site} from './Sites'

const Diff=lazy(()=>import('./ThemeDiff'))
type Props={address:string;actor:string;target:Site;sites:Site[];locale:string;t:Translate;close:()=>void}
type Proposal={menu_checks:MenuCheck[];site_id:string;source_site_id:string;source_revision_id:string|null;expected_head:string|null;current:Settings;proposed:Settings;source_has_logo:boolean;source_has_favicon:boolean}
type Copy={theme_id:string;revision_id:string;source_site_id:string;source_revision_id:string}
type Save={revision_id:string;expected_head:string|null;settings:Settings}
type Intent={kind:'theme-copy';body:Copy}|{kind:'public-settings-save';body:Save}
type Snapshot={intent:Intent;from:string;sourceId:string;revision:string|null;fields:(keyof Settings)[]}
type Image='logo'|'favicon'

function workspace(p:Props,site:Site):Workspace {
  return {site:site.id,actor_key:p.actor,management_address:p.address,public_address:site.public_address,selected_site:site.id,
    can_read:true,can_edit:true,can_media:true,can_select_media:true,can_publish:true,can_theme:true,can_taxonomy_manage:true,can_taxonomy_publish:true}
}
function retained(key:string):Snapshot|null{
  try{
    const value=JSON.parse(sessionStorage.getItem(key)||'null')
    return typeof value?.sourceId==='string'&&Array.isArray(value.fields)&&typeof value.from==='string'&&typeof value.intent?.body?.revision_id==='string'&&
      ['theme-copy','public-settings-save'].includes(value.intent.kind)?value:null
  }catch{return null}
}

function ThemeChanges({source,current,t}:{source:ThemeView;current:ThemeView;t:Translate}){
  const [expanded,setExpanded]=useState(false)
  const exact=source.revision!
  const live=current.revision?.source??current.builtin!
  function describe(view:ThemeView){
    const item=view.revision?.source??view.builtin!
    const {settings,...values}=item
    return JSON.stringify(values,null,2)+'\n'+view.settings_json
  }
  return <div className="min-w-0 space-y-2 text-sm">
    <p>{t('reuse_live')} · <bdi>{live.name}</bdi> → <bdi>{exact.source.name}</bdi></p>
    <p>{t('theme_assets')} · {Object.keys(exact.source.assets).length}</p>
    <details onToggle={e=>setExpanded(e.currentTarget.open)}><summary className="cursor-pointer">{t('compare_current')}</summary>
      {expanded&&<Suspense fallback={<p>{t('loading_editorial')}</p>}>
        <Diff file="theme.json" left={describe(current)} right={describe(source)} leftLabel={t('reuse_live')} rightLabel={t('site_reuse_source')}/>
      </Suspense>}
    </details>
    <p className="admin-notice admin-notice-warning">{t('reuse_theme_help')}</p>
  </div>
}

const options=['title','description','language','direction','category_prefix','tag_prefix','navigation','discovery','redirects','not_found_title','not_found_message','record_missing'] as const
type Patch=Partial<Settings>
type ChoiceProps={review:Proposal;ctx:Workspace;t:Translate;locale:string;patch:Patch;change:(value:Patch)=>void;save:(body:Save)=>void;conflict:boolean}
function Choices({review,ctx,t,locale,patch,change,save,conflict}:ChoiceProps){
  const [picker,setPicker]=useState<Image>()
  // Unselected fields always follow the latest reviewed destination.
  const draft={...review.current,...patch}
  function revert(key:keyof Settings){
    const next={...patch}
    delete next[key]
    change(next)
  }
  return <>
    <fieldset className="min-w-0 space-y-3">
      <legend className="font-medium">{t('reuse_fields')}</legend>
      <div className="grid gap-3 text-sm sm:grid-cols-2">
        {options.map(key=><label key={key} className="flex items-center gap-2">
          <input type="checkbox" className="accent-[var(--admin-brand)]" checked={Object.hasOwn(patch,key)} onChange={e=>e.target.checked?change({...patch,[key]:review.proposed[key]}):revert(key)}/>
          {t(key==='discovery'?'discovery_settings':'public_'+key)}
        </label>)}
      </div>
      {patch.navigation&&<><p className="admin-muted text-sm">{t('reuse_links')}</p>
        <MenuEditor menus={draft.navigation} t={t} change={navigation=>change({...patch,navigation})}/>
        <MenuChecks checks={review.menu_checks} menus={draft.navigation} t={t}/></>}
      {patch.redirects&&<RoutingFields redirectsOnly draft={draft} t={t} setField={(key,value)=>change({...patch,[key]:value})}/>}
      <p className="admin-muted text-sm">{t('reuse_images')}</p>
      <div className="grid gap-2 sm:grid-cols-2">
        {(['logo','favicon'] as const).map(slot=><div className="min-w-0 space-y-2 text-sm" key={slot}>
          <p>{t('public_'+slot)} · {t((slot==='logo'?review.source_has_logo:review.source_has_favicon)?'reuse_source_image':'none')}</p>
          {draft[slot]&&<IdentityPreview ctx={ctx} image={draft[slot]}/>}
          <button type="button" className={secondary} onClick={()=>setPicker(slot)}>{t('public_choose_'+slot)}</button>
          {patch[slot]&&<button type="button" className={secondary} onClick={()=>revert(slot)}>{t('reuse_undo')}</button>}
        </div>)}
      </div>
    </fieldset>
    {picker&&<MediaPicker ctx={ctx} allowUpload={false} t={t} locale={locale} decorative
      unsent={null} stage={()=>{}} pending={null} retain={()=>{}} close={()=>setPicker(undefined)}
      onSelect={item=>{change({...patch,[picker]:{mediaId:item.media_id,sourceRevision:item.source_id}});setPicker(undefined)}}/>}
    <h3 className="font-medium">{t('reuse_compare')}</h3>
    <SettingsChanges t={t} ctx={ctx} before={review.current} after={draft}/>
    <button type="button" className={primary} disabled={conflict||JSON.stringify(draft)===JSON.stringify(review.current)}
      onClick={()=>save({revision_id:crypto.randomUUID(),expected_head:review.expected_head,settings:draft})}>{t('save_public_settings')}</button>
  </>
}

export default function SiteReuse(p:Props){
  const {target,t,close}=p
  const ctx=workspace(p,target)
  const key=JSON.stringify(['achrix.reuse',p.address,p.actor,target.id])
  const [pending,setPending]=useState(()=>retained(key))
  const [saved,setSaved]=useState<Intent|null>(null)
  const [patch,setPatch]=useState<Patch>({})
  const [conflict,setConflict]=useState<Snapshot>()
  const dirty=!pending&&!saved&&(!!conflict||Object.keys(patch).length>0)
  useLeaveGuard(dirty,t)
  const discard=()=>!dirty||window.confirm(t('discard_unsaved'))
  function dismiss(){if(discard())close()}
  const [sourceId,setSourceId]=useState('')
  const [settings,setSettings]=useState(false)
  const [themes,setThemes]=useState<ThemeView['themes']>()
  const [theme,setTheme]=useState('')
  const [history,setHistory]=useState<PublicSettingsView['history']>()
  const [versions,setVersions]=useState<Pick<PublicSettingsView,'head_revision'|'active_revision'|'intended_revision'>>()
  function describeRevision(id:string){
    return [versions?.head_revision===id&&t('daily_latest'),versions?.active_revision===id&&t('daily_recorded'),
      versions?.intended_revision===id&&versions.active_revision!==id&&t('settings_intended')].filter(Boolean).join(' · ')
  }
  function readVersions({head_revision,active_revision,intended_revision}:Pick<PublicSettingsView,'head_revision'|'active_revision'|'intended_revision'>){
    setVersions({head_revision,active_revision,intended_revision})
  }
  const [revision,setRevision]=useState('')
  const [proposal,setProposal]=useState<Proposal>()
  const [comparison,setComparison]=useState<{source:ThemeView;current:ThemeView}>()
  const [error,setError]=useState('')
  const [busy,setBusy]=useState(false)
  const candidates=p.sites.filter(site=>site.id!==target.id)
  const source=candidates.find(s=>s.id===sourceId)
  function clear(){
    setPatch({});setConflict(undefined);setRevision('');setProposal(undefined);setComparison(undefined);setError('')
  }
  async function run(task:()=>Promise<void>){
    setBusy(true);setError('')
    try{await task()}catch(e){setError(failureMessage(e,'site_reuse_failed'))}
    finally{setBusy(false)}
  }
  async function load(site:Site,useSettings:boolean,id='',after?:string){
    const origin=workspace(p,site)
    if(!after){
      clear();setHistory(undefined);setVersions(undefined);setTheme(id)
      if(!id)setThemes(undefined)
    }
    await run(async()=>{
      if(useSettings){
        const view=await request<PublicSettingsView>(action(origin,'public-settings',{after}),origin)
        readVersions(view)
        setHistory(old=>after&&old?{...view.history,items:appendCursorRows(old.items,view.history.items,row=>row.id)}:view.history)
      }else{
        const view=await request<ThemeView>(action(origin,'theme-view',{theme:id||null,after:id?null:after,history_after:id?after:null}),origin)
        if(id)readVersions(view)
        if(id)setHistory(old=>after&&old?{...view.history,items:appendCursorRows(old.items,view.history.items,row=>row.id)}:view.history)
        else setThemes(old=>after&&old?{...view.themes,items:appendCursorRows(old.items,view.themes.items,row=>row.theme_id)}:view.themes)
      }
    })
  }
  async function compare(source_site_id:string,source_revision_id:string|null){
    const result=await request<Proposal>(action(ctx,'settings-reuse-review'),ctx,{source_site_id,source_revision_id})
    if(result.site_id!==target.id||result.source_site_id!==source_site_id||result.source_revision_id!==source_revision_id)throw new Error('settings_target')
    setProposal(result)
  }
  function refresh(snapshot:Snapshot){
    return run(async()=>{
      await compare(snapshot.sourceId,snapshot.revision)
      setSourceId(snapshot.sourceId);setRevision(snapshot.revision||'');setSettings(true)
      setConflict(undefined)
    })
  }
  function review(site:Site,id:string){
    if(!discard())return
    clear();setRevision(id)
    const origin=workspace(p,site)
    return run(async()=>{
      if(settings){
        await compare(site.id,id||null)
      }else{
        const from=await request<ThemeView>(action(origin,'theme-view',{theme,revision:id}),origin)
        const live=await request<ThemeView>(action(ctx,'theme-view'),ctx)
        const current=live.active_revision&&live.active_theme_id?
          await request<ThemeView>(action(ctx,'theme-view',{theme:live.active_theme_id,revision:live.active_revision}),ctx):live
        if(!from.revision||from.revision.id!==id||from.revision.theme_id!==theme)throw new Error('theme_target')
        setComparison({source:from,current})
      }
    })
  }
  function remember(value:Snapshot|null){
    setPending(value)
    try{if(value)sessionStorage.setItem(key,JSON.stringify(value));else sessionStorage.removeItem(key)}catch{/* Mounted dialog still holds the request. */}
  }
  async function submit(snapshot:Snapshot){
    if(busy)return
    const retrying=!!pending
    const {intent}=snapshot
    setBusy(true);setError('');remember(snapshot)
    try{
      const result=await request<{status:string;revision_id:string;theme_id?:string}>(action(ctx,intent.kind),ctx,intent.body)
      if(result.revision_id!==intent.body.revision_id||(intent.kind==='theme-copy'&&result.theme_id!==intent.body.theme_id))throw new Error('unexpected_receipt')
      if(['head_conflict','operation_conflict'].includes(result.status)){
        remember(null)
        if(intent.kind==='public-settings-save'){
          const original=intent.body.settings
          setPatch(Object.fromEntries(snapshot.fields.map(key=>[key,original[key]])))
          setConflict(snapshot)
        }
        setError('reuse_conflict');return
      }
      if(!['saved','replayed'].includes(result.status))throw new Error('unconfirmed')
      remember(null);setSaved(intent)
    }catch(e){
      // A denied retry says nothing about the original write.
      const rejected=known(e)&&!retrying
      if(rejected)remember(null)
      setError(failureMessage(e,rejected?'site_reuse_failed':'reuse_uncertain'))
    }finally{setBusy(false)}
  }

  function save(intent:Intent){
    if(source)void submit({intent,from:source.public_address,sourceId:source.id,revision:revision||null,fields:Object.keys(patch) as (keyof Settings)[]})
  }
  return <ReviewDialog wide title={t('reuse_site')} close={dismiss} busy={busy}>
    <div className="min-w-0 space-y-4 [overflow-wrap:anywhere]">
      <p className="text-sm">{t('reuse_target')} · <bdi dir="ltr">{target.public_address}</bdi></p>
      {saved?<div className="space-y-3">
        <p role="status" className="admin-notice admin-notice-info">{t('reuse_saved')}</p>
        <Link className={primary} href={link(ctx,saved.kind==='theme-copy'?{view:'themes',theme:saved.body.theme_id,revision:saved.body.revision_id}:{view:'settings',revision:saved.body.revision_id})}>{t('open_revision')}</Link>
      </div>:pending?<div className="space-y-3">
        <p>{t(pending.intent.kind==='theme-copy'?'themes':'public_settings')} · <bdi dir="ltr">{pending.from}</bdi></p>
        <p className="text-xs">{t('saved_revision')} · <bdi>{pending.revision||t('settings_builtin')}</bdi></p>
        {!busy&&<><p className="admin-muted text-sm">{t('reuse_uncertain')}</p>
          <button className={primary} onClick={()=>void submit(pending)}>{t('retry_exact')}</button>
          <button className={secondary} onClick={()=>{remember(null);clear()}}>{t('reuse_discard')}</button></>}
      </div>:null}
      {!saved&&<fieldset hidden={!!pending} disabled={busy||!!pending} className="min-w-0 space-y-4">
        <label className="block text-sm">{t('site_reuse_source')}<select className={inputClass} value={sourceId} dir="ltr" onChange={e=>{
          const site=candidates.find(s=>s.id===e.target.value)
          if(site&&discard()){setSourceId(site.id);void load(site,settings)}
        }}>
          <option value="" disabled>{t('reuse_choose')}</option>
          {candidates.map(site=><option key={site.id} value={site.id}>{site.public_address}</option>)}
        </select></label>
        {source&&<>
          <div className="admin-actions">
            {[false,true].map(value=><button key={String(value)} type="button" aria-pressed={settings===value} className={settings===value?primary:secondary}
              onClick={()=>{if(discard()){setSettings(value);void load(source,value)}}}>{t(value?'public_settings':'themes')}</button>)}
          </div>
          {!settings&&themes&&<>
            {!themes.items.length?<p className="admin-muted">{t('reuse_no_themes')}</p>:<label>{t('theme_name')}<select className={inputClass} value={theme}
              onChange={e=>void load(source,false,e.target.value)}>
                <option value="" disabled>{t('reuse_choose_theme')}</option>
                {themes.items.map((row,i)=><option key={row.theme_id} title={row.theme_id} value={row.theme_id}>{i+1} · {'\u2068'+row.name+'\u2069'}</option>)}
              </select></label>}
            {themes.next&&<button className={secondary} onClick={()=>void load(source,false,'',themes.next!)}>{t('tax_more')}</button>}
          </>}
          {history&&<>
            <label>{t('saved_revision')}<select className={inputClass} value={comparison||proposal?revision:'-'} onChange={e=>void review(source,e.target.value)}>
              <option disabled value="-">{t('select_revision')}</option>
              {settings&&<option value="">{t('settings_builtin')}</option>}
              {history.items.map((item,i)=><option key={item.id} title={item.id} value={item.id}>{[i+1,describeRevision(item.id),formattedDate(item.created_at,p.locale)].filter(Boolean).join(' · ')}</option>)}
            </select></label>
            {(comparison||proposal)&&revision&&history.items.filter(item=>item.id===revision).map(item=>
              <p key={item.id} className="text-sm"><bdi>{formattedDate(item.created_at,p.locale)}</bdi> {describeRevision(item.id)}</p>)}
            {(comparison||proposal)&&revision&&<details className="text-sm admin-muted break-all"><summary>{t('details')}</summary>{!settings&&<p dir="ltr">{theme}</p>}<p dir="ltr">{revision}</p></details>}
            {history.next&&<button className={secondary} onClick={()=>void load(source,settings,theme,history.next!)}>{t('tax_more')}</button>}
          </>}
          {comparison&&<>
            <ThemeChanges {...comparison} t={t}/>
            <button className={primary} onClick={()=>save({kind:'theme-copy',body:{source_site_id:source.id,source_revision_id:revision,theme_id:crypto.randomUUID(),revision_id:crypto.randomUUID()}})}>{t('reuse_theme_copy')}</button>
          </>}
          {proposal&&<Choices review={proposal} patch={patch} change={setPatch} conflict={!!conflict} ctx={ctx} locale={p.locale} t={t} save={body=>save({kind:'public-settings-save',body})}/>}
        </>}
      </fieldset>}
      {conflict&&<button type="button" className={primary} disabled={busy} onClick={()=>void refresh(conflict)}>{t('refresh_review')}</button>}
      {busy&&<p role="status">{t(pending?'saving':'loading_editorial')}</p>}
      {error&&<p role="alert" className="admin-notice admin-notice-warning">{t(error)}</p>}
      <button type="button" className={secondary} disabled={busy} onClick={dismiss}>{t('close')}</button>
    </div>
  </ReviewDialog>
}
