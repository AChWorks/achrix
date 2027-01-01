// SPDX-License-Identifier: MPL-2.0
import {OtherPublication} from '../components/other-publication'
import {useState} from 'react'
import {Link} from '@inertiajs/react'
import {ChevronRight,Plus,RefreshCw} from 'lucide-react'
import {address,known,failureMessage} from '../workspace'
import {PageActions,ReviewDialog,Status,primary,secondary} from '../components/admin'
import {useAlive,useLeaveGuard} from '../components/admin-hooks'
import {TermForm,TermPublication,TermSelect} from '../components/term-edit'
import {Browse,Results,displaySlug,operation,failure,type Kind,type Context,type Term,type Receipt} from '../components/taxonomy'

type Usage={content_id:string;title:string;active:boolean;draft:boolean}
type Bulk='move'|'merge'|'delete'
type View={action:'form';existing?:Term}|{action:'usage';term:Term}|{action:'review'}|{action:Bulk;items:Term[]}

function Usages({term,close,ctx,t}:Context&{term:Term;close:()=>void}){
  return <ReviewDialog title={t('tax_usage')+' · '+term.name} close={close}>
    <p className="text-sm admin-muted">{t('tax_usage_help')}</p>
    <Results<Usage> ctx={ctx} t={t} op="usages" input={{term_id:term.term_id}} id={item=>item.content_id}>
      {item=><div className="admin-actions justify-between border-b border-slate-200 py-2 text-sm">
        <Link className="admin-text-link [overflow-wrap:anywhere]" href={address(ctx,{view:'posts',content:item.content_id})}><bdi>{item.title}</bdi></Link>
        <span className="flex flex-wrap gap-1">{item.active&&<Status tone="success">{t('published')}</Status>}{item.draft&&<Status>{t('tax_latest')}</Status>}</span>
      </div>}
    </Results>
    <div className="admin-actions justify-end">
      <Link className={secondary} href={address(ctx,{view:'posts',term_id:term.term_id})}>{t('tax_filter_posts')}<ChevronRight size={16} className="rtl:rotate-180" aria-hidden="true"/></Link>
      <button type="button" className={primary} onClick={close}>{t('close')}</button>
    </div>
  </ReviewDialog>
}

type Outcome={item:Term;operation_id:string;error?:string;uncertain?:boolean}
function BulkReview({op,items,close,...p}:Context&{op:Bulk;items:Term[];close:(refresh:boolean)=>void}){
  const {ctx,t}=p,alive=useAlive()
  const [target,setTarget]=useState<string|null>(null),[children,setChildren]=useState<string|null>(null)
  const [automatic,setAutomatic]=useState(true),[busy,setBusy]=useState(false)
  const [outcomes,setOutcomes]=useState<Outcome[]>([])
  const kind=items[0].kind,exclude=items.map(v=>v.term_id)
  const uncertain=outcomes.find(v=>v.uncertain)
  useLeaveGuard(busy||!!uncertain,t)
  function leave(){if(!busy&&(!uncertain||window.confirm(t('discard_unsaved'))))close(!!outcomes.length)}
  async function submit(){
    if(busy||(!uncertain&&outcomes.length))return
    setBusy(true)
    const done=outcomes.filter(v=>!v.uncertain)
    // Each observed head is reviewed separately. Stop at an uncertain result
    // and replay that exact operation before dispatching any further work.
    for(const item of items.slice(done.length)){
      if(!alive.current)break
      const operation_id=uncertain?.item.term_id===item.term_id?uncertain.operation_id:crypto.randomUUID()
      const exact={operation_id,term_id:item.term_id,expected_head:item.head_revision,
        ...(op==='move'?{parent_id:target}:{replacement_id:target,children_parent_id:automatic?undefined:children??''})}
      try{
        const result=await operation<Receipt>(ctx,op,exact,()=>alive.current)
        if(result.term_id!==item.term_id||result.operation_id!==operation_id||!result.revision_id)throw Error('unexpected_receipt')
        done.push({item,operation_id})
      }catch(e){
        const unresolved=!known(e)||uncertain?.operation_id===operation_id
        done.push({item,operation_id,error:unresolved?failureMessage(e,'save_uncertain'):failure(e),uncertain:unresolved})
        if(unresolved)break
      }
    }
    if(alive.current){setOutcomes(done);setBusy(false)}
  }
  return <ReviewDialog title={t('tax_'+op)} busy={busy} close={leave}>
    <p className="text-sm">{t('tax_'+op+'_help')}</p>
    <ul className="space-y-1 max-h-40 overflow-auto text-sm">
      {items.map((item,index)=><li className="flex gap-2 flex-wrap justify-between [overflow-wrap:anywhere]" key={item.term_id}>
        <bdi>{item.name}</bdi>
        {outcomes[index]&&<Status tone={outcomes[index].error?'warning':'success'}>{t(outcomes[index].error??'saved')}</Status>}
      </li>)}
    </ul>
    <fieldset className="space-y-3 min-w-0" disabled={busy||!!outcomes.length}>
      <TermSelect {...p} kind={kind} selected={target} change={setTarget} exclude={exclude}
        label={t(op==='move'?'tax_parent':'tax_replacement')} empty={t(op==='move'?'tax_root':op==='merge'?'tax_choose_target':'tax_no_replacement')}/>
      {op!=='move'&&kind==='category'&&items.some(v=>v.has_children)&&<>
        <label className="flex gap-2 items-center text-sm"><input type="checkbox" checked={automatic} onChange={e=>setAutomatic(e.target.checked)}/>{t('tax_automatic_children')}</label>
        {!automatic&&<TermSelect {...p} kind={kind} selected={children} change={setChildren} exclude={exclude} label={t('tax_child_destination')} empty={t('tax_root')}/>}
      </>}
    </fieldset>
    <p className="admin-muted text-xs" role="status">{t(busy?'saving':'tax_save_hint')}</p>
    {uncertain&&<p role="alert" className="admin-notice admin-notice-warning">{t(uncertain.error!)} <bdi>{uncertain.operation_id}</bdi></p>}
    <div className="admin-actions justify-end">
      <button type="button" className={secondary} onClick={leave} disabled={busy}>{t(outcomes.length?'close':'editor_cancel')}</button>
      {(!outcomes.length||uncertain)&&<button type="button" className={primary} onClick={()=>void submit()} disabled={busy||(op==='merge'&&!target)}>
        {t(uncertain?'retry_exact':'tax_'+op)}
      </button>}
    </div>
  </ReviewDialog>
}

export default function Taxonomy({kind,...p}:Context&{kind:Kind}){
  const {ctx,t}=p
  const [modal,setModal]=useState<View|null>(null),[selection,select]=useState<Term[]>([])
  const [version,refresh]=useState(0),[message,notify]=useState('')
  const close=()=>setModal(null)
  function reload(label=''){
    close();select([]);refresh(v=>v+1);notify(label)
  }
  return <>
    <PageActions>
      {ctx.can_taxonomy_publish&&<button type="button" className={secondary} aria-haspopup="dialog" onClick={()=>setModal({action:'review'})}>{t('tax_review')}</button>}
      {ctx.can_taxonomy_manage&&<button type="button" className={primary} aria-haspopup="dialog" onClick={()=>setModal({action:'form'})}><Plus size={16} aria-hidden="true"/>{t('tax_add_'+kind)}</button>}
    </PageActions>
    {ctx.can_taxonomy_publish&&(ctx.can_publish?<OtherPublication ctx={ctx} t={t} taxonomy={false} revision={version}/>:<p className="admin-muted text-sm">{t('daily_tax_separate')}</p>)}
    {message&&<p role="status" className="admin-notice admin-notice-info">{t(message)}</p>}
    <section className="admin-card">
      {!!selection.length&&<div className="admin-filter text-sm">
        <strong>{t('tax_selected',{count:selection.length})}</strong>
        {(['move','merge','delete'] as const).map(op=>op==='move'&&kind==='tag'?null:
          <button type="button" key={op} className={secondary} aria-haspopup="dialog" onClick={()=>setModal({action:op,items:selection})}>{t('tax_'+op)}</button>)}
        <button type="button" className="admin-text-link" onClick={()=>select([])}>{t('tax_clear')}</button>
      </div>}
      <div className="px-3">
        <Browse {...p} kind={kind} refresh={version} render={item=><>
          {ctx.can_taxonomy_manage&&<input type="checkbox" aria-label={t('tax_select')+' · '+item.name}
            checked={selection.some(v=>v.term_id===item.term_id)}
            onChange={e=>select(e.target.checked?[...selection,item]:selection.filter(v=>v.term_id!==item.term_id))}/>}
          <div className="min-w-0 flex-1 flex flex-wrap items-center justify-between gap-2 py-1 px-2">
            <div className="min-w-0">
              {ctx.can_taxonomy_manage?<button type="button" aria-haspopup="dialog" className="font-semibold text-start admin-text-link"
                onClick={()=>setModal({action:'form',existing:item})}><bdi>{item.name}</bdi></button>:<strong><bdi>{item.name}</bdi></strong>}
              <p className="admin-muted text-xs mt-1"><bdi dir="ltr">/{displaySlug(item.slug)}</bdi></p>
            </div>
            <div className="admin-actions">
              {item.active_revision!==item.head_revision&&<Status tone="warning">{t(item.active_revision?'pending_changes':'draft')}</Status>}
              <button type="button" className="admin-button admin-ghost" aria-haspopup="dialog" onClick={()=>setModal({action:'usage',term:item})}>
                {t('tax_count',{count:item.count})}<span className="sr-only"> · <bdi>{item.name}</bdi></span>
              </button>
              {ctx.can_taxonomy_manage&&<button type="button" className="admin-button admin-ghost" aria-haspopup="dialog" onClick={()=>setModal({action:'form',existing:item})}>
                {t('edit_content')}<span className="sr-only"> · <bdi>{item.name}</bdi></span>
              </button>}
            </div>
          </div>
        </>}>
          <button type="button" className={secondary} onClick={()=>reload()}><RefreshCw size={15} aria-hidden="true"/>{t('overview_refresh')}</button>
        </Browse>
      </div>
    </section>
    {modal?.action==='form'&&<TermForm {...p} kind={kind} existing={modal.existing} close={close} saved={()=>reload('tax_saved')}/>}
    {modal?.action==='usage'&&<Usages {...p} term={modal.term} close={close}/>}
    {modal?.action==='review'&&<TermPublication {...p} close={close} applied={()=>reload('tax_published')}/>}
    {modal&&'items' in modal&&<BulkReview {...p} op={modal.action} items={modal.items} close={changed=>changed?reload():close()}/>}
  </>
}
