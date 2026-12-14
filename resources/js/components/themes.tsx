// SPDX-License-Identifier: MPL-2.0
import {ArrowRight,FilePlus,Layers,Palette,RefreshCw,Upload} from 'lucide-react'
import {Empty,Status,primary,secondary,panel} from './admin'
import {formattedDate} from './content-state'
import type {Translate} from '../language'

export const slots=['head.html','header.html','body.html','footer.html','site.css','site.js'] as const
export type Slot=typeof slots[number]
export type Asset={kind:string;digest:string;byte_count:number}
export type Source={name:string;description:string;sources:Record<Slot,string>;assets:Record<string,Asset>;settings:Record<string,string|boolean|number>;external_resources:Record<string,string[]>}
export type Revision={id:string;theme_id:string;parent_revision:string|null;actor_key:string;source:Source;digest:string;created_at:string}
export type Summary={theme_id:string;head_revision:string;name:string;created_at:string}
export type History={id:string;parent_revision:string|null;name:string;actor_key:string;created_at:string}
export type Page<T>={items:T[];next:string|null}
export type ThemeView={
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
  open:(theme:string|null,revision?:string|null)=>void;copy:()=>void;importBundle:()=>void;refresh:()=>void;more:()=>void;
}){
  return <>
    <section className={panel+' space-y-3'}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 space-y-1"><h2 tabIndex={-1} className="text-xl font-semibold">{t('theme_library')}</h2><p className="admin-muted text-sm">{t('theme_help')}</p></div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className={secondary} disabled={busy} onClick={refresh}><RefreshCw size={16} aria-hidden="true"/>{t('overview_refresh')}</button>
          <button type="button" className={secondary} disabled={busy} onClick={importBundle}><Upload size={16} aria-hidden="true"/>{t('theme_import_title')}</button>
          <button type="button" className={primary} disabled={busy} onClick={copy}><FilePlus size={16} aria-hidden="true"/>{t('theme_create_builtin_copy')}</button>
        </div>
      </div>
    </section>
    <div className="grid gap-3 lg:grid-cols-2">
      <section className={panel+' space-y-3'} aria-label={t('theme_active')}>
        <div className="flex items-start gap-3">
          <span className="admin-icon-tile"><Palette size={20} aria-hidden="true"/></span>
          <div className="min-w-0 space-y-1">
            <h2 className="font-semibold">{t('theme_active')}</h2>
            <p className="admin-muted text-sm">{t('theme_recorded_help')}</p>
          </div>
        </div>
        {observed?(view.active_generation?<div className="space-y-2">
          <p className="break-words text-lg font-semibold" dir="auto">{view.active_revision===null?t('theme_builtin'):view.active_theme_name}</p>
          <Status>{t('theme_recorded_revision')}</Status>
          <div><button type="button" className={secondary} disabled={busy} onClick={()=>open(view.active_theme_id,view.active_revision)}>{t(view.active_revision===null?'theme_open_builtin':'theme_open_recorded')}<ArrowRight size={16} aria-hidden="true" className="rtl:rotate-180"/></button></div>
        </div>:<p className="admin-muted text-sm">{t('theme_no_generation')}</p>):<p className="admin-muted text-sm">{t('editor_observation_unknown')}</p>}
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
      <header className="admin-card-head"><h2>{t('theme_saved_themes')}</h2></header>
      <ul className="divide-y divide-slate-200">
        <li className="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
          <div className="flex min-w-0 flex-1 items-start gap-3"><span className="admin-icon-tile"><Palette size={18} aria-hidden="true"/></span><div className="min-w-0 space-y-1"><p className="font-medium">{t('theme_builtin')}</p><ThemeRevisionStatuses view={view} theme={null} revision={null} t={t} observed={observed}/></div></div>
          <button type="button" className={secondary} aria-label={t('theme_open_theme')+': '+t('theme_builtin')} disabled={busy} onClick={()=>open(null)}>{t('theme_open_theme')}</button>
        </li>
        {view.themes.items.map(item=><li key={item.theme_id} className="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
          <div className="flex min-w-0 flex-1 items-start gap-3"><span className="admin-icon-tile"><Palette size={18} aria-hidden="true"/></span><div className="min-w-0 space-y-1"><p className="break-words font-medium" dir="auto">{item.name}</p><p className="admin-muted text-xs"><bdi>{t('theme_created_at')}: {formattedDate(item.created_at,locale)}</bdi></p><div className="flex flex-wrap gap-1.5"><Status>{t('saved_revision')}</Status><ThemeRevisionStatuses view={view} theme={item.theme_id} revision={item.head_revision} t={t} head observed={observed}/></div></div></div>
          <button type="button" className={secondary} aria-label={t('theme_open_theme')+': '+item.name} disabled={busy} onClick={()=>open(item.theme_id,item.head_revision)}>{t('theme_open_theme')}<ArrowRight size={16} aria-hidden="true" className="shrink-0 rtl:rotate-180"/></button>
        </li>)}
      </ul>
      {view.themes.items.length===0&&observed&&<Empty>{t('theme_no_custom')}</Empty>}
      {view.themes.next&&<div className="p-4"><button type="button" className={secondary} disabled={busy} onClick={more}>{t('next_page')}</button></div>}
    </section>
  </>
}
