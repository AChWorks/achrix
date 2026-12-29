// SPDX-License-Identifier: MPL-2.0
// Invoked inside the disposable HTTPS browser fixture as the signed-in owner.
const {randomUUID}=require('node:crypto')
const assert=require('node:assert/strict')

module.exports=async function panel({page,base,selected,network,button}){
  assert.equal(process.env.ACHRIX_TEST_POSTGRES,'1')
  assert.match(base,/^https:\/\/(localhost|127\.0\.0\.1):\d+\/(team|control)$/)
  const suffix=randomUUID().slice(0,8)
  const parent='Library '+suffix,child='Books '+suffix,edited='Books and art '+suffix
  const tag='کتاب '+suffix,alias='مطالعه '+suffix,title='Panel taxonomy '+suffix
  const visibleDialog=page.locator('dialog[open]')
  const go=view=>page.goto(base+'?view='+view+selected)
  const save=async()=>{
    await visibleDialog.getByRole('button',{name:'Save',exact:true}).click()
    await visibleDialog.waitFor({state:'hidden'})
  }
  const add=async(name,under)=>{
    await button('Add category').click()
    await page.locator('#term-name').fill(name)
    if(under){
      await button('Top level').click()
      await visibleDialog.locator('.tax-options .tax-row button').filter({hasText:under}).click()
      await page.locator('#term-slug').fill('reading/'+suffix)
    }
    await save()
  }
  const expand=()=>button('Show or hide subcategories · '+parent).click()
  const publish=async()=>{
    await button('Review categories and tags').click()
    await button('Publish categories and tags').click()
    await visibleDialog.waitFor({state:'hidden'})
  }
  await go('categories')
  await add(parent)
  await button(parent).waitFor()
  await add(child,parent)
  await expand()
  await button(child).click()
  assert.equal(await page.locator('#term-slug').inputValue(),'reading/'+suffix)
  await page.locator('#term-name').fill(edited)
  await visibleDialog.getByLabel('Aliases, one per line').fill(alias)
  await save()
  await page.getByRole('searchbox',{name:'Search categories'}).fill(alias)
  await button(edited).waitFor()
  await publish()
  await page.getByText('Category and tag changes published.',{exact:true}).waitFor()

  await go('posts&new=1')
  await page.getByLabel('Title',{exact:true}).fill(title)
  await page.getByRole('textbox',{name:'Content',exact:true}).fill('کتاب و هنر')
  await button('Choose categories').click()
  await expand()
  await page.locator('.tax-options label').filter({hasText:edited}).getByRole('checkbox').click()
  const primary=page.getByRole('combobox',{name:'Primary category'})
  await primary.selectOption({label:edited})
  const categoryId=await primary.inputValue()
  assert.ok(categoryId)
  await button('Choose tags').click()
  await button('Add tag').click()
  await page.locator('#term-name').fill(tag)
  assert.ok(await visibleDialog.getByRole('checkbox',{name:/Ask search engines/}).isChecked())
  await save()
  await publish()
  await page.getByRole('button',{name:'Remove · '+tag,exact:true}).waitFor()
  const saving=page.waitForResponse(r=>new URL(r.url()).searchParams.get('action')==='content-save')
  await button('Publish').click()
  const response=await saving
  assert.equal(response.status(),200)
  const payload=JSON.parse(response.request().postDataJSON().draft_json)
  assert.equal(payload.terms.length,2)
  assert.deepEqual(payload.terms.filter(t=>t.is_primary),[{term_id:categoryId,is_primary:true}])
  const content=(await response.json()).receipt.content_id
  await page.getByText('Generation activation confirmed.',{exact:true}).waitFor()
  await go('posts&content='+content)
  await page.getByRole('button',{name:'Remove · '+tag,exact:true}).waitFor()
  assert.equal(await primary.inputValue(),categoryId)
  await go('categories')
  const row=page.locator('.tax-row').filter({has:button(parent)})
  const count=row.getByRole('button',{name:/Published posts/})
  assert.match(await count.innerText(),/1/)
  await count.click()
  await visibleDialog.getByRole('link',{name:title,exact:true}).waitFor()
  await button('Close').click()
  await go('tags')
  await button(tag).waitFor()
  console.log('PASS: '+(network?'Control':'Direct')+' panel nested categories, aliases, primary, quick tag, publication and related posts')
}
