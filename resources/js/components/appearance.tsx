// SPDX-License-Identifier: MPL-2.0
import {useId} from 'react'
import {inputClass,secondary} from './admin'
import type {Translate} from '../language'

// Editing one field must not round JSON numbers in other settings. The input
// is already valid JSON. Split only at top-level commas outside strings, so
// nested section data and escaped keys retain their original source text.
export function updateAppearance(settings:string,key:string,value:string){
  const source=settings.trim().slice(1,-1)
  const members:string[]=[]
  let depth=0,start=0
  for(const token of source.matchAll(/"(?:\\.|[^"\\])*"|[{}[\],]/g)){
    if(token[0]==='{'||token[0]==='[')depth++
    if(token[0]==='}'||token[0]===']')depth--
    if(token[0]===','&&!depth){
      members.push(source.slice(start,token.index).trim())
      start=token.index+1
    }
  }
  if(source.trim())members.push(source.slice(start).trim())
  const next=members.filter(member=>JSON.parse(member.match(/^"(?:\\.|[^"\\])*"/)![0])!==key)
  if(value)next.push(JSON.stringify(key)+': '+JSON.stringify(value))
  return next.length?'{\n  '+next.join(',\n  ')+'\n}':'{}'
}

const colors={background:'#ffffff',text:'#000000',link:'#174b87'}
const hex=/^#(?:[\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/i
function swatch(value:string,fallback:string){
  if(!hex.test(value))return fallback
  return value.length<=5?'#'+value.slice(1,4).split('').map(c=>c+c).join(''):value.slice(0,7)
}

type Props={settings:string;change:(settings:string)=>void;readonly:boolean;t:Translate}
export function Appearance({settings,change,readonly,t}:Props){
  const families=useId()
  let data:Record<string,unknown>|null=null
  try{
    const parsed:unknown=JSON.parse(settings)
    if(parsed&&typeof parsed==='object'&&!Array.isArray(parsed))data=parsed as Record<string,unknown>
  }catch{/* Keep editing available in the raw JSON field. */}
  return <fieldset className="col-span-full min-w-0 space-y-3" disabled={readonly||!data}>
    <legend className="font-semibold">{t('appearance_title')}</legend>
    <p className="admin-muted text-sm">{t(data?'appearance_help':'appearance_json')}</p>
    <datalist id={families}>{['Vazirmatn','system-ui','serif','sans-serif','monospace'].map(name=><option key={name} value={name}/>)}</datalist>
    <div className="grid gap-3 sm:grid-cols-2">
      {['font','heading_font',...Object.keys(colors)].map(field=>{
        const key='appearance.'+field,label=t('appearance_'+field)
        const raw=data?.[key],value=typeof raw==='string'?raw:''
        const color=colors[field as keyof typeof colors]
        const invalid=raw!==undefined&&typeof raw!=='string'||!!color&&!!value.trim()&&!hex.test(value.trim())
        const set=(v:string)=>change(updateAppearance(settings,key,v))
        return <div key={key} className="min-w-0 space-y-1 text-sm">
          <div className="flex items-end gap-2">
            <label className="min-w-0 flex-1 space-y-1"><span>{label}</span>
              <input className={inputClass} list={color?undefined:families} dir={color?'ltr':'auto'} value={value}
                placeholder={t('appearance_default')} aria-invalid={invalid} onChange={e=>set(e.target.value)}/>
            </label>
            {color&&<input type="color" aria-label={t('appearance_choose')+' · '+label} className="size-10 shrink-0 cursor-pointer" value={swatch(value.trim(),color)} onChange={e=>set(e.target.value)}/>}
            {raw!==undefined&&<button className={secondary} type="button" aria-label={t('remove')+' · '+label} onClick={()=>set('')}>{t('remove')}</button>}
          </div>
          {invalid&&<p className="admin-notice admin-notice-warning">{t(color?'appearance_invalid_color':'appearance_invalid_font')}</p>}
        </div>
      })}
    </div>
  </fieldset>
}
