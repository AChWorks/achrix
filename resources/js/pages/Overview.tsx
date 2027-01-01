// SPDX-License-Identifier: MPL-2.0
import {type ContentKind as Kind, contentKinds, contentOrder} from '../components/content-kinds'
import {Link} from '@inertiajs/react'
import {FileText, Globe, Clock, Plus, RefreshCw, Palette, ChevronRight, Activity, Pencil} from 'lucide-react'
import type {Translate} from '../language'
import {ScheduledRevision,type PostStatus} from '../components/schedule-status'
import {address,type Workspace} from '../workspace'
import {Updated,PageActions,ContentStatuses, Empty, Section, Status, primary, secondary, type Tone} from '../components/admin'


type Count = {kind:Kind;total:number;active:number}
type Row = {id:string;kind:Kind;title:string;route:string;modified_at:string;head_revision:string;active_revision:string|null;intended_revision:string|null}
type Pending = {content_id:string;kind:Kind;active_revision:string|null;intended_revision:string|null;active_route:string|null;proposed_route:string|null;title:string|null}
type Publication = {status:'confirmed'|'unpublished'|'unknown'|'recovery'|'not_configured';pending_count:number;pending:Pending[];theme_pending:boolean;settings_pending:boolean;renderer_pending:boolean;origin_pending:boolean;active_builtin:boolean;proposed_builtin:boolean;active_theme_name:string|null;proposed_theme_name:string}
export type OverviewView = {content?:{counts:Count[];recent:Row[]}|null;publication?:Publication|null}

function href(ctx:Workspace,view:string,extra:Record<string,string>={}) {
  return address(ctx,{view,...extra})
}

export default function Overview({ctx,value,schedules,locale,t}:{ctx:Workspace;value:OverviewView;schedules?:Record<string,PostStatus>;locale:string;t:Translate}) {
  const format=new Intl.NumberFormat(locale)
  const n=(v:number)=>format.format(v)
  const counts=contentOrder.map(kind=>value.content?.counts.find(item=>item.kind===kind)||{kind,total:0,active:0})
  const total=counts.reduce((sum,item)=>sum+item.total,0)
  const active=counts.reduce((sum,item)=>sum+item.active,0)
  const max=Math.max(1,...counts.map(item=>item.total))
  const pub=value.publication
  const limited=!!value.content&&!ctx.can_edit&&!ctx.can_publish
  const recovery=pub?.status==='recovery'||pub?.status==='unknown'
  const recorded=pub?.status!=='confirmed'&&pub?.status!=='unpublished'
  const statusTone:Tone=pub?.status==='confirmed'?'success':pub?.status==='unpublished'?'neutral':'warning'
  const first=pub?.status==='unpublished'||pub?.status==='not_configured'
  const dependencies=pub?([['theme',pub.theme_pending],['settings',pub.settings_pending],['renderer',!first&&pub.renderer_pending],['origin',!first&&pub.origin_pending]] as const).filter(([,pending])=>pending):[]
  return <div className="space-y-5">
    <PageActions>
      {ctx.can_edit&&<div className="flex flex-wrap gap-2"><Link className={primary} href={href(ctx,'posts',{new:'1'})}><Plus size={17} aria-hidden="true"/>{t('overview_new_post')}</Link><Link className={secondary} href={href(ctx,'pages',{new:'1'})}><Plus size={17} aria-hidden="true"/>{t('overview_new_page')}</Link></div>}
    </PageActions>
    {limited&&<p className="admin-notice">{t('overview_read_only')}</p>}
    {recovery&&<p role="status" className="admin-notice admin-notice-warning">{t('publication_uncertain')}</p>}
    {pub?.status==='unpublished'&&<div className="admin-notice admin-notice-info">{t('first_publication_help')} <Link className="admin-text-link" href={href(ctx,'publication')}>{t('review_publication')}</Link></div>}
    {value.content===null&&<p role="status" className="admin-notice admin-notice-warning">{t('overview_inventory_unavailable')} <Link className="admin-text-link" href={href(ctx,'overview')}><RefreshCw size={14} aria-hidden="true" className="inline"/> {t('overview_refresh')}</Link></p>}
    {value.content===undefined&&<p className="admin-notice">{t(ctx.can_edit?'draft_only_help':'overview_limited')}</p>}
    {!limited&&(value.content||pub)&&<div className="admin-metrics">
      {value.content&&<>
        <section className="admin-card admin-card-pad admin-metric-major">
          <h2><Globe size={19} aria-hidden="true"/>{t(recorded?'overview_recorded_content':'overview_active_content')}</h2>
          <p className="admin-metric-value">{n(active)}</p>
          <p className="admin-muted">{t(recorded?'overview_recorded_generation':'overview_active_help')}</p>
        </section>
        <section className="admin-card admin-card-pad admin-metric">
          <h2><FileText size={19} aria-hidden="true"/>{t('overview_saved_content')}</h2>
          <p className="admin-metric-value">{n(total)}</p>
          <p className="admin-muted">{t('overview_saved_help')}</p>
        </section>
      </>}
      {pub&&<section className="admin-card admin-card-pad admin-metric">
        <h2><Clock size={19} aria-hidden="true"/>{t('pending_changes')}</h2>
        <p className="admin-metric-value">{!pub.pending_count&&dependencies.length?t('overview_pending_update'):n(pub.pending_count)}</p>
        <p className="admin-muted">{t(!pub.pending_count&&dependencies.length?'overview_dependency_changes':'overview_pending_help')}</p>
      </section>}
    </div>}
    <div className={value.publication!==undefined&&value.content?'admin-overview-grid':'space-y-5'}>
      {value.content&&<div className="min-w-0 space-y-5">
        {!limited&&<Section title={t('overview_content_breakdown')}>
          {!total?<Empty><strong>{t('no_content')}</strong>{t('overview_chart_empty')}{ctx.can_edit&&<Link className={primary} href={href(ctx,'posts',{new:'1'})}><Plus size={16} aria-hidden="true"/>{t('overview_new_post')}<span className="sr-only"> · {t('editor_first_post')}</span></Link>}</Empty>:<div className="admin-card-pad space-y-5">
            {counts.map(({kind,total,active})=><div className="admin-chart-row" key={kind}>
              <span className="font-medium">{t(contentKinds[kind].view)}</span>
              <div className="admin-bar" role="img" aria-label={t('overview_count_fraction',{active,total})}><span className="admin-bar-live" style={{width:100*active/max+'%'}}/><span className="admin-bar-saved" style={{width:100*(total-active)/max+'%'}}/></div>
              <span className="text-sm font-semibold tabular-nums">{n(total)}</span>
            </div>)}
            <div className="flex flex-wrap gap-x-4 gap-y-2 text-xs admin-muted"><span><i className="admin-legend admin-bar-live"/>{t(recorded?'overview_recorded_content':'published')}</span><span><i className="admin-legend admin-bar-saved"/>{t('overview_not_active')}</span></div>
          </div>}
        </Section>}
        <Section title={t('overview_recent')} action={<Link className="admin-text-link inline-flex items-center gap-1 text-sm" aria-label={t('overview_all_posts')} href={href(ctx,'posts')}>{t('posts')}<ChevronRight className="rtl:rotate-180" size={15} aria-hidden="true"/></Link>}>
          {value.content.recent.length===0?<Empty><strong>{t('no_content')}</strong>{t('overview_recent_empty')}</Empty>:<div className="admin-table-wrap"><table className="admin-table admin-recent-table">
            <thead><tr><th scope="col">{t('title')}</th><th scope="col">{t('status')}</th><th scope="col">{t('overview_modified')}</th></tr></thead>
            <tbody>{value.content.recent.map(row=><tr key={row.id}>
              <td><Link className="admin-row-link font-semibold" href={href(ctx,contentKinds[row.kind].view,{content:row.id})}><bdi>{row.title}</bdi></Link></td>
              <td><ContentStatuses value={row} t={t}/><ScheduledRevision item={schedules?.[row.id]} head={row.head_revision} t={t}/></td>
              <td className="admin-muted"><Updated value={row.modified_at} locale={locale}/></td>
            </tr>)}</tbody>
          </table></div>}
        </Section>
      </div>}
      {value.publication!==undefined&&<div className="min-w-0 space-y-5">
        <Section title={t('overview_site_status')}>
          <div className="admin-card-pad space-y-3">
            {pub===null?<p role="status">{t('overview_publication_unavailable')}</p>:pub&&<ul className="admin-item-list">
              <li className="flex items-center gap-3">
                <Globe aria-hidden="true" size={19} className="shrink-0"/>
                <div className="min-w-0 flex-1"><strong>{t('publication_status')}</strong><p className="admin-muted text-xs">{t('overview_publication_'+pub.status)}</p></div>
                <Status tone={statusTone}>{t(pub.status==='confirmed'?'published':pub.status==='unpublished'?'not_published':'operations_unknown')}</Status>
              </li>
              <li className="flex items-center gap-3"><Activity size={19} aria-hidden="true"/><div><strong>{t('operations_management')}</strong><p className="admin-muted text-xs">{t('operations_responding')}</p></div></li>
              <li className="flex items-center gap-3"><Palette size={19} aria-hidden="true"/><div className="min-w-0 flex-1"><strong>{t(pub.status==='confirmed'?'overview_active_theme':'overview_recorded_theme')}</strong>
                <p className="admin-muted text-xs"><bdi>{pub.active_builtin?t('theme_builtin'):pub.active_theme_name||t('not_published')}</bdi></p>
                {pub.theme_pending&&<p>{t('overview_selected_theme')} <bdi>{pub.proposed_builtin?t('theme_builtin'):pub.proposed_theme_name}</bdi></p>}
              </div>{ctx.can_theme&&<Link className="admin-text-link" href={href(ctx,'themes')}>{t('manage')}</Link>}</li>
            </ul>}
            {ctx.can_publish&&<Link href={href(ctx,'operations')} className="admin-text-link inline-flex items-center text-sm">{t('details')}<ChevronRight size={16} className="rtl:rotate-180" aria-hidden="true"/></Link>}
          </div>
        </Section>
        <Section title={t('pending_changes')}>
          <div className="admin-card-pad space-y-3">
            {pub&&<>
              {pub.pending_count>0?<ul className="admin-item-list">{pub.pending.map(item=>{
                const Icon=!item.intended_revision?Clock:item.active_revision?Pencil:contentKinds[item.kind].icon
                return <li className="flex flex-wrap items-center gap-2" key={item.content_id}>
                  <Icon aria-hidden="true" size={17}/><Link className="min-w-0 flex-1 font-semibold" href={href(ctx,'publication')}><bdi>{item.title||item.active_route||t('withdraw_pending')}</bdi></Link>
                  <Status tone="warning">{t(!item.intended_revision?'withdraw_pending':item.active_revision?'overview_pending_update':'publication_pending')}</Status>
                </li>
              })}</ul>:dependencies.length?null:<p className="admin-muted text-sm">{t('overview_no_pending')}</p>}
              {dependencies.length>0&&<div className="space-y-2"><h3 className="text-sm font-semibold">{t('overview_dependency_changes')}</h3>{dependencies.map(([name])=><div key={name}><Status tone="warning">{t('overview_dependency_'+name)}</Status></div>)}</div>}
            </>}
            <Link className="admin-text-link inline-flex items-center text-sm" href={href(ctx,'publication')}>{t('overview_review_pending')}<ChevronRight size={16} className="rtl:rotate-180" aria-hidden="true"/></Link>
          </div>
        </Section>
      </div>}
    </div>
  </div>
}
