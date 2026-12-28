// SPDX-License-Identifier: MPL-2.0
import {Link} from '@inertiajs/react'
import {FileText, Files, Globe, ListChecks, Plus, RefreshCw, Palette} from 'lucide-react'
import type {Translate} from '../language'
import {address,type Workspace} from '../workspace'
import {PageActions,ContentStatuses, Empty, Section, Status, primary, secondary, type Tone} from '../components/admin'

type Kind = 'post'|'page'
type Count = {kind:Kind;total:number;active:number}
type Row = {id:string;kind:Kind;title:string;route:string;modified_at:string;head_revision:string;active_revision:string|null;intended_revision:string|null}
type Pending = {content_id:string;kind:Kind;active_revision:string|null;intended_revision:string|null;active_route:string|null;proposed_route:string|null;title:string|null}
type Publication = {status:'confirmed'|'unpublished'|'unknown'|'recovery'|'not_configured';pending_count:number;pending:Pending[];theme_pending:boolean;settings_pending:boolean;renderer_pending:boolean;origin_pending:boolean;active_theme_name:string|null;proposed_theme_name:string}
export type OverviewView = {content?:{counts:Count[];recent:Row[]}|null;publication?:Publication|null}

import {formattedDate} from '../components/content-state'

function href(ctx:Workspace,view:string,extra:Record<string,string>={}) {
  return address(ctx,{view,...extra})
}

export default function Overview({ctx,value,locale,t}:{ctx:Workspace;value:OverviewView;locale:string;t:Translate}) {
  const format=new Intl.NumberFormat(locale)
  const n=(v:number)=>format.format(v)
  const counts=(['post','page'] as const).map(kind=>value.content?.counts.find(item=>item.kind===kind)||{kind,total:0,active:0})
  const total=counts.reduce((sum,item)=>sum+item.total,0)
  const active=counts.reduce((sum,item)=>sum+item.active,0)
  const max=Math.max(1,...counts.map(item=>item.total))
  const pub=value.publication
  const statusTone:Tone=pub?.status==='confirmed'?'success':pub?.status==='unpublished'?'neutral':'warning'
  const dependencies=pub?([['theme',pub.theme_pending],['settings',pub.settings_pending],['renderer',pub.renderer_pending],['origin',pub.origin_pending]] as const).filter(([,pending])=>pending):[]
  return <div className="space-y-5">
    <PageActions>
      {ctx.can_edit&&<div className="flex flex-wrap gap-2"><Link className={primary} href={href(ctx,'posts',{new:'1'})}><Plus size={17} aria-hidden="true"/>{t('overview_new_post')}</Link><Link className={secondary} href={href(ctx,'pages',{new:'1'})}><Plus size={17} aria-hidden="true"/>{t('overview_new_page')}</Link></div>}
    </PageActions>
    {pub?.status==='unpublished'&&<div className="admin-notice admin-notice-info">{t('first_publication_help')} <Link className="admin-text-link" href={href(ctx,'publication')}>{t('review_publication')}</Link></div>}
    {value.content===null&&<p role="status" className="admin-notice admin-notice-warning">{t('overview_inventory_unavailable')} <Link className="admin-text-link" href={href(ctx,'overview')}><RefreshCw size={14} aria-hidden="true" className="inline"/> {t('overview_refresh')}</Link></p>}
    {value.content===undefined&&<p className="admin-notice">{t(ctx.can_edit?'draft_only_help':'overview_limited')}</p>}
    {(value.content||pub)&&<div className="admin-metrics">
      {value.content&&<>
        <section className="admin-card admin-card-pad admin-metric-major">
          <h2><Globe size={19} aria-hidden="true"/>{t('overview_active_content')}</h2>
          <p className="admin-metric-value">{n(active)}</p>
          <p className="admin-muted">{t('overview_active_help')}</p>
        </section>
        <section className="admin-card admin-card-pad admin-metric">
          <h2><Files size={19} aria-hidden="true"/>{t('overview_saved_content')}</h2>
          <p className="admin-metric-value">{n(total)}</p>
          <p className="admin-muted">{t('overview_saved_help',{posts:counts[0].total,pages:counts[1].total})}</p>
        </section>
      </>}
      {pub&&<section className="admin-card admin-card-pad admin-metric">
        <h2><ListChecks size={19} aria-hidden="true"/>{t('pending_changes')}</h2>
        <p className="admin-metric-value">{n(pub.pending_count)}</p>
        <Link className="admin-text-link text-sm" href={href(ctx,'publication')}>{t('overview_review_pending')}</Link>
      </section>}
    </div>}
    <div className="admin-overview-grid">
      {value.content&&<div className="min-w-0 space-y-5">
        <Section title={t('overview_content_breakdown')}>
          {!total?<Empty>{t('no_content')}</Empty>:<div className="admin-card-pad space-y-5">
            {counts.map(({kind,total,active})=><div className="admin-chart-row" key={kind}>
              <span className="font-medium">{t(kind==='post'?'posts':'pages')}</span>
              <div dir="ltr" className="admin-bar" aria-hidden="true"><span className="admin-bar-live" style={{width:100*active/max+'%'}}/><span className="admin-bar-saved" style={{width:100*(total-active)/max+'%'}}/></div>
              <span className="text-sm font-semibold tabular-nums">{t('overview_count_fraction',{active,total})}</span>
            </div>)}
            <div className="flex flex-wrap gap-x-4 gap-y-2 text-xs admin-muted"><span><i className="admin-legend admin-bar-live"/>{t('overview_active_content')}</span><span><i className="admin-legend admin-bar-saved"/>{t('overview_not_active')}</span></div>
          </div>}
        </Section>
        <Section title={t('overview_recent')} action={<div className="flex flex-wrap gap-3"><Link className="admin-text-link text-sm" href={href(ctx,'posts')}>{t('overview_all_posts')}</Link><Link className="admin-text-link text-sm" href={href(ctx,'pages')}>{t('overview_all_pages')}</Link></div>}>
          {value.content.recent.length===0?<Empty>{t('no_content')}</Empty>:<div className="admin-table-wrap"><table className="admin-table">
            <thead><tr><th scope="col">{t('title')}</th><th scope="col">{t('status')}</th><th scope="col">{t('overview_modified')}</th></tr></thead>
            <tbody>{value.content.recent.map(row=><tr key={row.id}>
              <td><Link className="admin-text-link break-words font-medium" href={href(ctx,row.kind==='post'?'posts':'pages',{content:row.id})}><bdi>{row.title}</bdi></Link><div className="admin-muted mt-1 text-xs"><FileText size={13} aria-hidden="true" className="inline"/> {t(row.kind==='post'?'posts':'pages')} · <bdi className="break-all" dir="ltr">{row.route}</bdi></div></td>
              <td><ContentStatuses value={row} t={t}/></td>
              <td className="admin-muted"><time dateTime={row.modified_at}>{formattedDate(row.modified_at,locale)}</time></td>
            </tr>)}</tbody>
          </table></div>}
        </Section>
      </div>}
      {value.publication!==undefined&&<div className="min-w-0 space-y-5">
        <Section title={t('publication')} action={<Link className="admin-text-link text-sm" href={href(ctx,'publication')}>{t('review_publication')}</Link>}>
          <div className="admin-card-pad space-y-4">
            {pub===null?<p role="status" className="admin-muted">{t('overview_publication_unavailable')}</p>:pub&&<>
              <a className="admin-text-link block break-all text-sm" href={ctx.public_address} target="_blank" rel="noopener noreferrer"><bdi dir="ltr">{ctx.public_address}</bdi></a>
              <Status tone={statusTone}>{t('overview_publication_'+pub.status)}</Status>
              {pub.status==='recovery'&&<p className="admin-notice admin-notice-warning">{t('publication_uncertain')}</p>}
              {pub.pending_count>0?<ul className="admin-item-list">{pub.pending.map(item=><li key={item.content_id}>
                <div className="min-w-0"><Link className="admin-text-link break-words" href={href(ctx,'publication')}><bdi>{item.title||item.active_route||t('withdraw_pending')}</bdi></Link><p className="admin-muted text-xs">{t(item.intended_revision===null?'withdraw_pending':item.active_revision?'overview_pending_update':'publication_pending')}</p></div>
              </li>)}</ul>:<p className="admin-muted text-sm">{t('overview_no_pending')}</p>}
              {dependencies.length>0&&<div className="space-y-2"><h3 className="text-sm font-semibold">{t('overview_dependency_changes')}</h3>{dependencies.map(([name])=><div key={name}><Status tone="warning">{t('overview_dependency_'+name)}</Status></div>)}</div>}
            </>}
          </div>
        </Section>
        {pub&&<Section title={t('themes')} action={ctx.can_theme?<Link className="admin-text-link text-sm" href={href(ctx,'themes')}>{t('manage')}</Link>:undefined}>
          <div className="admin-card-pad flex items-start gap-3">
            <span className="admin-icon-tile"><Palette size={20} aria-hidden="true"/></span>
            <div className="min-w-0 space-y-1"><p className="font-semibold break-words"><bdi>{pub.active_theme_name||t('not_published')}</bdi></p>
              <p className="admin-muted text-sm">{t(pub.status==='confirmed'?'overview_active_theme':'overview_recorded_theme')}</p>
              {pub.theme_pending&&<p className="text-sm break-words">{t('overview_selected_theme')} <bdi>{pub.proposed_theme_name}</bdi></p>}
            </div>
          </div>
        </Section>}
      </div>}
    </div>
  </div>
}
