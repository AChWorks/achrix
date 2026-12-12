// SPDX-License-Identifier: MPL-2.0
// Actual Chromium, existing TLS proxy, exact managed installation and
// disposable fixture data. No product failpoint or replacement HTTP client.
import {createRequire} from 'node:module'
import {readFile,readdir} from 'node:fs/promises'
import {join} from 'node:path'
const require=createRequire(import.meta.url)
const {chromium}=require(process.env.ACHRIX_TEST_PLAYWRIGHT_MODULE||'playwright')
const pin=process.env.ACHRIX_TEST_CERT_SPKI
const address=process.env.MANAGEMENT_URL
const root=process.env.ACHRIX_TEST_WEB_HOST_ROOT
const output=process.env.ACHRIX_TEST_WEB_CAPTURE_DIR
if(!pin||!address||!root||!output||process.env.ACHRIX_TEST_POSTGRES!=='1')throw new Error('Disposable managed HTTPS fixture required')
const check=(ok,label)=>{if(!ok)throw new Error(label)}
const browser=await chromium.launch({headless:true,args:['--ignore-certificate-errors-spki-list='+pin]})
try{
    const context=await browser.newContext()
    let page=await context.newPage()
    await page.goto(address+'/')
    await page.locator('#login-username').fill('owner')
    await page.locator('#login-password').fill('synthetic-local-a-password')
    if(await page.locator('#login-type').count())await page.locator('#login-type').selectOption('local')
    await page.getByRole('button',{name:'Sign in',exact:true}).click()
    await page.getByRole('button',{name:'Sign out',exact:true}).waitFor()
    await page.getByRole('link',{name:'Settings',exact:true}).click()
    await page.getByRole('link',{name:'Open operations',exact:true}).focus()
    await page.keyboard.press('Enter')
    await page.getByRole('heading',{name:'Host maintenance',exact:true}).waitFor()
    const task=page.getByRole('button',{name:'Review operation',exact:true})
    await task.focus()
    await task.press('Enter')
    await page.getByRole('button',{name:'Confirm operation',exact:true}).waitFor()
    check(await page.getByText('Exact artifact digest',{exact:true}).isVisible(),'Exact native artifact in actual review')
    await page.getByRole('button',{name:'Close review',exact:true}).click()
    check((await readdir(output)).length===0,'Closing review does not execute capture')
    await page.locator('#interface-language').selectOption('fa')
    await page.waitForFunction(()=>document.documentElement.dir==='rtl')
    for(const width of [390,1280]){
        await page.setViewportSize({width,height:844})
        check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),'Actual enrolled operations RTL layout')
    }
    await page.locator('#interface-language').selectOption('en')
    await page.waitForFunction(()=>document.documentElement.dir==='ltr')
    await task.focus()
    await task.press('Enter')
    const confirm=page.getByRole('button',{name:'Confirm operation',exact:true})
    await confirm.waitFor()
    let operation
    let interrupted=false
    const session=await context.newCDPSession(page)
    const track=request=>{
        if(request.method()==='POST'&&new URL(request.url()).searchParams.get('action')==='host-operation-apply'){
            operation=JSON.parse(request.postDataJSON().draft_json).operation_id
        }
    }
    page.on('request',track)
    session.on('Fetch.requestPaused',async event=>{
        try{
            await session.send('Fetch.failRequest',{requestId:event.requestId,errorReason:'ConnectionClosed'})
            interrupted=true
        }catch{/* Service may already have closed the connection. */}
    })
    await session.send('Fetch.enable',{patterns:[{urlPattern:'*action=host-operation-apply*',requestStage:'Response'}]})
    await confirm.focus()
    await confirm.press('Enter')
    const deadline=Date.now()+90000
    let retained
    while(Date.now()<deadline){
        try{
            const current=JSON.parse(await readFile(join(root,'last-transition.json'),'utf8'))
            if(operation&&current.web?.operation_id===operation&&current.phase==='verified'){retained=current;break}
        }catch{/* First receipt may still be pending. */}
        await new Promise(resolve=>setTimeout(resolve,250))
    }
    check(retained&&operation,'Actual browser-originated independent capture verified')
    await context.setOffline(true)
    await session.detach().catch(()=>{})
    await page.close()
    await context.setOffline(false)
    page=await context.newPage()
    await page.goto(address+'/?view=operations')
    await page.getByRole('heading',{name:'Latest retained operation',exact:true}).waitFor()
    await page.getByText(operation,{exact:true}).first().waitFor()
    check(await page.getByRole('button',{name:'Sign out',exact:true}).isVisible(),'Actual same native session after service restart')
    check((await readdir(output)).filter(name=>name.endsWith('.zip')).length===1,'Exact retained capture, no duplicate replay')
    console.log('PASS: actual enrolled Chromium review/cancel, keyboard, responsive Persian RTL, native capture, '+(interrupted?'discarded HTTP acknowledgement':'service-disconnected acknowledgement')+' and fresh retained receipt/session reentry')
    await context.close()
}finally{await browser.close()}
