// SPDX-License-Identifier: MPL-2.0
import {useEffect,useState} from 'react'
import {Link} from '@inertiajs/react'
import {action,address,request,type Workspace} from '../workspace'
import type {Translate} from '../language'
import type {Review} from '../pages/Editorial'

export function publicationScope(review:Review,t:Translate){
  const first=review.generation_status==='unpublished'
  return [
    review.pending_count>0&&t('daily_content_count',{count:review.pending_count}),
    review.settings_pending&&t('public_settings'),
    review.theme_pending&&t('overview_dependency_theme'),
    first&&t('daily_first'),
    !first&&review.renderer_pending&&t('overview_dependency_renderer'),
    !first&&review.origin_pending&&t('overview_dependency_origin'),
    !!review.prepared_operation&&t('overview_publication_recovery')
  ].filter(Boolean).join(' · ')
}

// The other review is advisory. Never share its preconditions or submit it here.
export function OtherPublication({ctx,t,taxonomy,revision}:{ctx:Workspace;t:Translate;taxonomy:boolean;revision:unknown}){
  const [summary,show]=useState('')
  useEffect(()=>{
    let active=true
    show('')
    const read=taxonomy?
      request<{changes:unknown[]}>(action(ctx,'taxonomy/taxonomy_publish_review'),ctx,{},()=>active)
        .then(v=>v.changes.length?t('daily_term_count',{count:v.changes.length}):t('tax_no_changes')):
      request<Review>(action(ctx,'publication-review'),ctx)
        .then(v=>publicationScope(v,t)||t('overview_no_pending'))
    void read.then(value=>{if(active)show(value)}).catch(()=>{if(active)show(t('daily_other_unavailable'))})
    return ()=>{active=false}
  },[revision,ctx.site,ctx.actor_key,t,taxonomy])
  return <div className="admin-card admin-card-pad space-y-2 text-sm">
    <p>{t('daily_tax_separate')}</p>
    <p className="font-medium">{summary}</p>
    <div className="admin-actions">{(taxonomy?['categories','tags']:['publication']).map(view=>
      <Link key={view} className="admin-text-link" href={address(ctx,{view})}>{t(view)}</Link>)}</div>
  </div>
}
