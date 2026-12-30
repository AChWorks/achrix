// SPDX-License-Identifier: MPL-2.0
// Restricted to the disposable databases provisioned by check-postgres.sh.
const {execFileSync}=require('node:child_process')
const assert=require('node:assert/strict')

module.exports=function sql(query,site=false){
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  assert.match(process.env.FIXTURE_PREFIX,/^achrixt_[0-9a-f]{12}$/)
  const database=site==='shared'?'_guided_site':site?'_kind_site':'_kind_control'
  return execFileSync('psql',['-XAtq','-v','ON_ERROR_STOP=1','-d',process.env.FIXTURE_PREFIX+database,'-c',query],{encoding:'utf8'}).trim()
}
