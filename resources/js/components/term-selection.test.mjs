// SPDX-License-Identifier: MPL-2.0
import test from 'node:test'
import assert from 'node:assert/strict'
import {assign,primaryCategory,sameAssignments} from './term-selection.ts'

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
