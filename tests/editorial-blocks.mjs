// SPDX-License-Identifier: MPL-2.0
// node --test tests/editorial-blocks.mjs (repository Node.js pin).
import assert from 'node:assert/strict'
import {test} from 'node:test'
import {Editor} from '@tiptap/core'
import StarterKit from '@tiptap/starter-kit'
import {addRowAfter,addColumnAfter,deleteColumn,deleteRow,toggleHeaderRow,tableEditing} from '@tiptap/pm/tables'
import {documentBlocks,mediaReference,editorJSON,documentJSON,insertBlocks,insertImage} from '../resources/js/pages/document-blocks.ts'

function open(content=[{type:'paragraph'}]){
  const editor=new Editor({element:null,extensions:[StarterKit,mediaReference,...documentBlocks(key=>key)],
    content:editorJSON({type:'doc',content}),textDirection:'auto',enableContentCheck:true})
  // Unmounted editors don't install extension plugins automatically.
  const shared=editor.extensionManager.extensions.find(ex=>ex.name==='sharedBlock')
  editor.registerPlugin(shared.config.addProseMirrorPlugins()[0])
  editor.registerPlugin(tableEditing())
  return editor
}
const snapshot=editor=>JSON.parse(JSON.stringify(documentJSON(editor.getJSON())))
const image={mediaId:'10000000-0000-4000-8000-000000000004',sourceRevision:'10000000-0000-4000-8000-000000000005',alt:'Picture'}

test('table commands retain rectangular rows and export paragraph cells without plugin metadata',()=>{
  const editor=open()
  const row=type=>({type:'tableRow',content:[1,2].map(()=>({type,content:[{type:'paragraph'}]}))})
  insertBlocks(editor,[{type:'table',content:[row('tableHeader'),row('tableCell')]}])
  const run=fn=>assert.ok(fn(editor.state,editor.view.dispatch))
  run(addColumnAfter)
  run(addRowAfter)
  const rows=snapshot(editor).content[0].content
  assert.equal(rows.length,3)
  for(const row of rows){
    assert.equal(row.content.length,3)
    for(const cell of row.content){
      assert.deepEqual(cell.attrs,{dir:'auto'})
      assert.equal(cell.content[0].type,'paragraph')
    }
  }
  run(toggleHeaderRow)
  run(deleteRow)
  run(deleteColumn)
  insertBlocks(editor,[{type:'codeBlock',attrs:{dir:'ltr'}}])
  editor.view.dispatch(editor.state.tr.insertText('  <tag>\n&'))
  insertBlocks(editor,[{type:'button',attrs:{label:'Next',href:'../next'}}])
  const doc=snapshot(editor)
  assert.deepEqual(doc.content.map(n=>n.type),['table','codeBlock','button'])
  assert.equal(doc.content[0].content.length,2)
  assert.equal(doc.content[0].content[0].content.length,2)
  assert.equal(doc.content[1].content[0].text,'  <tag>\n&')
  assert.deepEqual(snapshot(open(doc.content)),doc)
})

test('a gallery keeps each exact image, caption and alternative text across edits',()=>{
  const editor=open()
  insertImage(editor,image,'single')
  for(const mode of ['gallery','append']){
    insertImage(editor,{...image,alt:mode},mode)
    const {selection,tr}=editor.state
    assert.equal(selection.node.type.name,'mediaReference')
    editor.view.dispatch(tr.setNodeAttribute(selection.from,'caption','زیرنویس '+mode))
  }
  insertBlocks(editor,[{type:'tableOfContents'}])
  const doc=snapshot(editor)
  assert.deepEqual(doc.content.map(n=>n.type),['mediaReference','gallery','tableOfContents'])
  assert.deepEqual(doc.content[1].content.map(n=>n.attrs),['gallery','append'].map(alt=>({
    ...image,dir:'auto',alt,caption:'زیرنویس '+alt
  })))
  assert.deepEqual(snapshot(open(doc.content)),doc)
})

test('a linked snapshot survives editor defaults unchanged until explicitly detached',()=>{
  const linked={type:'sharedBlock',attrs:{blockId:image.mediaId,revisionId:image.sourceRevision},
    content:[{type:'mediaReference',attrs:image},{type:'heading',attrs:{level:2},content:[{type:'text',text:'عنوان'}]}]}
  const editor=open()
  insertBlocks(editor,[linked])
  assert.deepEqual(snapshot(editor).content,[linked])
  const unchanged=editor.getJSON()
  editor.commands.toggleBold()
  assert.deepEqual(editor.getJSON(),unchanged)
  insertBlocks(editor,[{type:'paragraph'}])
  editor.view.dispatch(editor.state.tr.insertText('Other text'))
  assert.deepEqual(snapshot(editor).content[0],linked)
  assert.deepEqual(snapshot(open(snapshot(editor).content)).content[0],linked)
  editor.commands.setNodeSelection(0)
  const {node,from,to}=editor.state.selection
  editor.commands.insertContentAt({from,to},node.attrs.snapshot.content)
  assert.deepEqual(snapshot(editor).content.map(n=>n.type),['mediaReference','heading','paragraph'])
})
