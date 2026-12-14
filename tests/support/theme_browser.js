// SPDX-License-Identifier: MPL-2.0
// Synthetic TLS fixture only. Do not print temporary preview locators.
import {createRequire} from "node:module";
import {readFile} from "node:fs/promises";
const require=createRequire(import.meta.url);
const {chromium}=require(process.env.ACHRIX_TEST_PLAYWRIGHT_MODULE||"playwright");
const pin=process.env.ACHRIX_TEST_CERT_SPKI;
if(!pin||process.env.ACHRIX_TEST_POSTGRES!=="1")throw new Error("Owned TLS fixture required");
const browser=await chromium.launch({headless:true,args:["--ignore-certificate-errors-spki-list="+pin]});
const check=(v,label)=>{if(!v)throw new Error(label)};
const externalOrigin="https://theme-resources.example.test";
const originalScript='document.body.dataset.themeFixture = "yes"; const pixel = new Image(); pixel.onload = () => document.body.dataset.resourceFixture = "loaded"; pixel.onerror = () => document.body.dataset.resourceFixture = "blocked"; pixel.src = "'+externalOrigin+'/pixel.svg"; document.body.append(pixel);';
const isSave=r=>r.request().method()==="POST"&&new URL(r.url()).searchParams.get("action")==="theme-save";
try {
  const context=await browser.newContext({acceptDownloads:true});
  try{
    let externalRequests=0;
    const page=await context.newPage();
    page.on("dialog",dialog=>dialog.accept());
    const button=name=>page.getByRole("button",{name,exact:true});
    const waitSaved=()=>page.getByRole("status").filter({hasText:"Theme revision saved."}).waitFor();
    const evidence=process.env.ACHRIX_TEST_UI_EVIDENCE_DIR;
    const screenshot=async name=>{if(evidence)await page.screenshot({path:evidence+"/"+name+".jpg",type:"jpeg",quality:76})};
    const library=()=>page.getByRole("heading",{name:"Theme library",exact:true});
    const openLibrary=async()=>{await button("Back to Themes").click();await library().waitFor()};
    const openTheme=async name=>{await button("Open theme: "+name).click();await page.getByLabel("Theme name",{exact:true}).waitFor()};
    const readAppearance=()=>page.evaluate(async()=>{
      const u=new URL(location.href);u.search="";u.searchParams.set("action","theme-view");
      const response=await fetch(u,{cache:"no-store"});
      if(!response.ok)throw new Error("Theme appearance unavailable");
      const v=await response.json();
      return {active_generation:v.active_generation,active_revision:v.active_revision,active_theme_name:v.active_theme_name,intended_revision:v.intended_revision,intended_theme_name:v.intended_theme_name};
    });
    const restoreHistory=async()=>{
      await page.goBack();
      await page.waitForURL(u=>u.searchParams.get("view")!=="themes");
      await page.goForward();
      await page.waitForURL(u=>u.searchParams.get("view")==="themes");
      await page.getByLabel("Theme name",{exact:true}).waitFor();
      await page.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor({state:"hidden"});
    };
    await page.setViewportSize({width:1440,height:900});
    await page.goto(process.env.MANAGEMENT_URL+"/");
    await page.locator("#login-username").fill("owner");
    await page.locator("#login-password").fill("synthetic-local-a-password");
    if(await page.locator("#login-type").count())await page.locator("#login-type").selectOption("local");
    await page.getByRole("button",{name:"Sign in",exact:true}).click();
    await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
    await page.evaluate(()=>window.__themeNavigationMarker="retained");
    await page.getByRole("link",{name:"Themes",exact:true}).click();
    await library().waitFor();
    check(await page.evaluate(()=>window.__themeNavigationMarker==="retained"),"Themes navigation preserves native document");
    check(await page.locator(".cm-editor").count()===0,"Library does not mount source editor");
    const initialAppearance=await readAppearance();
    const active=page.getByRole("region",{name:"Recorded active appearance",exact:true});
    if(initialAppearance.active_generation){
      const name=initialAppearance.active_revision?initialAppearance.active_theme_name:"Built-in theme";
      check((await active.innerText()).includes(name),"Library identifies exact recorded appearance");
    }else check((await active.innerText()).includes("No published generation"),"Unpublished site does not masquerade as active built-in");
    await screenshot("themes-library-en");
    const themeRead=u=>u.searchParams.get("action")==="theme-view";
    let releaseRead;
    const delayedRead=new Promise(resolve=>{releaseRead=resolve});
    await page.route(themeRead,async route=>{await delayedRead;await route.abort()});
    await button("Refresh").click();
    try{
      await page.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor();
      check(await page.getByText("Current Theme information could not be refreshed.",{exact:false}).count()===0,"Pending refresh must not report failure");
    }finally{releaseRead()}
    await page.getByText("Current Theme information could not be refreshed.",{exact:false}).first().waitFor();
    check(await library().isVisible(),"Failed observation retains library and exposes recovery");
    await page.unroute(themeRead);
    await button("Refresh").first().click();
    await page.getByText("Current Theme information could not be refreshed.",{exact:false}).first().waitFor({state:"hidden"});
    await page.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor({state:"hidden"});
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    await page.getByRole("heading",{name:"کتابخانهٔ قالب‌ها",exact:true}).waitFor();
    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),"Persian mobile Theme library fits");
    await screenshot("themes-library-fa-mobile");
    await page.locator("#interface-language").selectOption("en");
    await library().waitFor();
    await page.setViewportSize({width:1440,height:900});
    const importOpener=button("Import theme"),importDialog=page.getByRole("dialog",{name:"Import theme",exact:true});
    await importOpener.focus();
    await page.keyboard.press("Enter");
    await importDialog.waitFor();
    check(await importDialog.evaluate(el=>el.contains(document.activeElement)),"Keyboard import dialog focus");
    await page.keyboard.press("Escape");
    await importDialog.waitFor({state:"hidden"});
    check(await importOpener.evaluate(el=>el===document.activeElement),"Ordinary import cancellation returns focus");
    await button("Create draft from built-in theme").click();
    await page.getByLabel("Theme name",{exact:true}).fill("Browser Theme fixture");
    await page.getByRole("button",{name:"site.js",exact:true}).click();
    const editor=page.locator('.cm-content[aria-label="site.js"]');
    await editor.waitFor();
    check(await editor.getAttribute("dir")==="ltr","Code editor LTR");
    const readCode=()=>editor.textContent();
    const waitCode=async expected=>{await page.waitForFunction(value=>document.querySelector('.cm-content[aria-label="site.js"]')?.textContent===value,expected)};
    await editor.click();
    await page.keyboard.insertText(originalScript);
    await waitCode(originalScript);
    await editor.press("Control+z");
    await waitCode("");
    await editor.press("Control+Shift+z");
    await waitCode(originalScript);
    await restoreHistory();
    await waitCode(originalScript);
    check(await page.getByLabel("Theme name",{exact:true}).inputValue()==="Browser Theme fixture","Native history retains Theme draft and slot");
    check(await page.locator(".admin-theme-workspace").evaluate(el=>!el.querySelector("aside")&&Math.abs(el.getBoundingClientRect().width-el.firstElementChild.getBoundingClientRect().width)<2),"New draft uses available width without an empty sidebar");
    await screenshot("themes-workspace-en");
    await button("Settings").click();
    await page.getByLabel("External resource origins",{exact:false}).fill(JSON.stringify({image:[externalOrigin]}));
    await button("site.js").click();
    await waitCode(originalScript);
    await page.getByRole("button",{name:"Assets",exact:true}).click();
    await page.getByLabel("Declared relative path").fill("assets/fixture.txt");
    await page.getByLabel("Asset file",{exact:true}).setInputFiles({name:"fixture.txt",mimeType:"text/plain",buffer:Buffer.from("synthetic theme asset")});
    await restoreHistory();
    check(await page.getByLabel("Declared relative path").inputValue()==="assets/fixture.txt","Native history retains unsubmitted asset path");
    check(await page.getByText("fixture.txt",{exact:true}).isVisible(),"Native history retains selected asset file");
    await page.getByRole("button",{name:"Upload asset",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Asset admitted."}).waitFor();
    const firstResponse=page.waitForResponse(isSave);
    await button("Save draft").click();
    const first=await (await firstResponse).json();
    await waitSaved();
    await button("site.js").click();
    await waitCode(originalScript);
    // A deliberate saved revision transition must create a fresh document
    // state, while ordinary edits retain CodeMirror's own history.
    await editor.fill(originalScript+' /* second revision */');
    const secondResponse=page.waitForResponse(isSave);
    await button("Save draft").click();
    const second=await (await secondResponse).json();
    check(second.revision_id!==first.revision_id,"New immutable revision identity");
    await waitSaved();
    await waitCode(originalScript+' /* second revision */');
    await page.getByRole("button",{name:"Open revision",exact:true}).last().click();
    await waitCode(originalScript);
    await editor.press("Control+z");
    check(await readCode()===originalScript,"Historical revision cannot undo into another revision");
    await button("Restore as new draft").click();
    await waitSaved();
    await waitCode(originalScript);
    // A same-slot unsaved discard/copy must not inherit another draft's history.
    await editor.fill("/* discarded source from previous Theme */");
    await openLibrary();
    await openTheme("Built-in theme");
    await button("site.js").click();
    await waitCode("");
    await button("Create a draft from this theme").click();
    await waitCode("");
    await editor.press("Control+z");
    check(await readCode()==="","New draft cannot undo into discarded Theme");
    await openLibrary();
    await openTheme("Browser Theme fixture");
    await button("site.js").click();
    await waitCode(originalScript);

    // Reuse the actual native save and exact retry flow, not a mock
    // success response. The first save commits but its response is lost.
    await editor.fill(originalScript+" /* recovered */");
    const session=await context.newCDPSession(page);
    let lost,ack,interceptionFailed=false;
    const track=request=>{
      if(request.method()==="POST"&&new URL(request.url()).searchParams.get("action")==="theme-save")
        lost=JSON.parse(request.postDataJSON().draft_json);
    };
    const paused=async event=>{
      try{
        if(event.request.method==="POST"){
          ack=event.responseStatusCode;
          await session.send("Fetch.failRequest",{requestId:event.requestId,errorReason:"Failed"});
        }else await session.send("Fetch.continueRequest",{requestId:event.requestId});
      }catch{interceptionFailed=true}
    };
    page.on("request",track);
    session.on("Fetch.requestPaused",paused);
    await session.send("Fetch.enable",{patterns:[{urlPattern:"*action=theme-save*",requestStage:"Response"}]});
    try{
      await button("Save draft").click();
      await page.getByRole("status").filter({hasText:"The result is unconfirmed. Retry the exact request to resolve it."}).waitFor();
      await page.waitForFunction(()=>Array.from(document.querySelectorAll("button")).some(b=>b.textContent==="Retry exact request"&&!b.disabled));
      check(!interceptionFailed&&ack===200&&!!lost,"Actual native Theme save acknowledgement interrupted");
    }finally{
      await session.send("Fetch.disable");
      page.off("request",track);
      session.off("Fetch.requestPaused",paused);
      await session.detach();
    }
    // A replayed mutation is not a confirmed workspace until its exact
    // immutable revision can be read back. Preserve the request on failure.
    const exactRead=u=>u.searchParams.get("action")==="theme-view"&&u.searchParams.get("revision")===lost.revision_id;
    await page.route(exactRead,route=>route.abort());
    const retryResponse=page.waitForResponse(isSave);
    await button("Retry exact request").click();
    const retry=await retryResponse;
    check(JSON.stringify(JSON.parse(retry.request().postDataJSON().draft_json))===JSON.stringify(lost),"Exact Theme retry payload");
    check((await retry.json()).status==="replayed","Retained Theme save replayed");
    await page.getByRole("status").filter({hasText:"The result is unconfirmed. Retry the exact request to resolve it."}).waitFor();
    await page.unroute(exactRead);
    const recoveredResponse=page.waitForResponse(isSave);
    await button("Retry exact request").click();
    const recovered=await recoveredResponse;
    check(JSON.stringify(JSON.parse(recovered.request().postDataJSON().draft_json))===JSON.stringify(lost),"Failed readback preserves exact retained Theme request");
    check((await recovered.json()).status==="replayed","Readback recovery replays immutable revision");
    await waitSaved();
    await waitCode(originalScript+" /* recovered */");

    // Compare a concurrent saved head, retain the local input, reconcile
    // explicitly, and save the reviewed local source.
    const other=await context.newPage();
    try{
      const address=new URL(process.env.MANAGEMENT_URL+"/");
      address.searchParams.set("view","themes");address.searchParams.set("theme",first.theme_id);
      await other.goto(address.toString());
      await other.getByRole("button",{name:"site.js",exact:true}).click();
      await other.locator('.cm-content[aria-label="site.js"]').fill(originalScript+" /* other editor */");
      await other.getByRole("button",{name:"Save draft",exact:true}).click();
      await other.getByRole("status").filter({hasText:"Theme revision saved."}).waitFor();
      await editor.fill(originalScript);
      await restoreHistory();
      await waitCode(originalScript);
      await page.getByText("The current saved head differs from your reviewed head.",{exact:false}).waitFor();
      const staleResponse=page.waitForResponse(isSave);
      await button("Save draft").click();
      const stale=await staleResponse;
      check(JSON.parse(stale.request().postDataJSON().draft_json).expected_head===lost.revision_id,"Native restoration never silently advances reviewed expected head");
      check((await stale.json()).status==="head_conflict","Actual stale head rejected");
      await button("Reconcile manually").waitFor();
      check(await readCode()===originalScript,"Local source retained on conflict");
      await screenshot("themes-conflict-en");
      await button("Reconcile manually").click();
      await button("Restore as new draft").click();
      await waitSaved();
      await waitCode(originalScript);
    }finally{await other.close()}
    await page.getByRole("button",{name:"Compare with current revision",exact:true}).click();
    await page.locator(".cm-mergeView").waitFor();
    await page.getByRole("button",{name:"Close",exact:true}).click();
    const download=page.waitForEvent("download");
    await page.getByRole("link",{name:"Export exact bundle",exact:true}).click();
    const exported=await download;
    const bytes=await readFile(await exported.path());
    check(bytes[0]===80&&bytes[1]===75,"Actual ZIP download");
    await button("Import theme").click();
    await importDialog.waitFor();
    await page.getByLabel("Theme bundle",{exact:true}).setInputFiles({name:"theme.zip",mimeType:"application/zip",buffer:bytes});
    await screenshot("themes-import-en");
    const importSession=await context.newCDPSession(page);
    let imported,importFailure;
    const interruptedImport=async event=>{
      try{
        if(event.request.method==="POST"){
          const body=await importSession.send("Fetch.getResponseBody",{requestId:event.requestId});
          imported=JSON.parse(body.base64Encoded?Buffer.from(body.body,"base64").toString("utf8"):body.body);
          await importSession.send("Fetch.failRequest",{requestId:event.requestId,errorReason:"Failed"});
        }else await importSession.send("Fetch.continueRequest",{requestId:event.requestId});
      }catch{importFailure=true}
    };
    importSession.on("Fetch.requestPaused",interruptedImport);
    await importSession.send("Fetch.enable",{patterns:[{urlPattern:"*action=theme-import*",requestStage:"Response"}]});
    try{
      await button("Import as draft").click();
      await importDialog.getByRole("status").filter({hasText:"The result is unconfirmed."}).waitFor();
      check(!importFailure&&imported?.status==="saved","Actual Theme import committed before acknowledgement loss");
    }finally{
      await importSession.send("Fetch.disable");
      importSession.off("Fetch.requestPaused",interruptedImport);
      await importSession.detach();
    }
    await page.keyboard.press("Escape");
    await importDialog.waitFor({state:"hidden"});
    const resume=button("Resume import");
    await resume.waitFor();
    check(await resume.evaluate(el=>el===document.activeElement),"Retained import closure focuses Resume import");
    check(await page.getByText("The result is unconfirmed. Retry the exact request to resolve it.",{exact:true}).count()===1,"Retained import exposes one recovery message");
    await screenshot("themes-import-recovery-en");
    await resume.press("Enter");
    await importDialog.waitFor();
    const importResponse=page.waitForResponse(r=>r.request().method()==="POST"&&new URL(r.url()).searchParams.get("action")==="theme-import");
    await importDialog.getByRole("button",{name:"Retry exact request",exact:true}).click();
    const importedReplay=await (await importResponse).json();
    check(importedReplay.status==="replayed"&&importedReplay.theme_id===imported.theme_id&&importedReplay.revision_id===imported.revision_id,"Exact retained ZIP import replays same revision");
    await waitSaved();
    await importDialog.waitFor({state:"hidden"});
    check(await page.getByRole("heading",{name:"Browser Theme fixture",exact:true}).evaluate(el=>el===document.activeElement),"Successful import focuses workspace heading");
    // Inspect exact proposed resource declarations in existing review,
    // and follow its link to the exact selected revision.
    const beforeSelection=await readAppearance();
    await button("Select saved revision").click();
    await page.getByRole("status").filter({hasText:"Publication intent saved."}).waitFor();
    const afterSelection=await readAppearance();
    check(afterSelection.active_generation===beforeSelection.active_generation&&afterSelection.active_revision===beforeSelection.active_revision&&afterSelection.intended_revision===imported.revision_id,"Exact Theme selection changes intent, never active generation");
    await page.getByRole("link",{name:"Review publication",exact:true}).click();
    await page.getByText(externalOrigin,{exact:true}).waitFor();
    const exactLink=page.getByRole("link",{name:"Open revision",exact:true});
    const selectedUrl=new URL(await exactLink.getAttribute("href"),page.url());
    check(selectedUrl.searchParams.has("theme")&&selectedUrl.searchParams.has("revision"),"Review links exact Theme and revision");
    await exactLink.click();
    await page.getByLabel("Theme name",{exact:true}).waitFor();
    check(new URL(page.url()).searchParams.get("revision")===imported.revision_id,"Native publication navigation opens exact saved Theme URL");
    const privateToggle=page.getByLabel("Preview an authorized saved content revision instead of the sample",{exact:true});
    await privateToggle.check();
    const contentRadio=page.locator('input[name="preview-content"]').first();
    await contentRadio.waitFor();
    await contentRadio.check();
    const exactPreview=page.waitForResponse(r=>r.request().method()==="POST"&&new URL(r.url()).searchParams.get("action")==="theme-preview");
    await button("Prepare preview").click();
    const contentPreview=await exactPreview;
    const request=JSON.parse(contentPreview.request().postDataJSON().draft_json);
    const receipt=await contentPreview.json();
    check(!!request.content_id&&!!request.content_revision&&receipt.content_revision===request.content_revision&&receipt.theme_revision===imported.revision_id,"Exact authorized saved-content preview");
    await page.getByRole("link",{name:"Open isolated preview",exact:true}).waitFor();
    await privateToggle.uncheck();
    const previewRead=u=>u.searchParams.get("action")==="theme-preview";
    await page.route(previewRead,route=>route.abort());
    await button("Prepare preview").click();
    await page.getByText("Preview could not be prepared.",{exact:false}).waitFor();
    await page.unroute(previewRead);
    await button("Prepare preview").click();
    const link=page.getByRole("link",{name:"Open isolated preview",exact:true});
    await link.waitFor();
    const url=await link.getAttribute("href");
    check(new URL(url).origin===process.env.PREVIEW_URL,"Dedicated preview origin");
    await context.route(externalOrigin+"/pixel.svg",async route=>{
      externalRequests++;
      await route.fulfill({status:200,contentType:"image/svg+xml",body:'<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1" fill="green"/></svg>'});
    });
    const preview=await context.newPage();
    let response;
    try {response=await preview.goto(url)}catch{throw new Error("Preview navigation failed")}
    check(response?.status()===200,"Actual preview HTTP");
    check(response.headers()["cache-control"]?.includes("no-store"),"Preview no-store");
    check(response.headers()["x-robots-tag"]?.includes("noindex"),"Preview noindex");
    await preview.waitForFunction(()=>document.body.dataset.themeFixture==="yes").catch(()=>{throw new Error("Theme script did not execute in isolated preview")});
    check((await context.cookies(url)).length===0,"Preview host has no management cookie");
    await preview.waitForFunction(()=>document.body.dataset.resourceFixture==="blocked").catch(()=>{throw new Error("Default preview resource policy was not observed")});
    check(externalRequests===0,"Default preview made no external image request");
    const asset=await preview.evaluate(async()=>{const r=await fetch(new URL("assets/fixture.txt",location.href));return [r.status,await r.text()]});
    check(asset[0]===200&&asset[1]==="synthetic theme asset","Exact preview asset");
    await preview.close();
    await page.getByLabel("Allow declared external resources for this preview",{exact:true}).check();
    await button("Prepare preview").click();
    await link.waitFor();
    const optedUrl=await link.getAttribute("href");
    const opted=await context.newPage();
    try{
      await opted.goto(optedUrl).catch(()=>{throw new Error("Opted-in preview navigation failed")});
      await opted.waitForFunction(()=>document.body.dataset.resourceFixture==="loaded").catch(()=>{throw new Error("Declared opted-in resource did not load")});
      check(externalRequests===1,"Only opted-in preview made the declared image request");
    }finally{await opted.close()}
    console.log("PASS R2: actual browser default bundled-only preview, declared external opt-in and exact publisher review");
    console.log("PASS R3: same-slot revision/draft undo boundary, keyboard undo/redo, historical restore, compare, conflict retention/reconciliation and exact save replay");
    // Reset selection to the built-in profile before the fixture removes
    // its temporary host reservation. No Apply is needed for preview.
    await screenshot("themes-preview-en");
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),"Persian mobile Theme workspace fits");
    await screenshot("themes-workspace-fa-mobile");
    await page.locator("#interface-language").selectOption("en");
    await page.getByLabel("Theme name",{exact:true}).waitFor();
    await page.setViewportSize({width:1440,height:900});
    await openLibrary();
    await openTheme("Built-in theme");
    await button("Select saved revision").click();
    await page.getByRole("status").filter({hasText:"Publication intent saved."}).waitFor();
    await page.getByRole("button",{name:"Sign out",exact:true}).click();
    await page.locator("#login-username").waitFor();
    const afterLogout=await context.newPage();
    let rejected;try{rejected=await afterLogout.goto(url)}catch{throw new Error("Preview revocation navigation failed")}
    check(rejected?.status()===410,"Preview expires on source logout");
    await afterLogout.close();
    console.log("PASS: Chromium Theme source editing, read-only diff, typed asset upload, actual ZIP export/import, isolated runnable preview and logout invalidation");
    console.log("PASS: Theme library recorded/selected identity, native navigation, stale read recovery, EN/FA layout, retained draft and File/history, exact save readback, keyboard import recovery and selection/preview boundaries");
  }finally{await context.close()}
}finally{await browser.close()}
