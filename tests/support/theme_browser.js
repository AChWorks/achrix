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
    await page.goto(process.env.MANAGEMENT_URL+"/");
    await page.locator("#login-username").fill("owner");
    await page.locator("#login-password").fill("synthetic-local-a-password");
    if(await page.locator("#login-type").count())await page.locator("#login-type").selectOption("local");
    await page.getByRole("button",{name:"Sign in",exact:true}).click();
    await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
    await page.getByRole("link",{name:"Themes",exact:true}).click();
    await page.getByRole("button",{name:"Create a draft from this theme",exact:true}).click();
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
    await button("Settings").click();
    await page.getByLabel("External resource origins",{exact:false}).fill(JSON.stringify({image:[externalOrigin]}));
    await button("site.js").click();
    await waitCode(originalScript);
    await page.getByRole("button",{name:"Assets",exact:true}).click();
    await page.getByLabel("Declared relative path").fill("assets/fixture.txt");
    await page.getByLabel("Asset file",{exact:true}).setInputFiles({name:"fixture.txt",mimeType:"text/plain",buffer:Buffer.from("synthetic theme asset")});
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
    await button("Built-in theme").click();
    await waitCode("");
    await button("Create a draft from this theme").click();
    await waitCode("");
    await editor.press("Control+z");
    check(await readCode()==="","New draft cannot undo into discarded Theme");
    await button("Browser Theme fixture").click();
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
    const retryResponse=page.waitForResponse(isSave);
    await button("Retry exact request").click();
    const retry=await retryResponse;
    check(JSON.stringify(JSON.parse(retry.request().postDataJSON().draft_json))===JSON.stringify(lost),"Exact Theme retry payload");
    check((await retry.json()).status==="replayed","Retained Theme save replayed");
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
      await button("Save draft").click();
      await button("Reconcile manually").waitFor();
      check(await readCode()===originalScript,"Local source retained on conflict");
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
    await page.getByLabel("Theme bundle",{exact:true}).setInputFiles({name:"theme.zip",mimeType:"application/zip",buffer:bytes});
    await page.getByRole("button",{name:"Import as draft",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Theme revision saved."}).waitFor();
    // Inspect exact proposed resource declarations in existing review,
    // and follow its link to the exact selected revision.
    await button("Select saved revision").click();
    await page.getByRole("status").filter({hasText:"Publication intent saved."}).waitFor();
    await page.getByRole("link",{name:"Review publication",exact:true}).click();
    await page.getByText(externalOrigin,{exact:true}).waitFor();
    const exactLink=page.getByRole("link",{name:"Open revision",exact:true});
    const selectedUrl=new URL(await exactLink.getAttribute("href"),page.url());
    check(selectedUrl.searchParams.has("theme")&&selectedUrl.searchParams.has("revision"),"Review links exact Theme and revision");
    await exactLink.click();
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
    await button("Built-in theme").click();
    await button("Select saved revision").click();
    await page.getByRole("status").filter({hasText:"Publication intent saved."}).waitFor();
    await page.getByRole("button",{name:"Sign out",exact:true}).click();
    await page.locator("#login-username").waitFor();
    const afterLogout=await context.newPage();
    let rejected;try{rejected=await afterLogout.goto(url)}catch{throw new Error("Preview revocation navigation failed")}
    check(rejected?.status()===410,"Preview expires on source logout");
    await afterLogout.close();
    console.log("PASS: Chromium Theme source editing, read-only diff, typed asset upload, actual ZIP export/import, isolated runnable preview and logout invalidation");
  }finally{await context.close()}
}finally{await browser.close()}
