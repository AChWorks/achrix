// SPDX-License-Identifier: MPL-2.0
import {Node, type Editor, type JSONContent} from '@tiptap/core'
import {NodeSelection,Plugin} from '@tiptap/pm/state'
import {goToNextCell, tableEditing} from '@tiptap/pm/tables'

// Keep the exact pinned JSON alongside the editor projection. Defaults added by
// ProseMirror (dir, null attributes, etc.) must never change a linked revision.
export function editorJSON(node:JSONContent):JSONContent {
  if(node.type==='sharedBlock')return {...node,attrs:{...node.attrs,snapshot:node}}
  return node.content ? {...node,content:node.content.map(editorJSON)} : node
}
export function documentJSON(node:JSONContent):JSONContent {
  if(node.type==='sharedBlock'&&node.attrs?.snapshot)return node.attrs.snapshot
  if(node.type==='tableCell'||node.type==='tableHeader'){
    // The table plugin needs its span and sizing defaults internally. Our
    // rectangular cells carry only direction and paragraph content.
    return {...node,attrs:{dir:node.attrs?.dir}}
  }
  return node.content ? {...node,content:node.content.map(documentJSON)} : node
}

const tableRoles:Record<string,string>={table:'table',tableRow:'row',tableHeader:'header_cell',tableCell:'cell'}
const table=Node.create({
  name:'table',group:'block',content:'tableRow+',isolating:true,
  extendNodeSchema(node){return {tableRole:tableRoles[node.name]}},
  parseHTML(){return [{tag:'table'}]},
  renderHTML({HTMLAttributes}){return ['table',HTMLAttributes,['tbody',0]]},
  addProseMirrorPlugins(){return [tableEditing()]},
  addKeyboardShortcuts(){
    const move=(step:1|-1)=>()=>goToNextCell(step)(this.editor.state,this.editor.view.dispatch)
    return {Tab:move(1),'Shift-Tab':move(-1)}
  }
})
const row=Node.create({
  name:'tableRow',content:'(tableHeader|tableCell)+',
  parseHTML(){return [{tag:'tr'}]},
  renderHTML({HTMLAttributes}){return ['tr',HTMLAttributes,0]}
})
function cell(name:string,tag:string){
  return Node.create({
    name,content:'paragraph+',isolating:true,
    addAttributes(){return {
      colspan:{default:1,rendered:false,parseHTML:()=>1},
      rowspan:{default:1,rendered:false,parseHTML:()=>1},
      colwidth:{default:null,rendered:false,parseHTML:()=>null},
    }},
    parseHTML(){return [{tag}]},
    renderHTML({HTMLAttributes}){return [tag,HTMLAttributes,0]}
  })
}

export const mediaReference=Node.create({
  name:'mediaReference',group:'block',atom:true,selectable:true,draggable:true,
  addAttributes(){return {
    mediaId:{default:null,parseHTML:element=>element.getAttribute('data-media-id'),renderHTML:attrs=>({'data-media-id':attrs.mediaId})},
    sourceRevision:{default:null,parseHTML:element=>element.getAttribute('data-source-revision'),renderHTML:attrs=>({'data-source-revision':attrs.sourceRevision})},
    caption:{default:null,parseHTML:element=>element.getAttribute('data-caption'),renderHTML:attrs=>({'data-caption':attrs.caption})},
    alt:{default:'',parseHTML:element=>element.getAttribute('data-alt')||'',renderHTML:attrs=>({'data-alt':attrs.alt})},
  }},
  parseHTML(){return [{tag:'figure[data-media-id][data-source-revision]'}]},
  renderHTML({node,HTMLAttributes}){return ['figure',HTMLAttributes,['figcaption',{},node.attrs.caption||'']]},
})

const gallery=Node.create({
  name:'gallery',group:'block',content:'mediaReference+',isolating:true,
  parseHTML(){return [{tag:'div.achrix-gallery'}]},
  renderHTML({HTMLAttributes}){return ['div',{...HTMLAttributes,class:'achrix-gallery'},0]}
})

const button=Node.create({
  name:'button',group:'block',atom:true,
  addAttributes(){return {
    href:{default:'',parseHTML:el=>el.dataset.href,renderHTML:attrs=>({'data-href':attrs.href})},
    label:{default:'',parseHTML:el=>el.textContent,rendered:false},
  }},
  // The editing surface must not navigate, including on pasted content.
  parseHTML(){return [{tag:'div.achrix-button[data-href]'}]},
  renderHTML({node,HTMLAttributes}){return ['div',{...HTMLAttributes,class:'achrix-button'},String(node.attrs.label)]}
})

export function documentBlocks(t:(key:string)=>string){
  const outline=Node.create({
    name:'tableOfContents',group:'block',atom:true,
    parseHTML(){return [{tag:'nav.achrix-contents'}]},
    renderHTML({HTMLAttributes}){return ['nav',{...HTMLAttributes,class:'achrix-contents'},t('block_contents')]},
    addNodeView(){return ({node,editor})=>{
      const dom=document.createElement('nav')
      dom.className='achrix-contents'
      dom.dir=node.attrs.dir||'auto'
      const list=document.createElement('ol')
      dom.append(t('block_contents'),list)
      const refresh=()=>{
        const items:HTMLElement[]=[]
        editor.state.doc.descendants(heading=>{
          if(heading.type.name!=='heading')return
          const title=heading.textBetween(0,heading.content.size,'',' ').trim()
          if(title){
            const item=document.createElement('li')
            item.textContent=title
            items.push(item)
          }
          return false
        })
        list.replaceChildren(...items)
      }
      refresh()
      editor.on('update',refresh)
      return {dom,destroy(){editor.off('update',refresh)}}
    }}
  })
  const shared=Node.create({
    name:'sharedBlock',group:'block',atom:true,isolating:true,content:'block+',
    addAttributes(){return {snapshot:{rendered:false},blockId:{rendered:false},revisionId:{rendered:false}}},
    // A ProseMirror atom alone does not stop a range-formatting command from
    // changing its descendants. Never present a change that won't be saved.
    addProseMirrorPlugins(){
      const checked=new WeakSet()
      return [new Plugin({filterTransaction(tr){
        if(!tr.docChanged)return true
        let valid=true
        tr.doc.descendants(node=>{
          if(!valid)return false
          if(node.type.name!=='sharedBlock')return
          if(!checked.has(node)){
            if(!node.attrs.snapshot||!node.content.eq(node.type.schema.nodeFromJSON(node.attrs.snapshot).content))valid=false
            else checked.add(node)
          }
          return false
        })
        return valid
      }})]
    },
    renderHTML({HTMLAttributes}){return ['div',{...HTMLAttributes,class:'editorial-shared',contenteditable:'false',
      role:'group','aria-label':t('block_linked')},['div',{},0]]}
  })
  return [table,row,cell('tableHeader','th'),cell('tableCell','td'),gallery,button,outline,shared]
}

// Insert beside a selected block or gallery (not in place of its selected
// image), and outside a table cell where only paragraphs can be inserted.
function insertPosition(editor:Editor){
  const selection=editor.state.selection, {$from}=selection
  for(let depth=$from.depth;depth>0;depth--){
    if(['gallery','table','sharedBlock'].includes($from.node(depth).type.name))return $from.after(depth)
  }
  return selection instanceof NodeSelection ? selection.to : {from:selection.from,to:selection.to}
}
export function insertBlocks(editor:Editor,content:JSONContent[]){
  editor.chain().focus().insertContentAt(insertPosition(editor),content.map(editorJSON)).run()
}

export type ImageMode='single'|'gallery'|'append'
export function insertImage(editor:Editor,attrs:Record<string,string>,mode:ImageMode){
  const {state,schema,view}=editor
  const image=schema.node('mediaReference',attrs)
  const {$from}=state.selection
  const tr=state.tr
  if(mode==='append'&&$from.parent.type.name==='gallery'){
    tr.insert($from.end(),image)
  }else{
    const pos=insertPosition(editor)
    const block=mode==='gallery'?schema.node('gallery',null,image):image
    if(typeof pos==='number')tr.insert(pos,block)
    else tr.replaceSelectionWith(block,false)
  }
  // Select the inserted image so its caption and gallery controls are ready.
  tr.doc.descendants((child,pos)=>{
    if(child===image)tr.setSelection(NodeSelection.create(tr.doc,pos))
  })
  view.dispatch(tr.scrollIntoView())
  editor.commands.focus()
}
