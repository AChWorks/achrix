// SPDX-License-Identifier: MPL-2.0
export type Assignment={term_id:string;is_primary:boolean}

export function assign(terms:Assignment[],id:string,selected:boolean):Assignment[]{
  if(!selected)return terms.filter(item=>item.term_id!==id)
  return terms.some(item=>item.term_id===id)?terms:[...terms,{term_id:id,is_primary:false}]
}

export function primaryCategory(terms:Assignment[],id:string|null){
  return terms.map(item=>({...item,is_primary:item.term_id===id}))
}

// Membership order is not a content change. The primary flag is.
export function sameAssignments(left:Assignment[],right:Assignment[]){
  const expected=new Map(left.map(item=>[item.term_id,item.is_primary]))
  return left.length===right.length&&right.every(item=>expected.get(item.term_id)===item.is_primary)
}

type Link={term_id:string;retired:boolean;replacement_id:string|null}
type Batch<T>={items:T[];next:string|null}
export async function assignmentRows<T extends Link>(
  terms:Assignment[],load:(ids:string[],after?:string)=>Promise<Batch<T>>,follow:boolean,
){
  const found=new Map<string,T>()
  let needed=new Set(terms.map(term=>term.term_id))
  while(needed.size){
    const ids=Array.from(needed)
    const more=new Set<string>()
    const cursors=new Set<string>()
    let cursor:string|undefined
    do{
      const data=await load(ids,cursor)
      for(const item of data.items){
        if(!needed.has(item.term_id))throw Error('unexpected_term')
        found.set(item.term_id,item)
        if(follow&&item.retired&&item.replacement_id)more.add(item.replacement_id)
      }
      cursor=data.next??undefined
      if(cursor&&cursors.has(cursor))throw Error('invalid_cursor')
      if(cursor)cursors.add(cursor)
    }while(cursor)
    for(const id of needed)if(!found.has(id))throw Error('missing_term')
    needed=new Set([...more].filter(id=>!found.has(id)))
  }
  const members=new Map<string,T>()
  let selection:Assignment[]=[]
  for(const row of terms){
    const visited=new Set<string>()
    let id:string|null=row.term_id
    while(id){
      if(visited.has(id))throw Error('invalid_replacement')
      visited.add(id)
      const item:T=found.get(id)!
      if(follow&&item.retired){id=item.replacement_id;continue}
      members.set(id,item)
      selection=assign(selection,id,true)
      if(row.is_primary)selection=primaryCategory(selection,id)
      break
    }
  }
  return {items:Array.from(members.values()),selection}
}
