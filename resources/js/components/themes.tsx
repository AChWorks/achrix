// SPDX-License-Identifier: MPL-2.0
import {ArrowRight,Plus,Layers,Palette,RefreshCw} from 'lucide-react'
import {PageActions,Empty,Status,primary,secondary,panel} from './admin'
import {formattedDate} from './content-state'
import type {Translate} from '../language'

export const slots=['head.html','header.html','body.html','footer.html','site.css','site.js'] as const
export type Slot=typeof slots[number]
export type Asset={kind:string;digest:string;byte_count:number}
export const layouts=['home','post','page','archive','category','tag','404'] as const
export type Layout=typeof layouts[number]
export type Sources=Record<Slot,string>&{layouts:Partial<Record<Layout,string>>;parts:Record<string,string>}
export type Source={name:string;description:string;sources:Sources;assets:Record<string,Asset>;settings:Record<string,string|boolean|number|{source:string;[key:string]:unknown}>;external_resources:Record<string,string[]>}
export type Revision={id:string;theme_id:string;parent_revision:string|null;actor_key:string;source:Source;digest:string;created_at:string}
export type Summary={theme_id:string;head_revision:string;name:string;created_at:string}
export type History={id:string;parent_revision:string|null;name:string;actor_key:string;created_at:string}
export type Page<T>={items:T[];next:string|null}
export type ThemeView={
  settings_json:string;
  themes:Page<Summary>;head_revision:string|null;revision:Revision|null;builtin:Source|null;history:Page<History>;preview_address:string|null;
  active_generation:string|null;active_revision:string|null;active_theme_id:string|null;active_theme_name:string|null;
  intended_revision:string|null;intended_theme_id:string|null;intended_theme_name:string;
}

// Display recorded publication identity, not a serving-health conclusion.
// A built-in revision is null, so an actual generation is a separate fact.
export function ThemeRevisionStatuses({view,theme,revision,t,head=false,observed=true}:{view:ThemeView;theme:string|null;revision:string|null;t:Translate;head?:boolean;observed?:boolean}){
  if(!observed)return null
  const active=view.active_generation!==null&&view.active_theme_id===theme
  const selected=view.intended_theme_id===theme
  return <span className="inline-flex flex-wrap items-center gap-1.5">
    {active&&view.active_revision===revision&&<Status>{t('theme_recorded_revision')}</Status>}
    {active&&head&&view.active_revision!==revision&&<Status>{t('theme_recorded_older')}</Status>}
    {selected&&view.intended_revision===revision&&(view.active_generation===null||view.active_revision!==revision)&&<Status tone="warning">{t('theme_selected_revision')}</Status>}
    {selected&&head&&view.intended_revision!==revision&&<Status tone="warning">{t('theme_selected_older')}</Status>}
  </span>
}

export function ThemeLibrary({view,t,locale,busy,observed,open,copy,importBundle,refresh,more}:{
  view:ThemeView;t:Translate;locale:string;busy:boolean;observed:boolean;
  open:(theme:string|null,revision?:string|null)=>void;copy:(theme?:string|null,revision?:string|null)=>void;importBundle:()=>void;refresh:()=>void;more:()=>void;
}){
  return <>
    <h2 tabIndex={-1} className="sr-only">{t('theme_library')}</h2>
    <PageActions>
          <button type="button" className={secondary} disabled={busy} onClick={importBundle}><Plus size={16} aria-hidden="true"/>{t('theme_import_title')}</button>
          <button type="button" className={primary} disabled={busy} onClick={()=>copy()}><Plus size={16} aria-hidden="true"/>{t('theme_create_builtin_copy')}<span className="sr-only"> · {t('theme_builtin')}</span></button>
    </PageActions>
    <div className="admin-overview-grid admin-theme-library">
      <div className="min-w-0 space-y-4">
      <section className="admin-card" aria-label={t('theme_active')}>
        <header className="admin-card-head"><h2>{t('theme_active')}</h2></header>
        <div className="admin-card-pad space-y-3">
        {observed&&view.active_generation&&<div aria-hidden="true" className="admin-theme-visual rounded-lg bg-slate-100 p-6">
          <div className="mx-auto max-w-xs rounded bg-white p-5 shadow-sm">
            <strong dir="auto" className="block truncate">{view.active_theme_name||t('theme_builtin')}</strong>
            <hr className="my-3 border-slate-200"/><div className="h-2 rounded bg-slate-200"/><div className="mt-2 h-2 w-3/5 rounded bg-slate-200"/>
          </div>
        </div>}
        {observed?(view.active_generation?<div className="space-y-2">
          <p className="break-words text-lg font-semibold" dir="auto">{view.active_revision===null?t('theme_builtin'):view.active_theme_name}</p>
          <Status>{t('theme_recorded_revision')}</Status>
          <p className="admin-muted text-sm">{t('theme_recorded_help')}</p>
          <div className="admin-actions"><button type="button" className={secondary} disabled={busy} onClick={()=>open(view.active_theme_id,view.active_revision)}>{t(view.active_revision===null?'theme_open_builtin':'theme_open_recorded')}<ArrowRight size={16} aria-hidden="true" className="rtl:rotate-180"/></button>
            <button type="button" className={primary} disabled={busy} onClick={()=>copy(view.active_theme_id,view.active_revision)}><Plus size={16} aria-hidden="true"/>{t('theme_create_copy')}<span className="sr-only"> · {t('theme_active')}</span></button></div>
        </div>:<p className="admin-muted text-sm">{t('theme_no_generation')}</p>):<p className="admin-muted text-sm">{t('editor_observation_unknown')}</p>}
        </div>
      </section>
      <section className={panel+' space-y-3'} aria-label={t('theme_selected')}>
        <div className="flex items-start gap-3">
          <span className="admin-icon-tile"><Layers size={20} aria-hidden="true"/></span>
          <div className="min-w-0 space-y-1"><h2 className="font-semibold">{t('theme_selected')}</h2><p className="admin-muted text-sm">{t('theme_selection_help')}</p></div>
        </div>
        {observed?<div className="space-y-2">
          <p className="break-words text-lg font-semibold" dir="auto">{view.intended_revision===null?t('theme_builtin'):view.intended_theme_name}</p>
          <Status tone={view.active_generation&&view.active_revision===view.intended_revision?'neutral':'warning'}>{t(view.active_generation&&view.active_revision===view.intended_revision?'theme_selection_matches':'theme_selected_revision')}</Status>
          <div><button type="button" className={secondary} disabled={busy} onClick={()=>open(view.intended_theme_id,view.intended_revision)}>{t(view.intended_revision===null?'theme_open_builtin':'theme_open_selected')}<ArrowRight size={16} aria-hidden="true" className="rtl:rotate-180"/></button></div>
        </div>:<p className="admin-muted text-sm">{t('editor_observation_unknown')}</p>}
      </section>
    </div>
    <section className="admin-card">
      <header className="admin-card-head"><h2>{t('themes')}</h2><button type="button" className="admin-button admin-ghost" disabled={busy} onClick={refresh}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button></header>
      <ul className="divide-y divide-slate-200">
        <li className="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
          <div className="flex min-w-0 flex-1 items-start gap-3"><span className="admin-icon-tile"><Palette size={18} aria-hidden="true"/></span><div className="min-w-0 space-y-1"><p className="font-medium">{t('theme_builtin')}</p><ThemeRevisionStatuses view={view} theme={null} revision={null} t={t} observed={observed}/></div></div>
          <button type="button" className="admin-button admin-ghost" aria-label={t('theme_open_theme')+': '+t('theme_builtin')} disabled={busy} onClick={()=>open(null)}>{t('theme_open_theme')}</button>
        </li>
        {view.themes.items.map(item=><li key={item.theme_id} className="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
          <div className="flex min-w-0 flex-1 items-start gap-3"><span className="admin-icon-tile"><Palette size={18} aria-hidden="true"/></span><div className="min-w-0 space-y-1"><p className="break-words font-medium" dir="auto">{item.name}</p><p className="admin-muted text-xs"><bdi>{t('theme_created_at')}: {formattedDate(item.created_at,locale)}</bdi></p><div className="flex flex-wrap gap-1.5"><Status>{t('saved_revision')}</Status><ThemeRevisionStatuses view={view} theme={item.theme_id} revision={item.head_revision} t={t} head observed={observed}/></div></div></div>
          <button type="button" className="admin-button admin-ghost" aria-label={t('theme_open_theme')+': '+item.name} disabled={busy} onClick={()=>open(item.theme_id,item.head_revision)}>{t('theme_open_theme')}<ArrowRight size={16} aria-hidden="true" className="shrink-0 rtl:rotate-180"/></button>
        </li>)}
      </ul>
      {view.themes.items.length===0&&observed&&<Empty>{t('theme_no_custom')}</Empty>}
      {view.themes.next&&<div className="p-4"><button type="button" className={secondary} disabled={busy} onClick={more}>{t('next_page')}</button></div>}
    </section>
    </div>
  </>
}
