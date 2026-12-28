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
    await page.getByRole('heading',{name:'Installation scope',exact:true}).waitFor()
    const task=page.getByRole('button',{name:'Review operation',exact:true})
    await task.focus()
    await task.press('Enter')
    await page.getByRole('button',{name:'Confirm operation',exact:true}).waitFor()
    const review=page.getByRole('region',{name:'Review operation',exact:true})
    await page.waitForFunction(()=>document.activeElement?.textContent==='Review operation'&&document.activeElement?.tagName==='H3')
    await review.locator('summary').focus()
    await page.keyboard.press('Enter')
    check(await review.getByText('Exact artifact digest',{exact:true}).isVisible(),'Exact native artifact in actual review details')
    if(process.env.ACHRIX_TEST_WEB_SCREENSHOTS)await page.screenshot({path:join(process.env.ACHRIX_TEST_WEB_SCREENSHOTS,'operations-review-en.png'),fullPage:true})
    await review.getByRole('button',{name:'Close review',exact:true}).click()
    await page.waitForFunction(()=>document.activeElement?.textContent==='Review operation')
    check((await readdir(output)).length===0,'Closing review does not execute capture')
    await page.locator('#interface-language').selectOption('fa')
    await page.waitForFunction(()=>document.documentElement.dir==='rtl')
    await page.getByRole('button',{name:'بررسی عملیات',exact:true}).click()
    const faReview=page.getByRole('region',{name:'بررسی عملیات',exact:true})
    await faReview.getByRole('button',{name:'تأیید عملیات',exact:true}).waitFor()
    await faReview.locator('summary').click()
    await faReview.getByText('هش دقیق بسته',{exact:true}).waitFor()
    for(const width of [1280,390]){
        await page.setViewportSize({width,height:844})
        check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),'Actual enrolled operations RTL review layout')
        if(process.env.ACHRIX_TEST_WEB_SCREENSHOTS&&width===390)await page.screenshot({path:join(process.env.ACHRIX_TEST_WEB_SCREENSHOTS,'operations-review-fa-mobile.png'),fullPage:true})
    }
    await faReview.getByRole('button',{name:'بستن بررسی',exact:true}).click()
    await page.setViewportSize({width:1280,height:844})
    await page.locator('#interface-language').selectOption('en')
    await page.waitForFunction(()=>document.documentElement.dir==='ltr')
    await task.focus()
    await task.press('Enter')
    const confirm=page.getByRole('button',{name:'Confirm operation',exact:true})
    await confirm.waitFor()
    let operation
    // An actual unreceived request must retain only the exact request ID,
    // not the previous reviewed digest or credentials across a reload.
    const applyPattern=url=>url.searchParams.get('action')==='host-operation-apply'
    let observedAbort
    const aborted=new Promise(resolve=>{observedAbort=resolve})
    const abortBeforeSend=async route=>{
        operation=JSON.parse(route.request().postDataJSON().draft_json).operation_id
        await route.abort('internetdisconnected')
        observedAbort()
    }
    await page.route(applyPattern,abortBeforeSend)
    await confirm.focus()
    await confirm.press('Enter')
    await Promise.race([aborted,new Promise((_,reject)=>setTimeout(()=>reject(new Error('Actual unreceived POST was not observed')),15000))])
    await page.getByRole('alert').filter({hasText:'The response was not confirmed.'}).waitFor()
    await page.getByText('An operation request is not yet confirmed.',{exact:false}).waitFor()
    check(!!operation&&(await readdir(output)).length===0,'Unreceived request has exact ID and no capture')
    const pending=await page.evaluate(()=>Object.keys(sessionStorage).filter(key=>key.startsWith('["achrix.host-operation",')).map(key=>JSON.parse(sessionStorage.getItem(key))))
    check(pending.length===1&&pending[0].operation_id===operation&&Object.keys(pending[0]).sort().join(',')==='operation_id,task','Only non-secret exact request identity retained')
    await page.unroute(applyPattern,abortBeforeSend)
    await page.reload()
    const reviewRequest=page.waitForRequest(request=>new URL(request.url()).searchParams.get('action')==='host-operation-review'&&request.method()==='POST')
    await page.getByRole('button',{name:'Review / resume exact operation',exact:true}).click()
    check(JSON.parse((await reviewRequest).postDataJSON().draft_json).operation_id===operation,'Fresh authorized re-review preserves exact unreceived request')
    await confirm.waitFor()
    const exact=operation
    let interrupted=false
    let failedRequest=false
    const session=await context.newCDPSession(page)
    const track=request=>{
        if(request.method()==='POST'&&new URL(request.url()).searchParams.get('action')==='host-operation-apply'){
            operation=JSON.parse(request.postDataJSON().draft_json).operation_id
        }
    }
    page.on('request',track)
    page.on('requestfailed',request=>{if(applyPattern(new URL(request.url())))failedRequest=true})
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
    check(retained&&operation===exact,'Actual exact recovered browser-originated capture verified')
    check(interrupted||failedRequest,'Actual acknowledgement was lost, not merely an ordinary reload')
    await context.setOffline(true)
    await session.detach().catch(()=>{})
    await page.close()
    await context.setOffline(false)
    page=await context.newPage()
    await page.goto(address+'/?view=operations')
    await page.getByRole('heading',{name:'Latest retained operation',exact:true}).waitFor()
    await page.getByText(operation,{exact:true}).first().waitFor()
    check(await page.getByText('Verified',{exact:true}).count()>0,'Retained result is verified')
    check(await page.getByRole('button',{name:'Sign out',exact:true}).isVisible(),'Actual same native session after service restart')
    check((await readdir(output)).filter(name=>name.endsWith('.zip')).length===1,'Exact retained capture, no duplicate replay')
    console.log('PASS: actual enrolled Chromium review/cancel, keyboard, responsive Persian RTL, unreceived request reload/exact retry, native capture, '+(interrupted?'discarded HTTP acknowledgement':'service-disconnected acknowledgement')+' and fresh retained receipt/session reentry')
    await context.close()
}finally{await browser.close()}
