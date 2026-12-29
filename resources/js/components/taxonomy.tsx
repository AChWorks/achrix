// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef,useState,type ReactNode} from 'react'
import {ChevronRight} from 'lucide-react'
import {action,request,RequestFailure,failureMessage,appendCursorRows,type Workspace} from '../workspace'
import {secondary,inputClass,Empty} from './admin'
import type {Translate} from '../language'

export type Kind='category'|'tag'
export type Context={ctx:Workspace;t:Translate;locale:string}
export type Term={
  term_id:string;kind:Kind;head_revision:string;active_revision:string|null;parent_id:string|null
  name:string;slug:string;description:string;aliases:string[];seo_title:string;seo_description:string
  noindex:boolean;image_id:string|null;image_revision:string|null;retired:boolean;replacement_id:string|null
  count:number;has_children:boolean
}
export type Receipt={operation_id:string;term_id:string;revision_id:string}
type Page<T>={items:T[];next:string|null}

// Keep escaped delimiters and literal percent signs round-trippable.
export function displaySlug(value:string){
  try{return decodeURI(value.replace(/%25/gi,'%2525'))}catch{return value}
}

export function operation<T>(ctx:Workspace,op:string,input:object,current?:()=>boolean){
  return request<T>(action(ctx,'taxonomy/taxonomy_'+op),ctx,input,current)
}

export function failure(e:unknown){
  if(e instanceof RequestFailure){
    if(e.status===409)return 'tax_conflict'
    if(e.status===403)return 'nav_forbidden'
    if(e.status===422){
      if(e.diagnostic&&['taxonomy_cycle','taxonomy_invalid_parent','taxonomy_invalid_replacement',
        'taxonomy_invalid_name','taxonomy_invalid_slug','taxonomy_invalid_image'].includes(e.diagnostic))return e.diagnostic
      return 'tax_invalid'
    }
  }
  return failureMessage(e,'request_failed')
}

// A changed search or tree branch gets its own request lifetime. Paging errors
// preserve the earlier rows and the exact cursor for another attempt.
export function Results<T>({ctx,t,op,input,id,children,empty,delay=0}:{
  ctx:Workspace;t:Translate;op:string;input:object;id:(item:T)=>string
  children:(item:T)=>ReactNode;empty?:ReactNode;delay?:number
}){
  const [page,setPage]=useState<Page<T>|null>(null)
  const [busy,setBusy]=useState(true),[error,setError]=useState('')
  const sequence=useRef(0)
  async function load(after?:string){
    const attempt=++sequence.current
    setBusy(true);setError('')
    try{
      const data=await operation<Page<T>>(ctx,op,{...input,after},()=>attempt===sequence.current)
      if(sequence.current===attempt)setPage(old=>({
        items:after&&old?appendCursorRows(old.items,data.items,id):data.items,next:data.next
      }))
    }catch(e){if(sequence.current===attempt)setError(failure(e))}
    finally{if(sequence.current===attempt)setBusy(false)}
  }
  const key=JSON.stringify([ctx.site,ctx.actor_key,op,input])
  useEffect(()=>{
    setBusy(true);setPage(null);setError('')
    const handle=window.setTimeout(()=>void load(),delay)
    return ()=>{++sequence.current;window.clearTimeout(handle)}
  },[key,delay])
  return <>
    {page?.items.map(item=><div key={id(item)}>{children(item)}</div>)}
    {busy&&<p role="status" className="p-3 text-sm admin-muted">{t('loading_editorial')}</p>}
    {error&&<p role="alert" className="p-3 text-sm">{t(error)}</p>}
    {(error||page?.next)&&!busy&&<button type="button" className={secondary+' m-2'} onClick={()=>void load(page?.next||undefined)}>{t(error?'tax_retry':'tax_more')}</button>}
    {page&&!page.items.length&&!busy&&!error&&(empty??<Empty>{t('no_page_matches')}</Empty>)}
  </>
}

type BranchProps=Context&{kind:Kind;query:string;parent?:string;depth?:number;render:(item:Term)=>ReactNode}
function Branch(p:BranchProps){
  const {ctx,t,kind,query,parent}=p
  const tree=kind==='category'&&!query
  const input={kind,search:query||undefined,parent_id:tree?parent:undefined}
  return <Results<Term> ctx={ctx} t={t} op={tree?'tree':query?'resolve':'list'} input={input}
    id={item=>item.term_id} delay={query?240:0}
    empty={<p className="p-3 text-sm admin-muted">{t(query?'no_page_matches':'tax_empty')}</p>}>
    {item=><BranchRow {...p} item={item} tree={tree}/>}
  </Results>
}
function BranchRow({item,tree,...p}:BranchProps&{item:Term;tree:boolean}){
  const [open,setOpen]=useState(false)
  const depth=p.depth??0
  return <>
    <div className="tax-row" style={{paddingInlineStart:'min('+depth*1.25+'rem,22%)'}}>
      {tree&&(item.has_children?<button className="admin-button admin-ghost" type="button" aria-expanded={open}
        aria-label={p.t('tax_children')+' · '+item.name} onClick={()=>setOpen(!open)}>
        <ChevronRight className={open?'rotate-90':'rtl:rotate-180'} size={17} aria-hidden="true"/>
      </button>:<span className="w-8 shrink-0"/>)}
      {p.render(item)}
    </div>
    {tree&&open&&<div role="group" aria-label={item.name}><Branch {...p} parent={item.term_id} depth={depth+1}/></div>}
  </>
}

export function Browse({children,refresh=0,...p}:Context&{kind:Kind;refresh?:number;render:(item:Term)=>ReactNode;children?:ReactNode}){
  const [query,setQuery]=useState('')
  const label=p.t(p.kind==='tag'?'tax_search_tags':'tax_search_categories')
  return <>
    <div className="admin-filter">
      <input type="search" dir={query?'auto':undefined} autoComplete="off" className={inputClass} aria-label={label}
        placeholder={label} value={query} onChange={e=>setQuery(e.target.value)}/>
      {children}
    </div>
    <Branch key={JSON.stringify([p.kind,query.trim(),refresh])} {...p} query={query.trim()}/>
  </>
}

// Resolve only explicitly assigned terms. Never download the site tree to
// render an editor, including saved selections outside the first list page.
export function TermName({ctx,t,id}:{ctx:Workspace;t:Translate;id:string}){
  const [term,setTerm]=useState<Term|null>(null),[error,setError]=useState('')
  useEffect(()=>{
    let current=true
    setTerm(null);setError('')
    operation<Term>(ctx,'open',{term_id:id},()=>current).then(value=>{
      if(current)setTerm(value)
    }).catch(e=>{if(current)setError(failure(e))})
    return ()=>{current=false}
  },[ctx.site,ctx.actor_key,id])
  return term?<><bdi>{term.name}</bdi>{term.retired&&' · '+t('tax_retired')}</>:error?<>{t(error)} · <bdi>{id}</bdi></>:t('loading_editorial')
}
