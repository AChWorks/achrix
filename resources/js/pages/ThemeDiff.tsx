// SPDX-License-Identifier: MPL-2.0
import {useEffect,useRef} from 'react'
import {EditorView,basicSetup} from 'codemirror'
import {EditorState} from '@codemirror/state'
import {MergeView} from '@codemirror/merge'
import {language,appearance} from './ThemeCode'
export default function ThemeDiff({file,left,right,leftLabel,rightLabel}:{file:string;left:string;right:string;leftLabel:string;rightLabel:string}){
  const parent=useRef<HTMLDivElement>(null)
  useEffect(()=>{
    const extensions=(label:string)=>[basicSetup,language(file),appearance,EditorState.readOnly.of(true),EditorView.editable.of(false),EditorView.contentAttributes.of({'aria-label':label,dir:'ltr'})]
    const view=new MergeView({parent:parent.current!,a:{doc:left,extensions:extensions(leftLabel)},b:{doc:right,extensions:extensions(rightLabel)},highlightChanges:true})
    return()=>view.destroy()
  },[file,left,right,leftLabel,rightLabel])
  return <div dir="ltr" ref={parent} className="min-w-0 overflow-x-auto"/>
}
