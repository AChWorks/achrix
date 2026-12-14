// SPDX-License-Identifier: MPL-2.0
import {useEffect, useState} from 'react'
import {Node, mergeAttributes, type JSONContent} from '@tiptap/core'
import {useEditor, EditorContent} from '@tiptap/react'
import StarterKit from '@tiptap/starter-kit'
import type {MediaItem} from './Editorial'
import type {Workspace} from '../workspace'

type Props={initial:JSONContent; editable:boolean; direction:string; context:Workspace; revision?:{content_id:string;revision_id:string}; selected:MediaItem|null; selectedAlt:string; clearSelection:()=>void; onUpdate:(value:JSONContent)=>void; onInvalid:()=>void; t:(key:string)=>string}
export default function RichDocument(p:Props){
  const [link,setLink]=useState('')
  const [showLink,setShowLink]=useState(false)
  const [version,setVersion]=useState(0)
  const mediaNode=Node.create({
    name:'mediaReference',group:'block',atom:true,selectable:true,draggable:true,
    addAttributes(){return {
      mediaId:{default:null,parseHTML:element=>element.getAttribute('data-media-id'),renderHTML:attrs=>({'data-media-id':attrs.mediaId})},
      sourceRevision:{default:null,parseHTML:element=>element.getAttribute('data-source-revision'),renderHTML:attrs=>({'data-source-revision':attrs.sourceRevision})},
      alt:{default:'',parseHTML:element=>element.getAttribute('data-alt')||'',renderHTML:attrs=>({'data-alt':attrs.alt})},
    }},
    parseHTML(){return [{tag:'figure[data-media-id][data-source-revision]'}]},
    renderHTML({node,HTMLAttributes}){return ['figure',mergeAttributes(HTMLAttributes),['figcaption',{},node.attrs.alt]]},
    addNodeView(){return ({node})=>{
      const figure=document.createElement('figure');figure.className='editorial-media'
      const image=document.createElement('img');image.alt=String(node.attrs.alt??'');image.loading='lazy';image.draggable=false
      const caption=document.createElement('figcaption');caption.textContent=image.alt
      figure.append(image,caption)
      const url=new URL(p.context.management_address)
      if(p.context.selected_site)url.searchParams.set('site',p.context.selected_site)
      url.searchParams.set('action',p.context.can_media?'media-image':'revision-image')
      url.searchParams.set('media',String(node.attrs.mediaId));url.searchParams.set('source',String(node.attrs.sourceRevision))
      if(!p.context.can_media&&p.revision){url.searchParams.set('content',p.revision.content_id);url.searchParams.set('revision',p.revision.revision_id)}
      if(p.context.can_media||p.revision)image.src=url.toString()
      image.addEventListener('error',()=>{image.remove();caption.textContent=p.t('media_unavailable')+' · '+caption.textContent})
      return {dom:figure}
    }}
  })
  const editor=useEditor({
    extensions:[StarterKit.configure({code:false,codeBlock:false,strike:false,underline:false,horizontalRule:false,link:{openOnClick:false,autolink:false,HTMLAttributes:{target:null,rel:null,class:null}}}),mediaNode],
    content:p.initial,editable:p.editable,enableContentCheck:true,textDirection:'auto',
    editorProps:{attributes:{class:'editorial-document',role:'textbox','aria-label':p.t('document'),'aria-multiline':'true'}},
    onUpdate:({editor})=>p.onUpdate(editor.getJSON()),
    onTransaction:()=>setVersion(v=>v+1),
    onContentError:()=>p.onInvalid(),
  })
  useEffect(()=>{editor?.setEditable(p.editable,false)},[editor,p.editable])
  useEffect(()=>{if(editor&&p.selected&&p.editable){editor.chain().focus().insertContent({type:'mediaReference',attrs:{mediaId:p.selected.media_id,sourceRevision:p.selected.source_id,alt:p.selectedAlt}}).run();p.clearSelection()}},[editor,p.selected,p.selectedAlt,p.editable])
  if(!editor)return <p role="status">{p.t('loading_editorial')}</p>
  const button=(label:string,active:boolean,action:()=>void)=><button type="button" key={label} aria-pressed={active} className={'editorial-tool '+(active?'editorial-tool-active':'')} onMouseDown={e=>e.preventDefault()} onClick={action}>{p.t(label)}</button>
  return <div dir={p.direction} data-editor-state={version} className="min-w-0 overflow-hidden rounded-xl border border-slate-200 bg-white">
    {p.editable&&<div className="sticky top-0 z-10 flex flex-wrap items-center gap-1 border-b border-slate-200 bg-slate-50 p-2" role="group" aria-label={p.t('formatting')}>
      {button('paragraph',editor.isActive('paragraph'),()=>editor.chain().focus().setParagraph().run())}
      {([2,3,4] as const).map(level=>button('heading_'+level,editor.isActive('heading',{level}),()=>editor.chain().focus().toggleHeading({level}).run()))}
      {button('bold',editor.isActive('bold'),()=>editor.chain().focus().toggleBold().run())}
      {button('italic',editor.isActive('italic'),()=>editor.chain().focus().toggleItalic().run())}
      {button('bullet_list',editor.isActive('bulletList'),()=>editor.chain().focus().toggleBulletList().run())}
      {button('ordered_list',editor.isActive('orderedList'),()=>editor.chain().focus().toggleOrderedList().run())}
      {button('quote',editor.isActive('blockquote'),()=>editor.chain().focus().toggleBlockquote().run())}
      {button('insert_link',editor.isActive('link'),()=>{setLink(editor.getAttributes('link').href||'');setShowLink(true)})}
      {button('undo',false,()=>editor.chain().focus().undo().run())}
      {button('redo',false,()=>editor.chain().focus().redo().run())}
      {showLink&&<form className="flex w-full flex-wrap gap-2 p-1" onSubmit={e=>{e.preventDefault();if(link)editor.chain().focus().extendMarkRange('link').setLink({href:link}).run();else editor.chain().focus().unsetLink().run();setShowLink(false)}}>
        <label className="flex flex-1 items-center gap-2 text-sm">{p.t('link_url')}<input dir="ltr" autoFocus className="min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1" value={link} onChange={e=>setLink(e.target.value)}/></label>
        <button className="editorial-tool">{p.t('save')}</button><button type="button" className="editorial-tool" onClick={()=>setShowLink(false)}>{p.t('close')}</button>
      </form>}
    </div>}
    <EditorContent editor={editor}/>
  </div>
}
