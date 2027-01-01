// SPDX-License-Identifier: MPL-2.0
import {useEffect, useLayoutEffect, useRef, useState} from 'react'
import {ImagePlus, Bold, Heading2, Heading3, Heading4, Italic, Link as LinkIcon, List, ListOrdered, Pilcrow, Quote, Redo2, Undo2, type LucideIcon} from 'lucide-react'
import {BlockTools} from './BlockTools'
import {mediaReference,documentBlocks,documentJSON,editorJSON,insertBlocks,insertImage,type ImageMode} from './document-blocks'
import {action} from '../workspace'
import {inputClass} from '../components/admin'
import type {JSONContent} from '@tiptap/core'
import {useEditor, EditorContent} from '@tiptap/react'
import StarterKit from '@tiptap/starter-kit'
import type {MediaItem} from '../components/media'
import type {Workspace} from '../workspace'

type Props={openPicker:()=>void;initial:JSONContent; editable:boolean; direction:string; context:Workspace; revision?:{content_id:string;revision_id:string}; selected:MediaItem|null; selectedAlt:string; clearSelection:()=>void; onUpdate:(value:JSONContent)=>void; onInvalid:()=>void; t:(key:string)=>string}
export default function RichDocument(p:Props){
  const [link,setLink]=useState('')
  const [showLink,setShowLink]=useState(false)
  const [initial]=useState(()=>editorJSON(p.initial))
  const [version,setVersion]=useState(0)
  const imageMode=useRef<ImageMode>('single')
  function pick(mode:ImageMode){imageMode.current=mode;p.openPicker()}
  const mediaNode=mediaReference.extend({
    addNodeView(){return ({node})=>{
      const figure=document.createElement('figure');figure.className='editorial-media';figure.dir=node.attrs.dir||'auto'
      const image=document.createElement('img');image.alt=String(node.attrs.alt??'');image.loading='lazy';image.draggable=false
      const caption=document.createElement('figcaption')
      const showCaption=(text:string)=>{caption.textContent=image.parentNode?text||'':p.t('media_unavailable')+' · '+(text||image.alt)}
      figure.append(image,caption)
      showCaption(node.attrs.caption)
      const params={media:String(node.attrs.mediaId),source:String(node.attrs.sourceRevision)}
      if(p.context.can_select_media)image.src=action(p.context,'media-image',params)
      else if(p.revision)image.src=action(p.context,'revision-image',{...params,content:p.revision.content_id,revision:p.revision.revision_id})
      image.addEventListener('error',()=>{image.remove();showCaption(caption.textContent||'')})
      return {dom:figure,update(next){
        if(next.attrs.mediaId!==node.attrs.mediaId||next.attrs.sourceRevision!==node.attrs.sourceRevision)return false
        figure.dir=next.attrs.dir||'auto'
        image.alt=next.attrs.alt||''
        showCaption(next.attrs.caption)
        return true
      }}
    }}
  })
  const editor=useEditor({
    extensions:[StarterKit.configure({code:false,strike:false,underline:false,horizontalRule:false,link:{openOnClick:false,autolink:false,HTMLAttributes:{target:null,rel:null,class:null}}}),mediaNode,...documentBlocks(p.t)],
    content:initial,editable:p.editable,enableContentCheck:true,textDirection:'auto',
    editorProps:{attributes:{class:'editorial-document','data-hint':p.t('editor_start_writing'),'aria-placeholder':p.t('editor_start_writing'),role:'textbox','aria-label':p.t('document'),'aria-multiline':'true'}},
    onUpdate:({editor})=>p.onUpdate(documentJSON(editor.getJSON())),
    onTransaction:()=>setVersion(v=>v+1),
    onContentError:()=>p.onInvalid(),
  })
  useEffect(()=>{editor?.setEditable(p.editable,false)},[editor,p.editable])
  useEffect(()=>{
    if(!editor||!p.editable)return
    function insert(event:Event){
      const blocks=(event as CustomEvent<JSONContent[]>).detail
      if(editor&&Array.isArray(blocks)&&blocks.length)insertBlocks(editor,blocks)
    }
    window.addEventListener('achrix-insert',insert)
    return ()=>window.removeEventListener('achrix-insert',insert)
  },[editor,p.editable])
  // Commit the new selection before the picker exposes the caption input again.
  useLayoutEffect(()=>{
    if(editor&&p.selected&&p.editable){
      insertImage(editor,{mediaId:p.selected.media_id,sourceRevision:p.selected.source_id,alt:p.selectedAlt},imageMode.current)
      editor.view.focus()
      imageMode.current='single'
      p.clearSelection()
    }
  },[editor,p.selected,p.selectedAlt,p.editable])
  if(!editor)return <p role="status">{p.t('loading_editorial')}</p>
  const button=(label:string,Icon:LucideIcon,active:boolean|undefined,execute:()=>void)=><button type="button" key={label} aria-label={p.t(label)} title={p.t(label)} disabled={label==='undo'?!editor.can().undo():label==='redo'?!editor.can().redo():false} aria-pressed={active} className={'editorial-tool '+(active?'editorial-tool-active':'')} onMouseDown={e=>e.preventDefault()} onClick={execute}><Icon size={18} strokeWidth={1.8} aria-hidden="true"/></button>
  return <div data-editor-state={version} className="min-w-0">
    {p.editable&&<div className="editorial-toolbar" role="group" aria-label={p.t('formatting')}>
      <div className="editorial-tool-group">
        {button('paragraph',Pilcrow,editor.isActive('paragraph'),()=>editor.chain().focus().setParagraph().run())}
        {([2,3,4] as const).map(level=>button('heading_'+level,({2:Heading2,3:Heading3,4:Heading4})[level],editor.isActive('heading',{level}),()=>editor.chain().focus().toggleHeading({level}).run()))}
      </div>
      <div className="editorial-tool-group">
        {button('bold',Bold,editor.isActive('bold'),()=>editor.chain().focus().toggleBold().run())}
        {button('italic',Italic,editor.isActive('italic'),()=>editor.chain().focus().toggleItalic().run())}
        {button('insert_link',LinkIcon,editor.isActive('link'),()=>{setLink(editor.getAttributes('link').href||'');setShowLink(true)})}
      </div>
      <div className="editorial-tool-group">
        {button('bullet_list',List,editor.isActive('bulletList'),()=>editor.chain().focus().toggleBulletList().run())}
        {button('ordered_list',ListOrdered,editor.isActive('orderedList'),()=>editor.chain().focus().toggleOrderedList().run())}
        {button('quote',Quote,editor.isActive('blockquote'),()=>editor.chain().focus().toggleBlockquote().run())}
      </div>
      <div className="editorial-tool-group">
        {button('undo',Undo2,undefined,()=>editor.chain().focus().undo().run())}
        {button('redo',Redo2,undefined,()=>editor.chain().focus().redo().run())}
      </div>
      <BlockTools editor={editor} t={p.t} openPicker={p.context.can_select_media?pick:undefined}/>
      {p.context.can_select_media&&<button type="button" className="editorial-tool editorial-insert" onMouseDown={e=>e.preventDefault()} aria-haspopup="dialog" onClick={()=>pick('single')}>
        <ImagePlus size={18} aria-hidden="true"/>{p.t('insert_media')}
      </button>}
      {showLink&&<form className="flex w-full flex-wrap gap-2 p-1" onSubmit={e=>{e.preventDefault();if(link)editor.chain().focus().extendMarkRange('link').setLink({href:link}).run();else editor.chain().focus().unsetLink().run();setShowLink(false)}}>
        <label className="min-w-0 basis-48 grow text-sm">{p.t('link_url')}<input dir="ltr" autoFocus className={inputClass} value={link} onChange={e=>setLink(e.target.value)}/></label>
        <button className="editorial-tool">{p.t('save')}</button><button type="button" className="editorial-tool" onClick={()=>setShowLink(false)}>{p.t('close')}</button>
      </form>}
    </div>}
    <EditorContent className={editor.isEmpty?'editorial-empty':''} dir={editor.isEmpty&&p.direction==='auto'?undefined:p.direction} editor={editor}/>
  </div>
}
