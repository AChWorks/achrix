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
