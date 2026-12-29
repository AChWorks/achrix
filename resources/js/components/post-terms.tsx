// SPDX-License-Identifier: MPL-2.0
import {useEffect,useState} from 'react'
import {Plus,X} from 'lucide-react'
import {Browse,TermName,displaySlug,operation,failure,type Kind,type Term,type Context} from './taxonomy'
import {TermForm,TermPublication} from './term-edit'
import {assign,primaryCategory,type Assignment} from './term-selection'

type Props=Context&{value:Assignment[];change:(value:Assignment[])=>void;editable:boolean}

export function AssignmentSummary({value,ctx,t}:Pick<Props,'value'|'ctx'|'t'>){
  return value.length?<ul>{value.map(item=><li key={item.term_id} className="[overflow-wrap:anywhere]">
    <TermName ctx={ctx} t={t} id={item.term_id}/>{item.is_primary&&' · '+t('tax_primary')}
  </li>)}</ul>:<p>{t('none')}</p>
}

export function PostTerms({value,change,editable,...p}:Props){
  const {ctx,t}=p
  const [form,setForm]=useState<Kind|null>(null),[review,setReview]=useState(false)
  const [refresh,setRefresh]=useState(0),[expanded,setExpanded]=useState<Kind|null>(null)
  const [resolved,setResolved]=useState<{key:string;items:Term[];selection:Assignment[]}|null>(null)
  const [error,setError]=useState('')
  const identity=(terms:Assignment[])=>JSON.stringify([ctx.site,ctx.actor_key,terms,refresh])
  const key=identity(value)
  useEffect(()=>{
    if(resolved?.key===key)return
    let current=true
    setError('')
    // Keep historical references in the draft until a deliberate membership
    // change. Resolve replacements without mutating editorial history.
    async function read(){
      const byId=new Map<string,Term>()
      const members=new Map<string,Term>()
      let selection:Assignment[]=[]
      for(const row of value){
        const visited=new Set<string>()
        let id:string|null=row.term_id
        while(current&&id){
          if(visited.has(id))throw Error('invalid_replacement')
          visited.add(id)
          const item:Term=byId.get(id)??await operation<Term>(ctx,'open',{term_id:id},()=>current)
          if(item.term_id!==id)throw Error('invalid_term')
          byId.set(id,item)
          if(item.retired){id=item.replacement_id;continue}
          members.set(id,item)
          selection=assign(selection,id,true)
          if(row.is_primary)selection=primaryCategory(selection,id)
          break
        }
      }
      if(current)setResolved({key,items:Array.from(members.values()),selection})
    }
    void read().catch(e=>{if(current)setError(failure(e))})
    return ()=>{current=false}
  },[key])
  if(error)return <p role="alert" className="text-sm">{t(error)} <button type="button" className="admin-text-link" onClick={()=>setRefresh(v=>v+1)}>{t('tax_retry')}</button></p>
  if(!resolved||resolved.key!==key)return <p role="status" className="admin-muted text-xs">{t('loading_editorial')}</p>
  const {items,selection}=resolved
  function update(next:Assignment[],added?:Term){
    const members=added?[...items,added]:items
    const selected=new Set(next.map(link=>link.term_id))
    setResolved({key:identity(next),items:members.filter(item=>selected.has(item.term_id)),selection:next})
    change(next)
  }
  const pending=items.some(item=>!item.active_revision)
  return <>
    {(['category','tag'] as const).map(kind=>{
      const selected=items.filter(item=>item.kind===kind)
      const open=expanded===kind
      return <section className="space-y-2 text-sm" key={kind}>
        <div className="flex items-center justify-between flex-wrap gap-2">
          <h3 className="font-medium">{t(kind==='category'?'categories':'tags')}</h3>
          {editable&&<button type="button" className="admin-text-link text-xs" aria-expanded={open} onClick={()=>setExpanded(open?null:kind)}>
            {t(open?'close':'tax_choose_'+kind)}
          </button>}
        </div>
        {selected.length?<div className="flex flex-wrap gap-1">
          {selected.map(entry=><span className="inline-flex max-w-full items-center gap-1 rounded-lg bg-slate-100 px-2 py-1 text-xs" key={entry.term_id}>
            <bdi className="[overflow-wrap:anywhere]">{entry.name}</bdi>
            {!entry.active_revision&&<span className="admin-muted">{t('draft')}</span>}
            {editable&&<button type="button" className="shrink-0 p-1" aria-label={t('remove')+' · '+entry.name}
              onClick={()=>update(assign(selection,entry.term_id,false))}><X size={15} aria-hidden="true"/></button>}
          </span>)}
        </div>:<p className="admin-muted text-xs">{t('none')}</p>}
        {kind==='category'&&!!selected.length&&<label>{t('tax_primary')}
          <select className="admin-input" value={selection.find(term=>term.is_primary)?.term_id??''} disabled={!editable}
            onChange={event=>update(primaryCategory(selection,event.target.value||null))}>
            <option value="">{t('none')}</option>
            {selected.map(entry=><option key={entry.term_id} value={entry.term_id} dir="auto">{entry.name}</option>)}
          </select>
        </label>}
        {open&&editable&&<>
          <div className="tax-options">
            <Browse {...p} kind={kind} refresh={refresh} render={item=><label>
              <input type="checkbox" checked={selected.some(v=>v.term_id===item.term_id)}
                onChange={e=>update(assign(selection,item.term_id,e.target.checked),e.target.checked?item:undefined)}/>
              <span><bdi>{item.name}</bdi> <bdi className="admin-muted text-xs" dir="ltr">/{displaySlug(item.slug)}</bdi></span>
            </label>}/>
          </div>
          {ctx.can_taxonomy_manage&&<button type="button" className="inline-flex gap-1 items-center admin-text-link text-xs" aria-haspopup="dialog" onClick={()=>setForm(kind)}>
            <Plus size={15} aria-hidden="true"/>{t('tax_add_'+kind)}
          </button>}
        </>}
      </section>
    })}
    {pending&&<div className="admin-notice admin-notice-warning text-xs space-y-2">
      <p>{t('tax_pending')}</p>
      {editable&&ctx.can_taxonomy_publish&&<button type="button" className="admin-text-link" aria-haspopup="dialog" onClick={()=>setReview(true)}>{t('tax_review')}</button>}
    </div>}
    {form&&<TermForm {...p} kind={form} close={()=>setForm(null)} saved={id=>{setForm(null);change(assign(selection,id,true))}}/>}
    {review&&<TermPublication {...p} close={()=>setReview(false)} applied={()=>{setReview(false);setRefresh(v=>v+1)}}/>}
  </>
}
