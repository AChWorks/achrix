// SPDX-License-Identifier: MPL-2.0
// Uses only the selected fixture site and connections_browser.cjs credentials.
const {createHash,randomUUID}=require('node:crypto')
const assert=require('node:assert/strict')

function verify(file,mime) {
  const bytes=Buffer.from(file.base64,'base64')
  assert.equal(file.mime,mime)
  assert.equal(file.byte_count,bytes.length)
  assert.equal(file.sha256,createHash('sha256').update(bytes).digest('hex'))
  assert.deepEqual(Object.keys(file).sort(),['base64','byte_count','filename','mime','sha256'])
  return bytes
}

module.exports=async({call,http,request,argsFor,admin,original,replacement,usage,pending,theme,network})=>{
  const status=async(name,input,expected)=>{
    const response=await request(name,argsFor(input))
    assert.equal(response.status,expected,name)
  }
  const ready=await call('media_ready_list',{size:30})
  assert.deepEqual(ready,await admin('media-ready-list'))
  assert.deepEqual(ready,await http('media_ready_list',{size:30}))
  assert.equal(ready.items.find(row=>row.media_id===original.media_id).source_id,replacement.source_id)
  const source={media_id:original.media_id,source_id:original.source_id}
  const file=await http('media_original',source)
  verify(file,'image/png')
  assert.equal(file.base64,original.base64)
  assert.equal(file.filename,original.filename)
  assert.deepEqual(file,await call('media_original',source))
  const image=await call('media_image',source)
  assert.equal(verify(image,'image/png').readUInt32BE(0),0x89504e47)
  assert.deepEqual(image,await http('media_image',source))
  const exact={...source,content_id:usage.content_id,revision_id:pending.revision_id}
  assert.deepEqual(image,await call('revision_image',exact))
  assert.deepEqual(image,await http('revision_image',exact))
  // Identical image bytes do not substitute for a different source identity.
  await status('revision_image',{...exact,source_id:replacement.source_id},404)
  await status('media_original',{...source,media_id:randomUUID()},404)
  await status('media_image',{...source,path:'undeclared'},400)
  await status('media_ready_list',{size:0},422)
  if(network)assert.equal((await request('media_original',{site_id:randomUUID(),input:source})).status,404)

  const revision={revision_id:theme.revision_id}
  const asset={...revision,path:'assets/notes.txt'}
  const notes=await call('theme_asset_download',asset)
  assert.equal(verify(notes,'text/plain').toString(),'Example')
  assert.deepEqual(notes,await http('theme_asset_download',asset))
  await status('theme_asset_download',{...revision,path:'assets/missing.txt'},404)
  await status('theme_asset_download',{...revision,path:'../theme.json'},404)
  const before=await admin('publication-review')
  const zip=await call('theme_export',revision)
  assert.equal(verify(zip,'application/zip').readUInt32LE(0),0x04034b50)
  const input={theme_id:randomUUID(),revision_id:randomUUID(),expected_head:null,base64:zip.base64}
  await status('theme_import',{...input,base64:'?'},400)
  await status('theme_import',{...input,base64:notes.base64},422)
  const imports=await Promise.all([http('theme_import',input),http('theme_import',input)])
  assert.deepEqual(imports.map(i=>i.status).sort(),['replayed','saved'])
  const imported=await admin('theme-view&theme='+input.theme_id)
  assert.deepEqual(imported.revision.source,theme.source)
  assert.equal(imported.head_revision,input.revision_id)
  assert.equal(imported.history.items.length,1)
  assert.equal((await http('theme_import',{...input,revision_id:randomUUID()})).status,'head_conflict')
  const builtin=await http('theme_export',{})
  verify(builtin,'application/zip')
  assert.equal((await http('theme_import',{...input,base64:builtin.base64})).status,'operation_conflict')
  const next={...input,revision_id:randomUUID(),expected_head:input.revision_id,base64:builtin.base64}
  assert.equal((await call('theme_import',next)).status,'saved')
  assert.equal((await call('theme_import',next)).status,'replayed')
  const view=await call('theme_view',{theme_id:input.theme_id})
  assert.deepEqual(view.revision.source,(await http('theme_view',{})).builtin)
  await status('theme_asset_download',{...asset,revision_id:next.revision_id},404)
  assert.deepEqual(notes,await http('theme_asset_download',{...asset,revision_id:input.revision_id}))
  const after=await admin('publication-review')
  for(const key of ['active_theme','intended_theme','active_generation','intent_version'])assert.equal(after[key],before[key])
  console.log('PASS: exact Media and revision reads, Theme ZIP and declared bytes, concurrent replay and inactive import')
}

module.exports.narrow=async({scope,probe,revision})=>{
  const media=scope.split(' ').includes('media:read')
  const archive=scope.split(' ').includes('theme:archive')
  const ready=await probe('media_ready_list')
  assert.equal(ready.status,media?200:403)
  const {media_id,source_id}=media?(await ready.json()).items[0]:{media_id:randomUUID(),source_id:randomUUID()}
  for(const name of ['media_original','media_image']){
    assert.equal((await probe(name,{media_id,source_id})).status,media?200:403)
  }
  const selected={revision_id:revision}
  assert.equal((await probe('theme_export',selected)).status,archive?200:403)
  assert.equal((await probe('theme_asset_download',{...selected,path:'assets/notes.txt'})).status,archive?200:403)
  const invalid={theme_id:randomUUID(),revision_id:randomUUID(),base64:'?'}
  assert.equal((await probe('theme_import',invalid)).status,archive?400:403)
  if(!scope.split(' ').includes('content:read')){
    assert.equal((await probe('revision_image',{media_id,source_id,content_id:randomUUID(),revision_id:revision})).status,403)
  }
}
