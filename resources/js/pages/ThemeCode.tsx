// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef} from 'react'
import {EditorView,basicSetup} from 'codemirror'
import {EditorState,Compartment} from '@codemirror/state'
import {html} from '@codemirror/lang-html'
import {css} from '@codemirror/lang-css'
import {javascript} from '@codemirror/lang-javascript'

export function language(file:string){
  if(file.endsWith('.html'))return html()
  if(file.endsWith('.css'))return css()
  return javascript(file.endsWith('.json')?{typescript:false}:undefined)
}
export const appearance=EditorView.theme({
  '&':{fontSize:'14px',minHeight:'16rem',border:'1px solid var(--admin-field-line)',borderRadius:'0.5rem',overflow:'hidden'},
  '.cm-scroller':{overflow:'auto',maxHeight:'65vh',fontFamily:'Vazirmatn, ui-monospace, monospace'},
  '.cm-content':{minHeight:'16rem',padding:'0.5rem 0'},
  '&.cm-focused':{outline:'2px solid var(--admin-focus)',outlineOffset:'1px'}
})
export default function ThemeCode({file,value,change,readonly=false,label}:{file:string;value:string;change:(s:string)=>void;readonly?:boolean;label:string}){
  const parent=useRef<HTMLDivElement>(null),editor=useRef<EditorView|null>(null),current=useRef(change),readMode=useRef(new Compartment())
  current.current=change
  useEffect(()=>{
    const view=new EditorView({doc:value,parent:parent.current!,extensions:[basicSetup,language(file),appearance,readMode.current.of([EditorState.readOnly.of(readonly),EditorView.editable.of(!readonly)]),EditorView.contentAttributes.of({'aria-label':label,dir:'ltr'}),EditorView.updateListener.of(update=>{if(update.docChanged)current.current(update.state.doc.toString())})]})
    editor.current=view
    return()=>{editor.current=null;view.destroy()}
  },[file,label])
  useEffect(()=>{const view=editor.current;if(view&&view.state.doc.toString()!==value)view.dispatch({changes:{from:0,to:view.state.doc.length,insert:value}})},[value])
  useEffect(()=>{editor.current?.dispatch({effects:readMode.current.reconfigure([EditorState.readOnly.of(readonly),EditorView.editable.of(!readonly)])})},[readonly])
  return <div ref={parent} dir="ltr" className="min-w-0"/>
}
