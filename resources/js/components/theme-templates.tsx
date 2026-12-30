// SPDX-License-Identifier: MPL-2.0
import {useState} from 'react'
import {inputClass as input,secondary} from './admin'
import {layouts,type Layout,type Sources} from './themes'
import type {Translate} from '../language'

export type Template={group:'layouts';key:Layout}|{group:'parts';key:string}
export const templatePath=(file:Template)=>file.group==='layouts'?'layouts/'+file.key+'.html':'parts/'+file.key
export const templateText=(sources:Sources,file:Template)=>file.group==='layouts'?sources.layouts[file.key]:sources.parts[file.key]
export function updateTemplate(sources:Sources,file:Template,value?:string):Sources {
  const files:Record<string,string>={...sources[file.group]}
  if(value===undefined)delete files[file.key]
  else files[file.key]=value
  return {...sources,[file.group]:files}
}

export function TemplateSelector({t,file,select,sources,compare,readonly,change}:{
  t:Translate;file:Template;select:(file:Template)=>void;sources:Sources;compare?:Sources;readonly:boolean
  change:(file:Template,value?:string)=>void
}){
  const [name,setName]=useState('')
  const names=new Set([...Object.keys(sources.parts),...Object.keys(compare?.parts||{})])
  if(file.group==='parts')names.add(file.key)
  const exists=templateText(sources,file)!==undefined
  const invalid=!name.endsWith('.html')||name.split('/').some(segment=>!segment||segment==='.'||segment==='..'||/[\\?#\x00-\x1f\x7f-\x9f]/.test(segment))
  const duplicate=Object.hasOwn(sources.parts,name)
  function remove(){
    if(!window.confirm(t('theme_remove_template')))return
    change(file)
    if(file.group==='parts'&&compare?.parts[file.key]===undefined)select({group:'layouts',key:'home'})
  }
  function add(){
    const next:Template={group:'parts',key:name}
    change(next,'');select(next);setName('')
  }
  return <div className="min-w-0 space-y-3">
    <p className="admin-muted text-sm">{t('theme_templates_help')}</p>
    <div className="flex flex-wrap items-end gap-2">
      <label className="min-w-0 flex-1 space-y-1 text-sm"><span>{t('theme_template_file')}</span>
        <select className={input} dir="ltr" value={templatePath(file)} onChange={e=>{
          const path=e.target.value
          const layout=layouts.find(key=>path==='layouts/'+key+'.html')
          select(layout?{group:'layouts',key:layout}:{group:'parts',key:path.slice('parts/'.length)})
        }}>
          <optgroup label={t('theme_layouts')}>{layouts.map(key=><option key={key} value={'layouts/'+key+'.html'}>{t('theme_layout_'+key)} · layouts/{key}.html{sources.layouts[key]===undefined?' · '+t('theme_fallback'):''}</option>)}</optgroup>
          {names.size>0&&<optgroup label={t('theme_parts')}>{Array.from(names).map(key=><option key={key} value={'parts/'+key}>parts/{key}</option>)}</optgroup>}
        </select>
      </label>
      {exists?<button type="button" className={secondary} disabled={readonly} onClick={remove}>{t('remove')}</button>
        :file.group==='layouts'?<button type="button" className={secondary} disabled={readonly} onClick={()=>change(file,sources['body.html'])}>{t('theme_add_layout')}</button>
        :<button type="button" className={secondary} disabled={readonly} onClick={()=>change(file,compare?.parts[file.key]??'')}>{t('theme_copy_part')}</button>}
    </div>
    {file.group==='parts'&&exists&&<code dir="ltr" className="block break-all text-sm">{'{% include '+JSON.stringify(templatePath(file))+' %}'}</code>}
    {!readonly&&<div className="flex flex-wrap items-end gap-2">
      <label className="min-w-0 flex-1 space-y-1 text-sm"><span>{t('theme_part_name')}</span>
        <input className={input} dir="ltr" placeholder="card.html" value={name} onChange={e=>setName(e.target.value)}/>
      </label>
      <button type="button" disabled={invalid||duplicate} className={secondary} onClick={add}>{t('theme_add_part')}</button>
    </div>}
    {name&&(invalid||duplicate)&&<p className="admin-muted text-sm" role="status">{t(duplicate?'theme_duplicate_part':'theme_invalid_part')}</p>}
  </div>
}
