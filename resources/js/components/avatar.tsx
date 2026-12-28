// SPDX-License-Identifier: MPL-2.0
import {createContext,useContext,useState} from 'react'
import {Camera,Check,Upload} from 'lucide-react'
import {ReviewDialog,primary,secondary} from './admin'
import type {Translate} from '../language'

const colors=[
  ['#bce9d9','#147963','#183b40'],['#ffe2b8','#db643c','#65382c'],
  ['#e3dafb','#7454b3','#352955'],['#cde6ff','#3269ab','#162f53'],
  ['#ffd6d7','#bb4767','#522d43'],['#ffefad','#d08b24','#49382f']
]
const haircuts=[
  'M13 32Q8 8 30 8Q53 5 51 32L46 27L44 18Q37 27 20 22L17 30Z',
  'M11 41Q4 8 31 8Q58 7 53 45L45 46L45 29Q34 27 26 17L18 28L19 45Z',
  'M14 30Q3 26 11 18Q8 11 19 11Q22 2 31 8Q40 0 46 12Q58 14 52 24Q55 29 47 32L44 21Q31 24 19 20L17 31Z',
  'M13 31Q9 14 22 11Q26 0 49 9L46 14Q55 18 49 32L44 28L43 20L20 24L17 31Z',
  'M10 43L11 24Q14 7 32 7Q52 8 53 24L54 44L46 45L45 22H36L33 17L32 22H19L18 45Z',
  'M12 30Q10 8 32 8T52 30L46 29L43 21L20 21L18 30Z'
]
function Portrait({i}:{i:number}){
  const [,shirt,hair]=colors[i%6],skin=['#f5bd93','#a96141','#ffd2ae','#cb8355'][i%4]
  return <>
    <path fill={shirt} d="M7 67Q9 48 32 48T57 67"/>
    <rect x="26" y="39" width="12" height="15" rx="6" fill={skin}/>
    <rect x="16" y="12" width="32" height="34" rx="15" fill={skin}/>
    <path d={haircuts[i%6]} fill={hair}/>
    {i===5||i===9?<path fill={shirt} d="M11 23Q12 5 31 5Q51 6 53 23H10M10 21H54V25H10Z"/>:null}
    {i>=6&&<g stroke={hair} strokeWidth="1.7" fill="none"><circle cx="25" cy="30" r="5.2"/><circle cx="39" cy="30" r="5.2"/><path d="M30 30h4"/></g>}
    <g fill="#302429"><circle cx="25" cy="30" r="1.7"/><circle cx="39" cy="30" r="1.7"/></g>
    <path d="M28 37q4 4 8 0" fill="none" stroke="#672f30" strokeLinecap="round" strokeWidth="1.8"/>
  </>
}
function Animal({i}:{i:number}){
  const [,fur,ink]=colors[i%6]
  return <>
    {i%3===0?<path d="M10 35L10 9L30 22H34L54 9L54 35" fill={fur}/>:i%3===1?
      <g fill={ink}><circle cx="16" cy="19" r="10"/><circle cx="48" cy="19" r="10"/></g>:
      <g fill={fur}><ellipse cx="21" cy="20" rx="7" ry="18"/><ellipse cx="43" cy="20" rx="7" ry="18"/></g>}
    <rect x="9" y="17" width="46" height="39" rx="19" fill={fur}/>
    <path d="M15 34Q16 20 32 31Q48 20 49 34Q53 52 32 52T15 34" fill="#fff5df"/>
    <g fill={ink}><circle cx="23" cy="35" r="2.6"/><circle cx="41" cy="35" r="2.6"/><path d="M28 40Q32 38 36 40L32 44Z"/></g>
    <path d="M27 45q2 3 5 0q3 3 5 0" fill="none" stroke={ink} strokeWidth="1.6" strokeLinecap="round"/>
  </>
}
function Avatar({value,size=34}:{value:string;size?:number}){
  const i=Number(value),[bg,mid,dark]=colors[i%6]||colors[0]
  if(value.startsWith('data:image/jpeg;base64,'))return <img className="rounded-full shrink-0" width={size} height={size} src={value} alt=""/>
  return <svg className="rounded-full shrink-0" aria-hidden="true" width={size} height={size} viewBox="0 0 64 64">
    <rect width="64" height="64" fill={bg}/>
    {i<12?<Portrait i={i}/>:i<18?<Animal i={i}/>:<>
      <circle cx={i%2?22:42} cy="21" r="12" fill="#fffaf0"/>
      <path fill={mid} d={i%3===0?'M0 45L22 14L64 58V65H0Z':i%3===1?'M0 35Q32 12 64 46V65H0Z':'M0 46Q18 27 32 35T64 25V65H0Z'}/>
      <path fill={dark} d={i%2?'M0 60L42 25L64 47V65H0Z':'M0 40Q18 54 40 41T64 39V65H0Z'}/>
    </>}
  </svg>
}

type Profile={avatar?:string;avatar_owner?:string;csrf:string;address:string;account_avatars?:Record<string,string>;creation_context?:{target_scope:string}}
export const AvatarContext=createContext({value:'0',open:()=>{}})
export function MyAvatar({t,large=false}:{t:Translate;large?:boolean}){
  const {value,open}=useContext(AvatarContext)
  return <button type="button" className="avatar-trigger" title={t('avatar_change')} aria-label={t('avatar_change')} onClick={open}>
    <Avatar value={value} size={large?56:34}/>{large&&<Camera size={18}/>}
  </button>
}
export function AccountAvatar({p,id}:{p:Profile;id:string}){
  const current=useContext(AvatarContext)
  const key=p.creation_context?.target_scope+':'+id
  return <Avatar value={key===p.avatar_owner?current.value:p.account_avatars?.[key]||'0'}/>
}
export function AvatarEditor({p,t,initial,close,save}:{p:Profile;t:Translate;initial:string;close:()=>void;save:(v:string)=>void}){
  const [value,setValue]=useState(initial)
  const [photo,setPhoto]=useState('')
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  async function choose(file:File){
    setBusy(true);setError('')
    try{
      const image=await createImageBitmap(file)
      const canvas=document.createElement('canvas')
      canvas.width=canvas.height=128
      const ctx=canvas.getContext('2d')!
      const side=Math.min(image.width,image.height)
      ctx.fillStyle='#fff';ctx.fillRect(0,0,128,128)
      ctx.drawImage(image,(image.width-side)/2,(image.height-side)/2,side,side,0,0,128,128)
      image.close()
      const pixels=ctx.getImageData(0,0,128,128).data
      let rgb=''
      for(let i=0;i<pixels.length;i+=4)rgb+=String.fromCharCode(pixels[i],pixels[i+1],pixels[i+2])
      setPhoto(btoa(rgb));setValue(canvas.toDataURL('image/jpeg',.9))
    }catch{setError(t('avatar_invalid'))}finally{setBusy(false)}
  }
  async function submit(){
    setBusy(true);setError('')
    try{
      const url=new URL(p.address);url.searchParams.set('action','avatar')
      const res=await fetch(url,{method:'POST',redirect:'error',headers:{'Content-Type':'application/json','Accept':'application/json','X-CSRF-TOKEN':p.csrf},body:JSON.stringify({owner:p.avatar_owner,value:photo||value})})
      if(!res.ok)throw Error()
      const data=await res.json()
      if(typeof data.value!=='string')throw Error()
      save(data.value)
    }catch{setError(t('avatar_failed'))}finally{setBusy(false)}
  }
  return <ReviewDialog title={t('avatar_change')} close={close} busy={busy}>
    <div className="flex flex-wrap items-center justify-center gap-4">
      <Avatar value={value} size={76}/>
      <label className={secondary+' cursor-pointer focus-within:outline-2'}>
        <Upload size={16}/>{t('avatar_upload')}
        <input type="file" className="sr-only" disabled={busy} accept="image/*" onChange={e=>{
          const file=e.target.files?.[0];e.target.value='';if(file)void choose(file)
        }}/>
      </label>
    </div>
    <div className="avatar-grid">
      {Array.from({length:24},(_,i)=><button type="button" key={i} disabled={busy} aria-label={t('avatar_option')+' '+(i+1)} aria-pressed={value===String(i)}
        onClick={()=>{setPhoto('');setValue(String(i));setError('')}}>
        <Avatar value={String(i)} size={54}/>{value===String(i)&&<Check size={16} aria-hidden="true"/>}
      </button>)}
    </div>
    {error&&<p role="alert" className="admin-notice admin-notice-warning">{error}</p>}
    <div className="admin-actions justify-end">
      <button className={secondary} disabled={busy} onClick={close}>{t('editor_cancel')}</button>
      <button className={primary} disabled={busy||value===initial} onClick={()=>void submit()}>{t('save')}</button>
    </div>
  </ReviewDialog>
}
