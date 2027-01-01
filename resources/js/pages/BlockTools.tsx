// SPDX-License-Identifier: MPL-2.0
import {useState} from 'react'
import type {Editor, JSONContent} from '@tiptap/core'
import {NodeSelection, type Command} from '@tiptap/pm/state'
import {addRowAfter, addColumnAfter, deleteRow, deleteColumn, deleteTable, toggleHeaderRow, isInTable} from '@tiptap/pm/tables'
import {Plus, Table2, CodeXml, ListTree, Images, MousePointerClick, ImagePlus, type LucideIcon} from 'lucide-react'
import {inputClass} from '../components/admin'
import {insertBlocks,type ImageMode} from './document-blocks'

type Props={editor:Editor;t:(key:string)=>string;openPicker?:(mode:ImageMode)=>void}
function initialTable():JSONContent{
  const row=(type:string)=>({type:'tableRow',content:[1,2].map(()=>({type,content:[{type:'paragraph'}]}))})
  return {type:'table',content:[row('tableHeader'),row('tableCell')]}
}

function ButtonForm({editor,t,editing,close}:Props&{editing:boolean;close:()=>void}){
  const attrs=editing?editor.getAttributes('button'):{}
  const [label,setLabel]=useState<string>(attrs.label||'')
  const [href,setHref]=useState<string>(attrs.href||'')
  return <form className="flex w-full flex-wrap items-end gap-2 p-1 text-sm" onSubmit={e=>{
    e.preventDefault()
    if(editing)editor.chain().focus().updateAttributes('button',{href,label}).run()
    else insertBlocks(editor,[{type:'button',attrs:{href,label}}])
    close()
  }}>
    <label className="min-w-0 flex-1 basis-32">{t('block_button_label')}<input className={inputClass} autoFocus required dir="auto" value={label} onChange={e=>setLabel(e.target.value)}/></label>
    <label className="min-w-0 flex-1 basis-40">{t('link_url')}<input className={inputClass} required dir="ltr" value={href} onChange={e=>setHref(e.target.value)}/></label>
    <button className="editorial-tool" disabled={!label.trim()||!href.trim()}>{t('save')}</button>
    <button type="button" className="editorial-tool" onClick={close}>{t('close')}</button>
  </form>
}

export function BlockTools({editor,openPicker,t}:Props){
  const [mode,setMode]=useState<'insert'|'button'|'edit'|null>(null)
  const {selection}=editor.state
  const selected=selection instanceof NodeSelection ? selection.node : null
  const gallery=selection.$from.parent.type.name==='gallery'
  const tool=(label:string,fn:()=>void,Icon?:LucideIcon)=><button type="button" className="editorial-tool text-sm" key={label} data-block-action={label}
    onMouseDown={e=>e.preventDefault()} onClick={()=>{setMode(null);fn()}}>{Icon&&<Icon aria-hidden size={16}/>}{t(label)}</button>
  const tableTool=(label:string,command:Command)=>tool(label,()=>{
    command(editor.state,editor.view.dispatch)
    editor.view.focus()
  })
  const insert=(node:JSONContent)=>()=>insertBlocks(editor,[node])
  return <>
    <button type="button" className="editorial-tool text-sm" aria-expanded={mode==='insert'} data-block-action="insert"
      onMouseDown={e=>e.preventDefault()} onClick={()=>setMode(mode==='insert'?null:'insert')}><Plus size={16} aria-hidden/>{t('block_insert')}</button>
    {mode==='insert'&&<div className="flex w-full flex-wrap gap-1" role="group" aria-label={t('block_insert')}>
      {tool('block_table',insert(initialTable()),Table2)}
      {tool('block_code',insert({type:'codeBlock',attrs:{dir:'ltr'}}),CodeXml)}
      {tool('block_contents',insert({type:'tableOfContents'}),ListTree)}
      {openPicker&&tool('block_captioned_image',()=>openPicker('single'),ImagePlus)}
      {openPicker&&tool('block_gallery',()=>openPicker('gallery'),Images)}
      {tool('block_button',()=>setMode('button'),MousePointerClick)}
    </div>}
    {(mode==='button'||(mode==='edit'&&selected?.type.name==='button'))&&<ButtonForm key={selection.from} editing={mode==='edit'} editor={editor} t={t} close={()=>setMode(null)}/>}
    {mode===null&&selected?.type.name==='button'&&tool('block_edit_button',()=>setMode('edit'))}
    {mode===null&&selected?.type.name==='sharedBlock'&&tool('block_detach',()=>{
      editor.chain().focus().insertContentAt({from:selection.from,to:selection.to},selected.attrs.snapshot.content).run()
    })}
    {selected?.type.name==='mediaReference'&&<div className="flex w-full flex-wrap items-center gap-2 text-sm">
      <label className="flex flex-1 basis-48 items-center gap-2">{t('block_caption')}
        <input key={selection.from} className={inputClass} dir="auto" value={selected.attrs.caption||''} onChange={e=>{
          editor.view.dispatch(editor.state.tr.setNodeAttribute(selection.from,'caption',e.target.value))
        }}/>
      </label>
      {gallery&&openPicker&&tool('block_add_image',()=>openPicker('append'),ImagePlus)}
    </div>}
    {mode===null&&isInTable(editor.state)&&<div className="flex w-full flex-wrap gap-1">
      {tableTool('block_add_row',addRowAfter)}
      {tableTool('block_add_column',addColumnAfter)}
      {tableTool('block_toggle_header',toggleHeaderRow)}
    </div>}
    {mode===null&&isInTable(editor.state)&&<div className="editorial-table-delete flex w-full flex-wrap gap-2 border-t border-slate-200 pt-2">
      {tableTool('block_delete_row',deleteRow)}
      {tableTool('block_delete_column',deleteColumn)}
      {tableTool('block_delete_table',deleteTable)}
    </div>}
  </>
}
