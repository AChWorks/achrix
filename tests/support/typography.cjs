// SPDX-License-Identifier: MPL-2.0
// Inspect the glyphs Chromium actually drew, including on a machine with
// local fallback fonts. Never log URLs from the private preview.
const assert=require('node:assert/strict')

module.exports=async function typography(page,selector,persian){
  await page.evaluate(async()=>{document.body.getBoundingClientRect();await document.fonts.ready})
  const session=await page.context().newCDPSession(page)
  try{
    await session.send('DOM.enable')
    await session.send('CSS.enable')
    const {root}=await session.send('DOM.getDocument')
    const {nodeId}=await session.send('DOM.querySelector',{nodeId:root.nodeId,selector})
    assert.ok(nodeId,selector)
    const {fonts}=await session.send('CSS.getPlatformFontsForNode',{nodeId})
    assert.ok(fonts.some(f=>f.glyphCount>0),selector)
    assert.equal(fonts.some(f=>f.isCustomFont&&f.familyName.includes('Vazirmatn')&&f.glyphCount>0),persian,selector)
  }finally{await session.detach()}
}
