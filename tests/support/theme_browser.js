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
    let acceptDiscard=true;
    page.on("dialog",dialog=>acceptDiscard?dialog.accept():dialog.dismiss());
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
    const assertSaved=async saved=>{
      await page.waitForURL(u=>u.searchParams.get("view")==="themes"&&u.searchParams.get("theme")===saved.theme_id&&u.searchParams.get("revision")===saved.revision_id&&!u.searchParams.has("new"));
      const opened=page.getByText("Opened revision",{exact:true}).locator("../..");
      await opened.waitFor();
      check((await opened.textContent()).includes(saved.revision_id),"Displayed opened revision must match exact native destination");
    };
    const restoreHistory=async()=>{
      const current=page.url();
      await page.goBack();
      await page.waitForURL(u=>u.href!==current);
      const previous=new URL(page.url());
      if(previous.searchParams.get("view")==="themes"){
        if(!previous.searchParams.has("theme"))await library().waitFor();
        else if(previous.searchParams.has("revision")&&!previous.searchParams.has("new"))
          await assertSaved({theme_id:previous.searchParams.get("theme"),revision_id:previous.searchParams.get("revision")});
        else await page.getByLabel("Theme name",{exact:true}).waitFor();
        await page.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor({state:"hidden"});
      }
      await page.goForward();
      await page.waitForURL(current);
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
    const active=page.getByRole("region",{name:"Active theme",exact:true});
    if(initialAppearance.active_generation){
      const name=initialAppearance.active_revision?initialAppearance.active_theme_name:"Built-in theme";
      check((await active.innerText()).includes(name),"Library identifies exact recorded appearance");
    }else check((await active.innerText()).includes("No published generation"),"Unpublished site does not masquerade as active built-in");
    await screenshot("themes-library-en");
    const themeRead=u=>u.searchParams.get("view")==="themes"&&!u.searchParams.has("action");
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
    await button("Create copy · Built-in theme").click();
    await page.getByLabel("Theme name",{exact:true}).fill("Browser Theme fixture");
    await page.getByRole("button",{name:"JS",exact:true}).click();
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
    await button("Layouts and parts").click();
    await page.getByLabel("New part filename").fill("news/کارت.html");
    await button("Add part").click();
    const part=page.locator('.cm-content[aria-label="parts/news/کارت.html"]');
    const partText='<main class="magazine">{{ body }}</main>';
    const line='.cm-content[aria-label="parts/news/کارت.html"] .cm-line';
    await part.fill("نمونه ۱۲۳");
    await require("./typography.cjs")(page,line,true);
    await part.fill("example 123");
    await require("./typography.cjs")(page,line,false);
    check(await part.evaluate(el=>getComputedStyle(el).fontFamily.includes("monospace")),"Latin code keeps its monospace stack");
    await part.fill(partText);
    const layoutPicker=page.getByRole("combobox",{name:"Layout or part",exact:true});
    await layoutPicker.selectOption("layouts/404.html");
    await button("Add layout").click();
    const errorLayout=page.locator('.cm-content[aria-label="layouts/404.html"]');
    await errorLayout.fill('{% include "parts/news/کارت.html" %}');
    await restoreHistory();
    await errorLayout.waitFor();
    check((await errorLayout.textContent()).includes("کارت.html"),"Layout editor retains the selected file and exact include");
    await button("Settings").click();
    await page.getByLabel("External resource origins",{exact:false}).fill(JSON.stringify({image:[externalOrigin]}));
    await button("JS").click();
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
    await assertSaved(first);
    await button("JS").click();
    await waitCode(originalScript);
    // A deliberate saved revision transition must create a fresh document
    // state, while ordinary edits retain CodeMirror's own history.
    await editor.fill(originalScript+' /* second revision */');
    let revisionReads=0,destinationReads=0;
    const countReads=r=>{
      const u=new URL(r.url());
      if(r.method()==="GET"&&u.searchParams.get("action")==="theme-view")revisionReads++;
      if(r.method()==="GET"&&u.searchParams.get("view")==="themes"&&!u.searchParams.has("action"))destinationReads++;
    };
    page.on("request",countReads);
    const secondResponse=page.waitForResponse(isSave);
    await button("Save draft").click();
    const second=await (await secondResponse).json();
    check(second.revision_id!==first.revision_id,"New immutable revision identity");
    await waitSaved();
    await assertSaved(second);
    page.off("request",countReads);
    check(revisionReads===1&&destinationReads===0,"Save adopts verified readback without duplicate destination GET");
    await waitCode(originalScript+' /* second revision */');
    // Direct entry and reload resolve the advertised immutable revision.
    const direct=await context.newPage();
    try{
      check((await direct.goto(page.url())).status()===200,"Exact Theme URL direct entry");
      await direct.getByRole("button",{name:"JS",exact:true}).click();
      check(await direct.locator('.cm-content[aria-label="site.js"]').textContent()===originalScript+' /* second revision */',"Direct entry resolves exact advertised revision");
      check((await direct.reload()).status()===200,"Exact Theme URL reload");
      await direct.getByRole("button",{name:"JS",exact:true}).click();
      check(await direct.locator('.cm-content[aria-label="site.js"]').textContent()===originalScript+' /* second revision */',"Reload resolves same advertised revision");
    }finally{await direct.close()}
    await page.getByRole("button",{name:"Open revision",exact:true}).last().click();
    await assertSaved(first);
    await button("JS").click();
    await waitCode(originalScript);
    await editor.press("Control+z");
    check(await readCode()===originalScript,"Historical revision cannot undo into another revision");
    const historicalUrl=page.url();
    await editor.fill(originalScript+" /* retained historical input */");
    acceptDiscard=false;
    try{
      await button("Back to Themes").click();
      check(page.url()===historicalUrl,"Cancelled discard leaves the address unchanged");
      await waitCode(originalScript+" /* retained historical input */");
    }finally{acceptDiscard=true}
    await restoreHistory();
    await assertSaved(first);
    await waitCode(originalScript+" /* retained historical input */");
    await editor.fill(originalScript);
    const restoreResponse=page.waitForResponse(isSave);
    await button("Restore as new draft").click();
    const restoredRevision=await (await restoreResponse).json();
    await waitSaved();
    await assertSaved(restoredRevision);
    await waitCode(originalScript);
    await openLibrary();
    check(!new URL(page.url()).searchParams.has("theme")&&!new URL(page.url()).searchParams.has("revision"),"Library has its own destination");
    const otherSaved=await page.evaluate(async()=>{
      const u=new URL(location.href);u.searchParams.delete("view");u.searchParams.set("action","theme-view");
      const r=await fetch(u,{cache:"no-store"});
      const v=await r.json();return v.themes.items.find(x=>x.name==="Disposable Theme — newer saved head");
    });
    check(!!otherSaved,"Second real saved Theme exists");
    await openTheme(otherSaved.name);
    await assertSaved({theme_id:otherSaved.theme_id,revision_id:otherSaved.head_revision});
    check(await page.getByLabel("Theme name",{exact:true}).inputValue()===otherSaved.name,"Theme B displayed at its exact address");
    await restoreHistory();
    await assertSaved({theme_id:otherSaved.theme_id,revision_id:otherSaved.head_revision});
    await openLibrary();
    await openTheme("Browser Theme fixture");
    await assertSaved(restoredRevision);
    await button("JS").click();
    await waitCode(originalScript);
    check(await page.evaluate(()=>window.__themeNavigationMarker==="retained"),"Within-Theme destinations keep the native document");
    await screenshot("r18101-exact-destination-en");
    // A same-slot unsaved discard/copy must not inherit another draft's history.
    await editor.fill("/* discarded source from previous Theme */");
    await openLibrary();
    await openTheme("Built-in theme");
    await button("JS").click();
    await waitCode("");
    await button("Create copy").click();
    await page.waitForURL(u=>u.searchParams.get("new")==="1");
    await button("JS").click();
    await waitCode("");
    await editor.press("Control+z");
    check(await readCode()==="","New draft cannot undo into discarded Theme");
    await openLibrary();
    await openTheme("Browser Theme fixture");
    await button("JS").click();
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
    await restoreHistory();
    await assertSaved(restoredRevision);
    await waitCode(originalScript+" /* recovered */");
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
    await assertSaved(lost);
    await waitCode(originalScript+" /* recovered */");

    // Compare a concurrent saved head, retain the local input, reconcile
    // explicitly, and save the reviewed local source.
    const other=await context.newPage();
    try{
      const address=new URL(process.env.MANAGEMENT_URL+"/");
      address.searchParams.set("view","themes");address.searchParams.set("theme",first.theme_id);
      await other.goto(address.toString());
      await other.waitForURL(u=>u.searchParams.get("revision")===lost.revision_id);
      await other.getByRole("button",{name:"JS",exact:true}).click();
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
    await assertSaved(imported);
    await importDialog.waitFor({state:"hidden"});
    check(await page.getByRole("heading",{name:"Browser Theme fixture",exact:true}).evaluate(el=>el===document.activeElement),"Successful import focuses workspace heading");
    await button("Layouts and parts").click();
    await layoutPicker.selectOption("parts/news/کارت.html");
    await part.waitFor();
    check(await part.textContent()===partText,"Theme ZIP import retains nested Persian part");
    await page.getByRole("combobox",{name:"Sample layout",exact:true}).selectOption("404");
    await button("Prepare preview").click();
    const sampleLink=page.getByRole("link",{name:"Open isolated preview",exact:true});
    await sampleLink.waitFor();
    const samplePage=await context.newPage();
    try{
      await samplePage.goto(await sampleLink.getAttribute("href")).catch(()=>{throw new Error("Error layout preview unavailable")});
      check(await samplePage.locator("main.magazine [data-achrix-content] h1").count()===1,"Isolated error layout resolves reusable HTML part");
    }finally{await samplePage.close()}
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
    await checkReadGrantTransition(browser,context,page,imported,originalScript,bytes,evidence);
    console.log("PASS R181-01: actual exact Theme A/B addresses, historical/direct/reload/native history, cancelled discard, acknowledged save/import and pending replay without duplicate read or document reload");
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

// The current Theme author retains their local draft and exact committed
// save receipt while an authorized administrator changes only ReadContent.
async function checkReadGrantTransition(browser,ownerContext,ownerPage,saved,script,bytes,evidence){
  const admin=await ownerContext.newPage();
  const memberContext=await browser.newContext();
  const member=await memberContext.newPage();
  const username="browser-theme-reader",password="synthetic browser theme reader password";
  const privateLabel="Preview an authorized saved content revision instead of the sample";
  const memberButton=name=>member.getByRole("button",{name,exact:true});
  const toggle=()=>member.getByLabel(privateLabel,{exact:true});
  const link=()=>member.getByRole("link",{name:"Open isolated preview",exact:true});
  const selected=()=>member.getByText("Selected saved content",{exact:true});
  const code=()=>member.locator('.cm-content[aria-label="site.js"]');
  const screenshot=async name=>{if(evidence)await member.screenshot({path:evidence+"/"+name+".jpg",type:"jpeg",quality:76})};
  const actionResponse=(name)=>member.waitForResponse(r=>r.request().method()==="POST"&&new URL(r.url()).searchParams.get("action")===name);
  const grant=async(allowed,author=true)=>{
    const row=admin.locator("tbody").filter({has:admin.getByText(username,{exact:true})});
    await row.getByRole("button",{name:"Manage",exact:true}).click();
    const form=row.locator("form");
    await form.getByLabel("Read content",{exact:true}).setChecked(allowed);
    await form.getByLabel("Author themes",{exact:true}).setChecked(author);
    await form.getByRole("button",{name:"Save",exact:true}).click();
    await admin.getByRole("status").filter({hasText:"Permissions saved."}).waitFor();
    await form.waitFor({state:"hidden"});
    const grants=await row.innerText();
    check(grants.includes("Author themes")===author&&grants.includes("Read content")===allowed,"Actual persisted Theme/content-read grants match the intended change");
  };
  member.on("dialog",dialog=>dialog.accept());
  try{
    const accounts=new URL(ownerPage.url());accounts.search="";accounts.searchParams.set("view","accounts");
    await admin.goto(accounts.href);
    await admin.getByRole("button",{name:"Create account",exact:true,expanded:false}).click();
    const form=admin.locator("form").filter({has:admin.locator("#local-create-login")});
    await admin.locator("#local-create-login").fill(username);
    await admin.locator("#local-create-password").fill(password);
    await admin.locator("#local-create-confirm").fill(password);
    await form.getByLabel("Read content",{exact:true}).check();
    await form.getByLabel("Author themes",{exact:true}).check();
    await form.getByLabel("Administrator",{exact:true}).uncheck();
    await form.getByLabel("Edit drafts",{exact:true}).uncheck();
    await form.getByRole("button",{name:"Create account",exact:true}).click();
    await admin.getByRole("status").filter({hasText:"Account or identity created."}).waitFor();
    await member.goto(process.env.MANAGEMENT_URL+"/");
    await member.locator("#login-username").fill(username);
    await member.locator("#login-password").fill(password);
    if(await member.locator("#login-type").count())await member.locator("#login-type").selectOption("local");
    await memberButton("Sign in").click();
    await memberButton("Sign out").waitFor();
    await member.evaluate(()=>window.__grantNavigationMarker=true);
    await member.getByRole("link",{name:"Themes",exact:true}).click();
    await member.getByRole("heading",{name:"Theme library",exact:true}).waitFor();
    const libraryUrl=member.url();
    await memberButton("Open selected revision").click();
    await member.waitForURL(u=>u.searchParams.get("theme")===saved.theme_id&&u.searchParams.get("revision")===saved.revision_id);
    await toggle().check();
    const radio=member.locator('input[name="preview-content"]').first();
    await radio.waitFor();await radio.check();
    await selected().waitFor();
    const privateResponse=actionResponse("theme-preview");
    await memberButton("Prepare preview").click();
    const privateReceipt=await (await privateResponse).json();
    check(!!privateReceipt.content_revision&&privateReceipt.theme_revision===saved.revision_id,"Real private preview issued to reader-author");
    await link().waitFor();
    const privateUrl=await link().getAttribute("href");
    await member.evaluate(()=>window.__grantNavigationMarker=true);
    await memberButton("Settings").click();
    const rawSettings=member.getByLabel("Typed appearance settings",{exact:false});
    await rawSettings.fill('{"grant_fixture":"retained","large":9007199254740993}');
    await member.getByLabel("Body font",{exact:true}).fill("Vazirmatn");
    await member.getByLabel("Link color",{exact:true}).fill("#174b87");
    const appearance=await rawSettings.inputValue();
    check(appearance.includes("9007199254740993")&&JSON.parse(appearance)["appearance.font"]==="Vazirmatn"&&JSON.parse(appearance)["appearance.link"]==="#174b87","Appearance preserves exact typed settings");
    await memberButton("Assets").click();
    await member.getByLabel("Declared relative path").fill("assets/retained-grant.txt");
    await member.getByLabel("Asset file",{exact:true}).setInputFiles({name:"retained-grant.txt",mimeType:"text/plain",buffer:Buffer.from("synthetic retained file")});
    await memberButton("JS").click();
    const changed=script+" /* retained grant transition */";
    await code().fill(changed);
    let exact,committed,interceptionFailed=false;
    const cdp=await memberContext.newCDPSession(member);
    const track=r=>{if(r.method()==="POST"&&new URL(r.url()).searchParams.get("action")==="theme-save")exact=JSON.parse(r.postDataJSON().draft_json)};
    const handler=async event=>{
      try{
        if(event.request.method==="POST"){committed=event.responseStatusCode;await cdp.send("Fetch.failRequest",{requestId:event.requestId,errorReason:"Failed"})}
        else await cdp.send("Fetch.continueRequest",{requestId:event.requestId});
      }catch{interceptionFailed=true}
    };
    member.on("request",track);
    cdp.on("Fetch.requestPaused",handler);
    await cdp.send("Fetch.enable",{patterns:[{urlPattern:"*action=theme-save*",requestStage:"Response"}]});
    try{
      await memberButton("Save draft").click();
      await member.getByRole("status").filter({hasText:"The result is unconfirmed."}).waitFor();
      check(!interceptionFailed&&committed===200&&exact?.expected_head===saved.revision_id,"Exact committed save pending across grant refresh");
    }finally{
      await cdp.send("Fetch.disable");cdp.off("Fetch.requestPaused",handler);member.off("request",track);await cdp.detach();
    }
    await grant(false);
    await member.locator("#interface-language").selectOption("fa");
    await member.waitForFunction(()=>document.documentElement.dir==="rtl");
    await member.locator("#interface-language").selectOption("en");
    await member.waitForFunction(()=>document.documentElement.dir==="ltr");
    await memberButton("Retry exact request").waitFor();
    check(await member.evaluate(()=>window.__grantNavigationMarker===true),"Grant refresh preserves native document and mounted Theme workspace");
    check(await toggle().count()===0&&await selected().count()===0&&await member.locator('input[name="preview-content"]').count()===0&&await link().count()===0,"R181-02 revoked private mode, content metadata and link are removed");
    check(await code().textContent()===changed,"Theme source survives current grant change");
    await screenshot("r18102-revoked-pending-en");
    const workspaceUrl=member.url();
    const restoreCurrent=async(direction,url,read)=>{
      const response=member.waitForResponse(r=>r.request().method()==="GET"&&r.url()===url&&r.request().headers()["x-inertia"]==="true");
      await member[direction]();
      await member.waitForURL(url);
      const refreshed=await (await response).json();
      check(refreshed.props.editorial_context.can_theme&&refreshed.props.editorial_context.can_read===read,"History revalidation obtains current Theme and content-read authority");
      await member.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor({state:"hidden"});
      check(await member.evaluate(()=>window.__grantNavigationMarker===true),"History restores within the same native document");
    };
    await restoreCurrent("goBack",libraryUrl,false);
    await member.getByRole("heading",{name:"Theme library",exact:true}).waitFor();
    await restoreCurrent("goForward",workspaceUrl,false);
    await memberButton("Retry exact request").waitFor({timeout:10000});
    check(await code().textContent()===changed,"R181-03 retained source and exact pending save survive stale historical grants");
    check(await toggle().count()===0&&await selected().count()===0&&await member.locator('input[name="preview-content"]').count()===0&&await link().count()===0,"R181-03 history does not restore revoked private metadata or link");
    await memberButton("Settings").click();
    check(JSON.parse(await member.getByLabel("Typed appearance settings",{exact:false}).inputValue()).grant_fixture==="retained","R181-03 retained unsaved settings survive history");
    await memberButton("Assets").click();
    check(await member.getByLabel("Declared relative path").inputValue()==="assets/retained-grant.txt"&&await member.getByText("retained-grant.txt",{exact:true}).isVisible(),"R181-03 retained unsubmitted File/path survive history");
    await memberButton("JS").click();
    await screenshot("r18103-save-history-en");
    const revokedPreview=await memberContext.newPage();
    try{
      let denied;try{denied=await revokedPreview.goto(privateUrl)}catch{throw new Error("Revoked preview navigation failed")}
      check([403,410].includes(denied?.status()),"Previously issued private preview denied by current server authority");
    }finally{await revokedPreview.close()}
    const retry=actionResponse("theme-save");
    await memberButton("Retry exact request").click();
    const replay=await retry;
    check(JSON.stringify(JSON.parse(replay.request().postDataJSON().draft_json))===JSON.stringify(exact),"Grant change preserves exact pending mutation identity");
    check((await replay.json()).status==="replayed","Previously committed save recovered under remaining Theme authority");
    await member.getByRole("status").filter({hasText:"Theme revision saved."}).waitFor();
    await member.waitForURL(u=>u.searchParams.get("revision")===exact.revision_id);
    await memberButton("Settings").click();
    check(JSON.parse(await member.getByLabel("Typed appearance settings",{exact:false}).inputValue()).grant_fixture==="retained","Theme settings retained");
    await memberButton("Assets").click();
    check(await member.getByLabel("Declared relative path").inputValue()==="assets/retained-grant.txt"&&await member.getByText("retained-grant.txt",{exact:true}).isVisible(),"Unsubmitted asset File/path retained after grant change and exact recovery");
    const sample=actionResponse("theme-preview");
    await memberButton("Prepare preview").click();
    const sampleResponse=await sample;
    const sampleRequest=JSON.parse(sampleResponse.request().postDataJSON().draft_json);
    const sampleReceipt=await sampleResponse.json();
    check(sampleRequest.content_id===null&&sampleRequest.content_revision===null&&sampleReceipt.content_revision===null&&sampleReceipt.theme_revision===exact.revision_id,"Author-only sample preview remains usable");
    await link().waitFor();
    await screenshot("r18102-sample-only-en");
    await grant(true);
    await memberButton("Refresh").click();
    await toggle().waitFor();
    check(!(await toggle().isChecked())&&await selected().count()===0,"Restored authority does not resurrect stale private selection");
    await toggle().check();
    await radio.waitFor();await radio.check();
    const restored=actionResponse("theme-preview");
    await memberButton("Prepare preview").click();
    const result=await (await restored).json();
    check(!!result.content_revision&&result.theme_revision===exact.revision_id,"Explicit private selection works after grant restoration");
    await link().waitFor();
    console.log("PASS R181-02: actual ReadContent removal/restoration, state-preserving locale refresh, private metadata/link reconciliation, server denial, sample preview, retained source/settings/File and exact pending replay");

    // Begin a separate native history entry under the restored reader grant,
    // then lose the acknowledgement of an actual immutable ZIP import.
    await memberButton("Back to Themes").click();
    await member.getByRole("heading",{name:"Theme library",exact:true}).waitFor();
    const importLibraryUrl=member.url();
    await memberButton("Open selected revision").click();
    await member.waitForURL(u=>u.searchParams.get("theme")===saved.theme_id&&u.searchParams.get("revision")===saved.revision_id);
    const importWorkspaceUrl=member.url();
    await memberButton("Import theme").click();
    const dialog=member.getByRole("dialog",{name:"Import theme",exact:true});
    await dialog.waitFor();
    await member.getByLabel("Theme bundle",{exact:true}).setInputFiles({name:"grant-history.zip",mimeType:"application/zip",buffer:bytes});
    const importSession=await memberContext.newCDPSession(member);
    let imported,importFailure=false;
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
      await dialog.getByRole("button",{name:"Import as draft",exact:true}).click();
      await dialog.getByRole("status").filter({hasText:"The result is unconfirmed."}).waitFor();
      check(!importFailure&&imported?.status==="saved","Actual ZIP import committed before acknowledgement loss");
    }finally{
      await importSession.send("Fetch.disable");importSession.off("Fetch.requestPaused",interruptedImport);await importSession.detach();
    }
    await member.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    const resume=memberButton("Resume import");
    await resume.waitFor();
    check(await resume.evaluate(el=>el===document.activeElement),"Import recovery retains keyboard focus");
    await grant(false);
    const refreshed=member.waitForResponse(r=>r.request().method()==="GET"&&r.url()===importWorkspaceUrl&&r.request().headers()["x-inertia"]==="true");
    await memberButton("Refresh").click();
    check(!(await (await refreshed).json()).props.editorial_context.can_read,"Current grant refreshed for pending import");
    await member.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor({state:"hidden"});
    await restoreCurrent("goBack",importLibraryUrl,false);
    await member.getByRole("heading",{name:"Theme library",exact:true}).waitFor();
    await restoreCurrent("goForward",importWorkspaceUrl,false);
    await resume.waitFor();
    check(await member.getByText("grant-history.zip",{exact:true}).isVisible(),"R181-03 retains exact pending ZIP File across stale grant history");
    check(await toggle().count()===0&&await selected().count()===0&&await link().count()===0,"R181-03 import recovery never restores revoked private metadata");
    await screenshot("r18103-import-history-en");
    await resume.focus();
    await resume.press("Enter");
    await dialog.waitFor();
    const importRetry=actionResponse("theme-import");
    await dialog.getByRole("button",{name:"Retry exact request",exact:true}).click();
    const importedReplay=await (await importRetry).json();
    check(importedReplay.status==="replayed"&&importedReplay.theme_id===imported.theme_id&&importedReplay.revision_id===imported.revision_id,"R181-03 immutable import retry has the exact identity and no duplicate effect");
    await member.getByRole("status").filter({hasText:"Theme revision saved."}).waitFor();
    await member.waitForURL(u=>u.searchParams.get("theme")===imported.theme_id&&u.searchParams.get("revision")===imported.revision_id);
    await dialog.waitFor({state:"hidden"});
    check(await member.getByRole("heading",{name:"Browser Theme fixture",exact:true}).evaluate(el=>el===document.activeElement),"Exact import recovery focuses workspace heading");
    const importedUrl=member.url();
    await memberButton("JS").click();
    const importedSource=await code().textContent();
    await code().fill(importedSource+" /* retained only while Theme authority remains */");
    await restoreCurrent("goBack",importLibraryUrl,false);
    await member.getByRole("heading",{name:"Theme library",exact:true}).waitFor();
    // Unlike stale historical grants, an actual authoritative Theme denial
    // must retire the old work map; a later restoration must not revive it.
    await grant(false,false);
    const denied=member.waitForResponse(r=>r.request().method()==="GET"&&r.url()===importLibraryUrl&&r.request().headers()["x-inertia"]==="true");
    await memberButton("Refresh").click();
    check((await denied).status()===403,"Actual Theme-author loss denies current native Theme destination");
    const unavailable=member.getByText("Current Theme information could not be refreshed. Last loaded inventory may be out of date; your input and exact recovery remain available.",{exact:true});
    await unavailable.waitFor({timeout:10000});
    await grant(false,true);
    const reauthorized=member.waitForResponse(r=>r.request().method()==="GET"&&r.url()===importLibraryUrl&&r.request().headers()["x-inertia"]==="true");
    await unavailable.locator("..").getByRole("button",{name:"Refresh",exact:true}).click();
    check((await (await reauthorized).json()).props.editorial_context.can_theme,"Current Theme authority deliberately restored");
    await member.getByText("Refreshing theme inventory and recorded appearance…",{exact:true}).waitFor({state:"hidden"});
    await restoreCurrent("goForward",importedUrl,false);
    await memberButton("JS").click();
    check(await code().textContent()===importedSource,"Actual Theme-author loss retires previously retained work");
    console.log("PASS R181-03: actual stale-grant history Back/Forward retains exact Save and Import, source/settings/parent/File, no stale private preview, immutable replay and actual Theme-author loss retires old retained work");
  }finally{await memberContext.close();await admin.close()}
}
