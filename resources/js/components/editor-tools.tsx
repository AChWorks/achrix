// SPDX-License-Identifier: MPL-2.0
import {useRef,useState} from 'react'
import {Link} from '@inertiajs/react'
import type {JSONContent} from '@tiptap/core'
import type {Draft} from '../pages/Editorial'
import {action,address,failureMessage,request,known,type Workspace} from '../workspace'
import type {Translate} from '../language'
import {inputClass,secondary} from './admin'
import {publicUrl} from './content-state'

type Page<T>={items:T[];next:string|null}
type Block={block_id:string;revision_id:string;label:string;snapshot:JSONContent[]}
type Hit={id:string;kind:string;title:string;active_title:string|null;active_route:string|null}
type Keep={block_id:string;revision_id:string;expected_revision:string|null;label:string;content_id:string;source_revision:string;index:number}
type Props={ctx:Workspace;t:Translate;draft:Draft;clean:string|null;editable:boolean;replace:(document:JSONContent)=>void}
function insert(nodes:JSONContent[]){
  window.dispatchEvent(new CustomEvent('achrix-insert',{detail:nodes}))
}
function pinned(block:Block):JSONContent{
  return {type:'sharedBlock',attrs:{blockId:block.block_id,revisionId:block.revision_id},content:block.snapshot}
}
function refresh(node:JSONContent,block:Block):JSONContent{
  if(node.type==='sharedBlock'&&node.attrs?.blockId===block.block_id)return pinned(block)
  return node.content?{...node,content:node.content.map(child=>refresh(child,block))}:node
}
function linked(node:JSONContent,block:Block):boolean{
  return node.type==='sharedBlock'&&node.attrs?.blockId===block.block_id&&node.attrs.revisionId!==block.revision_id||
    !!node.content?.some(child=>linked(child,block))
}
function containsLink(node:JSONContent):boolean{
  return node.type==='sharedBlock'||!!node.content?.some(containsLink)
}
function excerpt(node:JSONContent):string{
  return node.text||node.attrs?.label||node.attrs?.caption||node.attrs?.alt||node.content?.map(excerpt).join('')||node.type||''
}

export default function EditorTools({ctx,t,draft,clean,editable,replace}:Props){
  const [library,setLibrary]=useState<Page<Block>|null>(null),[error,setError]=useState('')
  const [index,select]=useState(0),[label,name]=useState(''),[busy,wait]=useState(false)
  const [pending,setPending]=useState<Keep|null>(null)
  const [query,setQuery]=useState<string|null>(null),[hits,setHits]=useState<Page<Hit>|null>(null)
  const lastQuery=useRef('')
  const nodes=draft.document.content??[],canKeep=editable&&!!clean&&!busy&&!pending&&!!nodes[index]&&!containsLink(nodes[index])
  async function load(after?:string){
    setError('');wait(true)
    try{
      const result=await request<Page<Block>>(action(ctx,'block-list'),ctx,{after})
      setLibrary(old=>after&&old?{items:[...old.items,...result.items],next:result.next}:result)
    }catch(e){setError(failureMessage(e,'reuse_failed'))}finally{wait(false)}
  }
  async function keep(block?:Block){
    if(!pending&&(!canKeep||(block&&!window.confirm(t('reuse_keep_confirm')))))return
    const input=pending??{block_id:block?.block_id??crypto.randomUUID(),expected_revision:block?.revision_id??null,revision_id:crypto.randomUUID(),
      label:block?.label??label,content_id:draft.content_id,source_revision:clean!,index}
    setPending(input);setError('');wait(true)
    try{
      const item=await request<Block>(action(ctx,'block-save'),ctx,input)
      setLibrary(old=>({items:[item,...(old?.items??[]).filter(b=>b.block_id!==item.block_id)],next:old?.next??null}))
      setPending(null);name('')
    }catch(e){if(known(e))setPending(null);setError(failureMessage(e,'reuse_failed'))}finally{wait(false)}
  }
  async function find(after?:string){
    const text=after?lastQuery.current:(query??draft.title).trim()
    if(!text)return
    setError('');wait(true)
    try{
      const result=await request<Page<Hit>>(action(ctx,'content-suggest'),ctx,{query:text,exclude:draft.content_id,after})
      lastQuery.current=text
      setHits(old=>after&&old?{items:[...old.items,...result.items],next:result.next}:result)
    }catch(e){setError(failureMessage(e,'reuse_failed'))}finally{wait(false)}
  }
  return <div className="space-y-2 text-sm">
    <details onToggle={e=>{if(e.currentTarget.open&&!library&&!busy)void load()}}>
      <summary className="cursor-pointer font-semibold">{t('reuse_title')}</summary>
      <p className="admin-muted my-2">{t('reuse_help')}</p>
      {editable&&<div className="flex flex-wrap gap-2">
        <select className={inputClass} aria-label={t('reuse_source')} value={index} onChange={e=>select(Number(e.target.value))}>
          {nodes.map((node,i)=><option key={i} value={i} disabled={containsLink(node)}>{i+1} · {excerpt(node)}</option>)}
        </select>
        <input type="text" className={inputClass} aria-label={t('reuse_name')} placeholder={t('reuse_name')} value={label} dir="auto" onChange={e=>name(e.target.value)}/>
        <button type="button" className={secondary} disabled={!label.trim()||!canKeep} onClick={()=>void keep()}>{t('reuse_save')}</button>
      </div>}
      {pending&&!busy&&<button type="button" className={secondary} onClick={()=>void keep()}>{t('retry_exact')}</button>}
      {library?.items.map(b=><div key={b.block_id} className="my-2 space-y-2 border-t border-slate-200 py-2">
        <bdi className="block break-words font-medium">{b.label}</bdi>
        <p className="line-clamp-3 break-words" dir="auto">{b.snapshot.map(excerpt).join(' ')}</p>
        <div className="flex flex-wrap gap-2">
          {editable&&<>
            <button type="button" className={secondary} onClick={()=>insert(b.snapshot)}>{t('reuse_copy')}</button>
            <button type="button" className={secondary} onClick={()=>insert([pinned(b)])}>{t('reuse_link')}</button>
            {linked(draft.document,b)&&<button type="button" className={secondary} onClick={()=>{if(window.confirm(t('reuse_refresh_confirm')))replace(refresh(draft.document,b))}}>{t('reuse_refresh')}</button>}
            <button type="button" className="admin-text-link" disabled={!canKeep} onClick={()=>void keep(b)}>{t('reuse_replace')}</button>
          </>}
          {['posts','pages'].map(view=><Link key={view} className="admin-text-link" href={address(ctx,{view,block_id:b.block_id})}>{t('reuse_'+view)}</Link>)}
        </div>
      </div>)}
      {library?.next&&<button type="button" className={secondary} disabled={busy} onClick={()=>void load(library.next!)}>{t('next_page')}</button>}
      <button type="button" className="admin-text-link" disabled={busy} onClick={()=>void load()}>{t('editor_refresh_status')}</button>
    </details>
    <details>
      <summary className="cursor-pointer font-semibold">{t('reuse_similar')}</summary>
      <div className="my-2 flex flex-wrap gap-2">
        <input className={inputClass} aria-label={t('filter_page')} dir="auto" value={query??draft.title} onChange={e=>{setQuery(e.target.value);setHits(null)}}/>
        <button type="button" className={secondary} disabled={busy||!(query??draft.title).trim()} onClick={()=>void find()}>{t('content_find')}</button>
      </div>
      {hits?.items.map(item=><div key={item.id} className="my-2 flex flex-wrap gap-2">
        <Link className="admin-text-link break-words" href={address(ctx,{view:item.kind==='post'?'posts':'pages',content:item.id})}><bdi>{item.title}</bdi></Link>
        {editable&&item.active_title&&item.active_route&&<button className={secondary} type="button" onClick={()=>insert([{type:'paragraph',content:[{type:'text',text:item.active_title!,marks:[{type:'link',attrs:{href:publicUrl(ctx.public_address,item.active_route!)}}]}]}])}>{t('insert_link')} <bdi>{item.active_route}</bdi></button>}
      </div>)}
      {hits&&!hits.items.length&&<p>{t('reuse_empty')}</p>}
      {hits?.next&&<button type="button" className={secondary} disabled={busy} onClick={()=>void find(hits.next!)}>{t('next_page')}</button>}
    </details>
    {error&&<p role="alert">{t(error)}</p>}
  </div>
}
