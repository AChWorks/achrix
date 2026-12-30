// SPDX-License-Identifier: MPL-2.0
// Private loopback HTTPS origin owned by check-management-https.sh.
const assert=require('node:assert/strict')
const {randomUUID}=require('node:crypto')
const {writeFile,unlink}=require('node:fs/promises')
const {join}=require('node:path')

module.exports=async({client,tools,request,call,site_id,original,connect,base,client_id,page})=>{
  const host=process.env.PUBLIC_URL
  const root=join(process.env.TLS_FIXTURE_DIR,'public-a')
  const local=filename=>join(root,filename)
  const file=name=>({file_id:randomUUID(),download_url:host+'/'+name+'?token=private-fixture',file_name:name})
  const args=(file,input)=>({file,input,...(site_id?{site_id}:{})})
  const send=async(name,input)=>{
    const result=await client.callTool({name,arguments:input})
    assert.ok(!result.isError,name+' '+(result.isError?result.content[0]?.text:''))
    return result.structuredContent
  }
  for(const name of ['media_upload_file','theme_asset_file','theme_import_file']){
    const tool=tools.find(t=>t.name===name)
    assert.deepEqual(tool._meta['openai/fileParams'],['file'])
    assert.equal(tool.annotations.readOnlyHint,false)
    assert.equal(tool.annotations.openWorldHint,true)
    assert.ok(tool.inputSchema.required.includes('file'))
  }
  const image=Buffer.from(original.base64,'base64')
  const name=randomUUID()+'.png'
  await writeFile(local(name),image)
  const source={media_id:randomUUID(),source_id:randomUUID()}
  const initial=args(file(name),source)
  const item=await send('media_upload_file',initial)
  assert.equal(item.source_id,source.source_id)
  assert.equal(item.width,300)
  assert.equal((await send('media_upload_file',initial)).source_id,item.source_id)
  assert.equal((await call('media_original',source)).base64,original.base64)
  await unlink(local(name))
  assert.equal((await call('media_receipt',source)).receipt.source_id,item.source_id)
  const expired=await client.callTool({name:'media_upload_file',arguments:initial})
  assert.ok(expired.isError)
  assert.doesNotMatch(JSON.stringify(expired),/private-fixture/)
  const asset=await send('theme_asset_file',args(file('asset.txt'),{path:'assets/remote.txt'}))
  assert.ok(asset)
  const zip=await call('theme_export',{})
  const path=randomUUID()+'.zip'
  await writeFile(local(path),Buffer.from(zip.base64,'base64'))
  const input={theme_id:randomUUID(),revision_id:randomUUID(),expected_head:null}
  const response=await request('theme_import_file',args(file(path),input))
  assert.equal(response.status,200)
  assert.equal((await response.json()).revision_id,input.revision_id)
  await unlink(local(path))
  const bad=args({...file(name),download_url:base+'/private-fixture'},source)
  assert.equal((await request('media_upload_file',bad)).status,422)
  // The transfer identity can change, but the accepted bytes cannot.
  const renewed=randomUUID()+'.png'
  const retry=()=>args({...file(renewed),file_name:name},source)
  await writeFile(local(renewed),image)
  assert.equal((await send('media_upload_file',retry())).source_id,item.source_id)
  const changedBytes=await page.evaluate(()=>{
    const canvas=document.createElement('canvas')
    canvas.getContext('2d').fillRect(0,0,1,1)
    return canvas.toDataURL('image/png').split(',')[1]
  })
  await writeFile(local(renewed),Buffer.from(changedBytes,'base64'))
  const changed=await client.callTool({name:'media_upload_file',arguments:retry()})
  assert.ok(changed.isError)
  assert.match(changed.content[0].text,/conflict/)
  await unlink(local(renewed))
  assert.equal((await call('media_original',source)).base64,original.base64)
  const limited=await connect('api',false,'content:read')
  assert.equal((await request('media_upload_file',bad,limited)).status,403)
  assert.equal((await request('theme_import_file',args(bad.file,input),limited)).status,403)
  const revoked=await fetch(base+'/oauth/revoke',{method:'POST',body:new URLSearchParams({client_id,token:limited})})
  assert.equal(revoked.status,200)
  const wrong=await request('media_upload_file',{...initial,site_id:randomUUID()})
  assert.ok([400,403,404].includes(wrong.status))
  console.log('PASS: file handoff, private bytes, receipt, expired URL, Theme asset/ZIP, destination and permission checks')
}
