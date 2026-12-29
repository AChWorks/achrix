// SPDX-License-Identifier: MPL-2.0
import {useEffect,useState} from 'react'
import {Check,Plus} from 'lucide-react'
import {ReviewDialog,inputClass,primary,secondary} from './admin'
import {useAlive,useLeaveGuard} from './admin-hooks'
import {routeInput,suggestSlug} from './content-state'
import {MediaPicker,type PickerUpload,type UploadDraft} from './media'
import {action,known,failureMessage} from '../workspace'
import {Browse,TermName,displaySlug,Results,operation,failure,type Kind,type Context,type Term,type Receipt} from './taxonomy'

type SelectProps=Context&{kind:Kind;selected:string|null;exclude:string[];label:string;empty:string;change:(id:string|null)=>void}
export function TermSelect({selected,exclude,label,empty,change,...p}:SelectProps){
  const [open,setOpen]=useState(false)
  const {ctx,t}=p
  return <div className="space-y-2 text-sm [overflow-wrap:anywhere]">
    <div className="font-medium">{label}</div>
    <div className="admin-actions">
      <button type="button" className={secondary} aria-expanded={open} onClick={()=>setOpen(!open)}>
        {selected?<TermName ctx={ctx} t={t} id={selected}/>:empty}
      </button>
      {selected&&<button type="button" className="admin-text-link" onClick={()=>{change(null);setOpen(false)}}>{t('remove')}</button>}
    </div>
    {open&&<div className="tax-options"><Browse {...p} render={item=>
      <button type="button" className="flex-1 text-start p-1 admin-text-link disabled:opacity-50" disabled={exclude.includes(item.term_id)} onClick={()=>{change(item.term_id);setOpen(false)}}>
        <bdi>{item.name}</bdi> <bdi dir="ltr" className="admin-muted text-xs">/{displaySlug(item.slug)}</bdi>
      </button>}/></div>}
  </div>
}

type FormProps=Context&{kind:Kind;existing?:Term;initialName?:string;close:()=>void;saved:(id:string)=>void}
function slug(name:string){return suggestSlug(name)||name.trim().replace(/\s+/gu,'-')}
export function TermForm({kind,existing,initialName='',close,saved,...p}:FormProps){
  const {t,ctx}=p,alive=useAlive()
  const [initial]=useState(()=>({
    term_id:existing?.term_id??crypto.randomUUID(),expected_head:existing?.head_revision??null,kind,
    name:existing?.name??initialName,slug:existing?displaySlug(existing.slug):slug(initialName),parent_id:existing?.parent_id??null,
    description:existing?.description??'',aliases:existing?.aliases.join('\n')??'',
    noindex:existing?.noindex??(kind==='tag'),seo_title:existing?.seo_title??'',seo_description:existing?.seo_description??'',
    image_id:existing?.image_id??null,image_revision:existing?.image_revision??null
  }))
  const [draft,setDraft]=useState(initial),[manual,setManual]=useState(!!existing)
  const [busy,setBusy]=useState(false),[error,setError]=useState(''),[pending,setPending]=useState<string|null>(null)
  const [picker,setPicker]=useState(false),[upload,retain]=useState<PickerUpload|null>(null),[unsent,stage]=useState<UploadDraft|null>(null)
  const dirty=!!(upload||unsent||pending||JSON.stringify(initial)!==JSON.stringify(draft))
  useLeaveGuard(dirty,t)
  function leave(){if(!busy&&(!dirty||window.confirm(t('discard_unsaved'))))close()}
  function patch(change:Partial<typeof draft>){setDraft(old=>({...old,...change}));setError('')}
  async function save(){
    if(busy)return
    const operation_id=pending??crypto.randomUUID()
    const exact={...draft,operation_id,aliases:draft.aliases.split(/\r?\n/).map(v=>v.trim()).filter(Boolean)}
    setBusy(true);setError('');setPending(operation_id)
    try{
      const receipt=await operation<Receipt>(ctx,'save',exact,()=>alive.current)
      if(receipt.operation_id!==operation_id||receipt.term_id!==draft.term_id||!receipt.revision_id)throw Error('unexpected_receipt')
      if(alive.current)saved(receipt.term_id)
    }catch(e){
      if(!alive.current)return
      if(known(e)&&!pending){setPending(null);setError(failure(e))}
      else setError(failureMessage(e,'save_uncertain'))
    }finally{if(alive.current)setBusy(false)}
  }
  const query=draft.name.trim()
  return <ReviewDialog title={t((existing?'tax_edit_':'tax_add_')+kind)} close={leave} busy={busy}>
    <form className="space-y-4" onSubmit={e=>{e.preventDefault();void save()}}>
      <fieldset disabled={busy||!!pending} className="space-y-4 min-w-0">
        <label>{t('tax_name')}<input id="term-name" className={inputClass} required autoFocus autoComplete="off" dir="auto" value={draft.name}
          onChange={e=>patch({name:e.target.value,...(!manual?{slug:slug(e.target.value)}:{})})}/></label>
        {query&&query!==existing?.name&&<div className="max-h-28 overflow-auto text-xs admin-muted">
          <Results<Term> key={query} ctx={ctx} t={t} op="resolve" input={{kind,search:query}} delay={300} empty={<></>} id={v=>v.term_id}>
            {item=>item.term_id!==draft.term_id&&<p className="py-1">{t('tax_similar')} · <bdi>{item.name}</bdi> <bdi dir="ltr">/{displaySlug(item.slug)}</bdi></p>}
          </Results>
        </div>}
        <label>{t('tax_slug')}<input id="term-slug" className={inputClass} required autoComplete="off" dir="ltr" value={draft.slug}
          onChange={e=>{setManual(true);patch({slug:routeInput(e.target.value)})}}/>
          <span className="admin-muted text-xs">{t('editor_slug_help')}</span></label>
        {kind==='category'&&<TermSelect {...p} kind={kind} selected={draft.parent_id} label={t('tax_parent')} empty={t('tax_root')}
          exclude={[draft.term_id]} change={parent_id=>patch({parent_id})}/>}
        <details className="space-y-3" open={existing?true:undefined}>
          <summary className="cursor-pointer text-sm font-medium">{t('tax_details')}</summary>
          <label>{t('description')}<textarea className={inputClass} dir="auto" rows={3} value={draft.description} onChange={e=>patch({description:e.target.value})}/></label>
          <label>{t('tax_aliases')}<textarea className={inputClass} dir="auto" rows={2} value={draft.aliases} onChange={e=>patch({aliases:e.target.value})}/></label>
          {ctx.can_media&&<div className="space-y-2">
            {draft.image_id&&draft.image_revision&&<img className="max-h-36 max-w-full rounded object-contain" alt=""
              src={action(ctx,'media-image',{media:draft.image_id,source:draft.image_revision})}/>}
            <div className="admin-actions">
              <button type="button" className={secondary} aria-haspopup="dialog" onClick={()=>setPicker(true)}>
                {t(upload||unsent?'media_resume_upload':draft.image_id?'editor_change_featured':'editor_choose_featured')}
              </button>
              {draft.image_id&&<button type="button" className="admin-text-link" onClick={()=>patch({image_id:null,image_revision:null})}>{t('editor_remove_featured')}</button>}
            </div>
          </div>}
          <label>{t('tax_seo_title')}<input className={inputClass} dir="auto" value={draft.seo_title} onChange={e=>patch({seo_title:e.target.value})}/></label>
          <label>{t('tax_seo_description')}<textarea className={inputClass} dir="auto" rows={2} value={draft.seo_description} onChange={e=>patch({seo_description:e.target.value})}/></label>
        </details>
        <label className="flex items-center gap-2 text-sm"><input type="checkbox" className="size-4 accent-[var(--admin-brand)]" checked={draft.noindex} onChange={e=>patch({noindex:e.target.checked})}/>{t('tax_noindex')}</label>
      </fieldset>
      <p className="admin-muted text-xs">{t('tax_save_hint')}</p>
      {error&&<p className="admin-notice admin-notice-warning" role="alert">{t(error)}</p>}
      <div className="admin-actions justify-end">
        <button type="button" className={secondary} disabled={busy} onClick={leave}>{t('editor_cancel')}</button>
        <button type="submit" className={primary} disabled={busy||!draft.name.trim()||!draft.slug.trim()||!!upload||!!unsent}>
          {existing?<Check size={16} aria-hidden="true"/>:<Plus size={16} aria-hidden="true"/>}
          {t(busy?'saving':pending?'retry_exact':'save')}
        </button>
      </div>
    </form>
    {picker&&<MediaPicker {...p} decorative close={()=>setPicker(false)} unsent={unsent} stage={stage} pending={upload} retain={retain}
      onSelect={item=>{patch({image_id:item.media_id,image_revision:item.source_id});setPicker(false)}}/>}
  </ReviewDialog>
}

type Review={
  conditions:object;taxonomy_digest:string;conflicts:{term_id:string;path:string}[]
  changes:(Pick<Term,'term_id'|'kind'|'name'|'slug'|'parent_id'|'retired'|'replacement_id'|'noindex'|'description'|'seo_title'|'seo_description'|'image_revision'> & {revision_id:string})[]
}
type Applied={operation_id:string;generation:string;state:string}
export function TermPublication({ctx,t,close,applied}:Context&{close:()=>void;applied:()=>void}){
  const alive=useAlive()
  const [review,setReview]=useState<Review|null>(null),[busy,setBusy]=useState(true),[error,setError]=useState('')
  const [pending,setPending]=useState<string|null>(null)
  useLeaveGuard(!!pending,t)
  function leave(){if(!busy&&(!pending||window.confirm(t('discard_unsaved'))))close()}
  async function refresh(){
    setBusy(true);setError('');setReview(null)
    try{
      const value=await operation<Review>(ctx,'publish_review',{},()=>alive.current)
      if(alive.current)setReview(value)
    }catch(e){if(alive.current)setError(failure(e))}
    finally{if(alive.current)setBusy(false)}
  }
  useEffect(()=>{void refresh()},[])
  async function apply(){
    if(!review||busy)return
    const operation_id=pending??crypto.randomUUID()
    setBusy(true);setError('');setPending(operation_id)
    try{
      const receipt=pending?(await operation<{receipt:Applied|null}>(ctx,'publish_receipt',{operation_id},()=>alive.current)).receipt:null
      const result=receipt?.state==='confirmed'?receipt:await operation<Applied>(ctx,'publish',{
        operation_id,conditions:review.conditions,taxonomy_digest:review.taxonomy_digest
      },()=>alive.current)
      if(result.operation_id!==operation_id)throw Error('wrong_operation')
      if(result.state==='not_started'||result.state==='stale'){
        if(alive.current){setError('publication_state_changed');setPending(null);setReview(null)}
        return
      }
      if(result.state!=='confirmed')throw Error('unconfirmed')
      if(alive.current)applied()
    }catch(e){
      if(!alive.current)return
      if(known(e)&&!pending){setPending(null);setError(failure(e));setReview(null)}
      else setError(failureMessage(e,'publication_uncertain'))
    }finally{if(alive.current)setBusy(false)}
  }
  return <ReviewDialog title={t('tax_review')} close={leave} busy={busy}>
    {review&&<div className="space-y-3 text-sm [overflow-wrap:anywhere]">
      <p>{t(review.changes.length?'tax_review_help':'tax_no_changes')}</p>
      {review.conflicts.map(({term_id,path})=><p role="alert" key={term_id+path} className="admin-notice admin-notice-warning">
        <bdi>{review.changes.find(row=>row.term_id===term_id)?.name??term_id}</bdi> · <bdi dir="ltr">{displaySlug(path)}</bdi> · {t('tax_route_conflict')}
      </p>)}
      {review.changes.map(item=><details key={item.term_id} className="space-y-1">
        <summary className="cursor-pointer"><bdi>{item.name}</bdi> · {t(item.kind==='tag'?'tags':'categories')} · {t(item.retired?'tax_retired':item.noindex?'tax_noindex':'tax_index')}</summary>
        <p dir="ltr">/{displaySlug(item.slug)}</p>
        {item.parent_id&&<p>{t('tax_parent')} · <TermName ctx={ctx} t={t} id={item.parent_id}/></p>}
        {item.replacement_id&&<p>{t('tax_replacement')} · <TermName ctx={ctx} t={t} id={item.replacement_id}/></p>}
        {item.description&&<p dir="auto">{item.description}</p>}
        {item.seo_title&&<p>{t('tax_seo_title')} · <bdi>{item.seo_title}</bdi></p>}
        {item.seo_description&&<p>{t('tax_seo_description')} · <bdi>{item.seo_description}</bdi></p>}
        {item.image_revision&&<p>{t('editor_featured')} · <bdi>{item.image_revision}</bdi></p>}
      </details>)}
    </div>}
    {busy&&<p role="status">{t(pending?'saving':'loading_editorial')}</p>}
    {error&&<p role="alert" className="admin-notice admin-notice-warning">{t(error)} {pending&&<bdi>{pending}</bdi>}</p>}
    <div className="admin-actions justify-end">
      <button type="button" className={secondary} disabled={busy} onClick={leave}>{t('close')}</button>
      {!review&&!busy&&<button type="button" className={primary} onClick={()=>void refresh()}>{t('refresh_review')}</button>}
      {!!review?.changes.length&&!review.conflicts.length&&<button type="button" className={primary} disabled={busy} onClick={()=>void apply()}>{t(pending?'retry_exact':'tax_publish')}</button>}
    </div>
  </ReviewDialog>
}
