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

type Link={term_id:string;retired:boolean;replacement_id:string|null;head_revision:string;active_revision:string|null}
// A head awaiting publication cannot replace an assignment on the public post.
function retired(item:Link){return item.retired&&item.active_revision===item.head_revision}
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
        if(follow&&retired(item)&&item.replacement_id)more.add(item.replacement_id)
      }
      cursor=data.next??undefined
      if(cursor&&cursors.has(cursor))throw Error('invalid_cursor')
      if(cursor)cursors.add(cursor)
    }while(cursor)
    for(const id of needed)if(!found.has(id))throw Error('missing_term')
    needed=new Set([...more].filter(id=>!found.has(id)))
  }
  const members=new Map<string,T>()
  const targets=new Map<string,string|null>()
  let selection:Assignment[]=[]
  for(const row of terms){
    const visited=new Set<string>()
    let id:string|null=row.term_id
    while(id){
      if(visited.has(id))throw Error('invalid_replacement')
      visited.add(id)
      const item:T=found.get(id)!
      if(follow&&retired(item)){id=item.replacement_id;continue}
      members.set(id,item)
      selection=assign(selection,id,true)
      if(row.is_primary)selection=primaryCategory(selection,id)
      break
    }
    targets.set(row.term_id,id)
  }
  return {items:Array.from(members.values()),selection,targets}
}

// Translate only intentional selection changes back to the original IDs.
// A different edit must never materialize a vocabulary merge in post history.
export function editAssignments(original:Assignment[],targets:Map<string,string|null>,next:Assignment[]){
  const wanted=new Set(next.map(row=>row.term_id))
  const primary=next.find(row=>row.is_primary)?.term_id
  const kept:Assignment[]=[]
  const covered=new Set<string>()
  const previous=original.find(row=>row.is_primary)
  const keepPrimary=primary!==undefined&&previous&&(targets.get(previous.term_id)??previous.term_id)===primary
  for(const row of original){
    const target=targets.get(row.term_id)??row.term_id
    if(targets.get(row.term_id)===null&&!wanted.has(row.term_id))continue
    if(!wanted.has(target))continue
    const is_primary=keepPrimary?row.is_primary:target===primary&&!covered.has(target)
    kept.push({term_id:row.term_id,is_primary})
    covered.add(target)
  }
  return kept.concat(next.filter(row=>!covered.has(row.term_id)))
}
