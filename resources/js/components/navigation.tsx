// SPDX-License-Identifier: MPL-2.0
import {type ReactNode,useRef} from 'react'
import {inputClass as input,secondary} from './admin'
import type {Translate} from '../language'

type MenuLink={label:string;href:string;children:MenuLink[]}
export type Menu={name:string;placement:'header'|'footer';links:MenuLink[]}

function link():MenuLink{return {label:'',href:'',children:[]}}
function replace<T>(items:T[],index:number,...values:T[]){
  const next=items.slice()
  next.splice(index,1,...values)
  return next
}

export function MenuList({menus,t}:{menus:Menu[];t:Translate}){
  function list(links:MenuLink[]):ReactNode{
    return <ol className="list-inside list-decimal ps-[4%]">
      {links.map((item,i)=><li key={i}>
        <bdi>{item.label}</bdi> · <bdi dir="ltr">{item.href}</bdi>
        {!!item.children.length&&list(item.children)}
      </li>)}
    </ol>
  }
  return <div className="min-w-0 space-y-2 break-all rounded bg-slate-50 p-2">
    {menus.map((menu,i)=><div key={i}><strong><bdi>{menu.name}</bdi></strong> · {t('menu_'+menu.placement)}{list(menu.links)}</div>)}
    {!menus.length&&t('none')}
  </div>
}

type Props={menus:Menu[];change:(menus:Menu[])=>void;t:Translate}

export function MenuEditor({menus,change,t}:Props){
  const root=useRef<HTMLDivElement>(null)
  // Use positional paths for focus only. Moves carry the whole subtree and
  // need neither persisted IDs nor a second representation of the draft.
  function focus(path:string){
    requestAnimationFrame(()=>root.current?.querySelector<HTMLElement>('[data-position="'+path+'"]')?.focus())
  }
  function order<T>(items:T[],i:number,prefix:string,update:(next:T[])=>void){
    function move(to:number){
      const next=items.slice()
      const [moved]=next.splice(i,1)
      next.splice(to,0,moved)
      update(next)
      focus(prefix+to)
    }
    return <>
      <button type="button" className={secondary} disabled={i===0} onClick={()=>move(i-1)}>{t('move_up')}</button>
      <button type="button" className={secondary} disabled={i===items.length-1} onClick={()=>move(i+1)}>{t('move_down')}</button>
    </>
  }
  function rows(items:MenuLink[],prefix:string,update:(links:MenuLink[])=>void,lift?:(i:number)=>void):ReactNode{
    return items.map((item,i)=>{
      const path=prefix+i
      const previous=items[i-1]
      function edit(fields:Partial<MenuLink>){update(replace(items,i,{...item,...fields}))}
      function indent(){
        const parent={...previous,children:[...previous.children,item]}
        update(replace(replace(items,i),i-1,parent))
        focus(prefix+(i-1)+'.'+previous.children.length)
      }
      function liftChild(index:number){
        update(replace(items,i,{...item,children:replace(item.children,index)},item.children[index]))
        focus(prefix+(i+1))
      }
      function remove(){
        // Promote children in place when removing just their parent.
        const next=items.slice(0,i).concat(item.children,items.slice(i+1))
        update(next)
        focus(next.length?prefix+Math.min(i,next.length-1):prefix.slice(0,-1))
      }
      const position=path.split('.').slice(1).map(v=>Number(v)+1)
      return <div key={i} className="space-y-3">
        <fieldset style={{marginInlineStart:'min('+(position.length-1)+'rem, 12%)'}} className={'min-w-0 space-y-2 border-s-2 ps-3 '+(lift?'border-slate-300':'border-transparent')}>
          <legend className="admin-muted max-w-full break-all"><bdi dir="ltr">{position.join('.')}</bdi> · <bdi>{item.label||t('nav_label')}</bdi></legend>
          <div className="grid gap-3 sm:grid-cols-2">
            <label>{t('nav_label')}<input required dir="auto" data-position={path} className={input} value={item.label} onChange={e=>edit({label:e.target.value})}/></label>
            <label>{t('nav_href')}<input required dir="ltr" className={input} value={item.href} onChange={e=>edit({href:e.target.value})}/></label>
          </div>
          <div className="flex flex-wrap gap-2">
            {order(items,i,prefix,update)}
            <button type="button" className={secondary} disabled={!previous} onClick={indent}>{t('menu_indent')}</button>
            {lift&&<button type="button" className={secondary} onClick={()=>lift(i)}>{t('menu_outdent')}</button>}
            <button type="button" className={secondary} onClick={()=>{edit({children:[...item.children,link()]});focus(path+'.'+item.children.length)}}>{t('menu_child')}</button>
            <button type="button" className={secondary} onClick={remove}>{t('remove')}</button>
          </div>
        </fieldset>
        {rows(item.children,path+'.',children=>edit({children}),liftChild)}
      </div>
    })
  }
  function add(withLink:boolean){
    change([...menus,{name:withLink?t('menu_main'):'',placement:'header',links:withLink?[link()]:[]}])
    focus(String(menus.length)+(withLink?'.0':''))
  }
  return <div ref={root} className="space-y-4 text-sm">
    <p className="admin-muted">{t('menu_help')}</p>
    {menus.map((menu,i)=>{
      function edit(fields:Partial<Menu>){change(replace(menus,i,{...menu,...fields}))}
      function remove(){
        change(replace(menus,i))
        focus(menus.length===1?'new':String(Math.min(i,menus.length-2)))
      }
      return <fieldset key={i} className="min-w-0 space-y-3 rounded-lg border border-slate-200 p-3">
        <legend className="max-w-full break-all px-1 font-semibold">{i+1} · <bdi>{menu.name||t('menu_name')}</bdi></legend>
        <div className="grid gap-3 sm:grid-cols-2">
          <label>{t('menu_name')}<input required dir="auto" className={input} data-position={i} value={menu.name} onChange={e=>edit({name:e.target.value})}/></label>
          <label>{t('menu_placement')}<select className={input} value={menu.placement} onChange={e=>edit({placement:e.target.value as Menu['placement']})}>
            <option value="header">{t('menu_header')}</option><option value="footer">{t('menu_footer')}</option>
          </select></label>
        </div>
        <div className="flex flex-wrap gap-2">
          {menus.length>1&&order(menus,i,'',change)}
          <button type="button" className={secondary} onClick={remove}>{t('menu_remove')}</button>
        </div>
        {rows(menu.links,i+'.',links=>edit({links}))}
        <button type="button" className={secondary} onClick={()=>{edit({links:[...menu.links,link()]});focus(i+'.'+menu.links.length)}}>{t('nav_add')}</button>
      </fieldset>
    })}
    <div className="flex flex-wrap gap-2">
      {!menus.length&&<button type="button" className={secondary} onClick={()=>add(true)}>{t('nav_add')}</button>}
      <button type="button" className={secondary} data-position="new" onClick={()=>add(false)}>{t('menu_add')}</button>
    </div>
  </div>
}
