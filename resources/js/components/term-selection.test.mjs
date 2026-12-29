// SPDX-License-Identifier: MPL-2.0
import test from 'node:test'
import assert from 'node:assert/strict'
import {assign,assignmentRows,editAssignments,primaryCategory,sameAssignments} from './term-selection.ts'

test('editing categories preserves tags and does not mutate prior revisions',()=>{
  const saved=[{term_id:'one',is_primary:true},{term_id:'tag',is_primary:false}]
  const changed=primaryCategory(assign(saved,'two',true),'two')
  assert.deepEqual(changed,[{term_id:'one',is_primary:false},saved[1],{term_id:'two',is_primary:true}])
  assert.equal(saved[0].is_primary,true)
  assert.equal(assign(changed,'two',true).length,3)
  assert.deepEqual(assign(changed,'two',false),primaryCategory(saved,null))
  assert.deepEqual(assign(assign(saved,'one',false),'tag',false),[])
})

test('comparison ignores order but detects changed assignment and primary',()=>{
  const saved=[{term_id:'one',is_primary:true},{term_id:'tag',is_primary:false}]
  assert.ok(sameAssignments(saved,saved.toReversed()))
  assert.ok(!sameAssignments(saved,primaryCategory(saved,null)))
  assert.ok(!sameAssignments(saved,assign(saved,'tag',false)))
  assert.ok(!sameAssignments(saved,assign(assign(saved,'tag',false),'other',true)))
})

test('resolve retired chains in batches, preserve primary and drop empty destinations',async()=>{
  const terms=['old','removed','kept','tag'].map((term_id,i)=>({term_id,is_primary:i===0}))
  const links={old:'mid',mid:'kept',removed:null}
  const calls=[]
  const result=await assignmentRows(terms,async(ids,after)=>{
    calls.push([ids,after])
    const selected=after?ids.slice(2):ids.slice(0,2)
    return {items:selected.map(term_id=>({term_id,retired:term_id in links,replacement_id:links[term_id]??null})),next:!after&&ids.length>2?selected.at(-1):null}
  },true)
  assert.equal(calls.length,3)
  assert.deepEqual(calls.at(-1)[0],['mid'])
  assert.deepEqual(result.selection,[{term_id:'kept',is_primary:true},{term_id:'tag',is_primary:false}])
})

test('incomplete or cyclic lookups do not silently discard selections',async()=>{
  const saved=[{term_id:'old',is_primary:false}]
  await assert.rejects(assignmentRows(saved,async()=>({items:[],next:null}),true),/missing_term/)
  const load=async()=>({items:[{term_id:'old',retired:true,replacement_id:'old'}],next:null})
  await assert.rejects(assignmentRows(saved,load,true),/invalid_replacement/)
  assert.deepEqual((await assignmentRows(saved,load,false)).selection,saved)
})

test('unrelated tag edits keep the original primary before and after a reviewed merge',async()=>{
  const saved=[{term_id:'a',is_primary:true}]
  for(const replacement of [null,'b']){
    for(const pending of [true,false]){
      const load=async ids=>({items:ids.map(term_id=>({term_id,retired:term_id==='a',
        replacement_id:term_id==='a'?replacement:null,active_revision:pending?'previous':'head',head_revision:'head'})),next:null})
      const {selection,targets}=await assignmentRows(saved,load,true)
      assert.equal(selection[0]?.term_id,pending?'a':replacement??undefined)
      const next=editAssignments(saved,targets,assign(selection,'tag',true))
      assert.deepEqual(next,[...(pending||replacement?saved:[]),{term_id:'tag',is_primary:false}])
      assert.deepEqual(editAssignments(saved,targets,[]),[])
    }
  }
})

test('clearing primary on a category added after initial resolution persists',()=>{
  const targets=new Map()
  const chosen=assign([],'category',true)
  const added=editAssignments([],targets,chosen)
  const primary=editAssignments(added,targets,primaryCategory(chosen,'category'))
  assert.equal(primary[0].is_primary,true)
  const cleared=editAssignments(primary,targets,primaryCategory(primary,null))
  assert.deepEqual(cleared,chosen)
})
