// SPDX-License-Identifier: MPL-2.0
// Run against the actual AChrix executable in the disposable HTTPS fixture.
// Verify computed colors rather than screenshot pixels (WCAG 2.2 SC 1.4.11).
async function checkFieldBoundary(locator,focusTarget=locator,compound=false) {
    await locator.waitFor();
    await focusTarget.focus();
    const result=await locator.evaluate((el,compound)=>{
        const luminance=color=>{
            const channels=color.match(/[\d.]+/g).slice(0,3).map(v=>Number(v)/255);
            return channels.reduce((sum,v,i)=>sum+[.2126,.7152,.0722][i]*(v<=.04045?v/12.92:((v+.055)/1.055)**2.4),0);
        };
        const ratio=(a,b)=>{const x=luminance(a),y=luminance(b);return (Math.max(x,y)+.05)/(Math.min(x,y)+.05)};
        const style=getComputedStyle(el),focus=getComputedStyle(compound?el:document.activeElement);
        const canvas=getComputedStyle(document.documentElement).backgroundColor;
        return {border:Math.min(ratio(style.borderTopColor,'rgb(255, 255, 255)'),ratio(style.borderTopColor,canvas)),width:parseFloat(style.borderTopWidth),focus:Math.min(ratio(focus.outlineColor,'rgb(255, 255, 255)'),ratio(focus.outlineColor,canvas)),focusWidth:parseFloat(focus.outlineWidth),focusStyle:focus.outlineStyle};
    },compound);
    if(result.border<3||result.width<1||result.focus<3||result.focusWidth<2||result.focusStyle==='none')
        throw new Error("Field boundary/focus contrast: "+JSON.stringify(result));
}
async function checkMobileSite(page,expectedAddress) {
    const site=page.locator(".admin-topbar .admin-mobile-site");
    await site.waitFor();
    const actual=await site.getAttribute("title");
    if(actual!==expectedAddress)throw new Error("Mobile site identity: "+actual+" != "+expectedAddress);
    const expected=new URL(expectedAddress);
    if(await site.innerText()!==expected.host+(expected.pathname==='/'?'':expected.pathname))
        throw new Error("Mobile site label loses binding identity");
    // A long path is a presentation stress fixture, not a server binding change.
    const fits=await site.evaluate(el=>{
        const text=el.querySelector("bdi"),previous=text.textContent;
        try{text.textContent="very-long-tenant.example.test/"+("nested-segment/".repeat(15))+"distinct-site";return el.scrollWidth<=el.clientWidth&&document.documentElement.scrollWidth<=innerWidth}
        finally{text.textContent=previous}
    });
    if(!fits)throw new Error("Mobile identity overflows with long address");
}
async function checkControlInventory(page) {
    const button=(name,scope=page)=>scope.getByRole("button",{name,exact:true});
    const field=name=>page.getByLabel(name,{exact:true});
    const rows=page.locator("article[data-site]");
    const first=rows.first();
    const dialog=page.locator("dialog[open]");
    const check=(condition,message)=>{if(!condition)throw new Error(message)};
    const original=await rows.evaluateAll(rs=>rs.map(r=>r.dataset.site));
    const firstId=original[0];
    await first.getByText("Last publication",{exact:true}).waitFor();
    await button("Details",first).click();
    await first.getByText("Active theme",{exact:true}).waitFor();
    await first.getByText("Logical media size (bytes)",{exact:true}).waitFor();
    check(await first.locator("time").count()>0,"Inventory shows observation time");
    const interrupt=url=>url.searchParams.get("action")==="site-observation"&&url.searchParams.get("site")===firstId;
    await page.route(interrupt,route=>route.abort());
    try{
        await button("Refresh").click();
        await first.getByRole("alert").waitFor();
        check(await first.locator("time").count()>0,"Failed refresh retains the dated observation");
        await rows.last().getByText("Last publication",{exact:true}).waitFor();
    }finally{await page.unroute(interrupt)}
    await button("Refresh").click();
    await first.getByRole("alert").waitFor({state:"detached"});
    await page.route(interrupt,route=>route.fulfill({status:404,body:""}));
    try{
        await button("Refresh").click();
        await first.locator("time").first().waitFor({state:"detached"});
        await rows.last().getByText("Last publication",{exact:true}).waitFor();
    }finally{await page.unroute(interrupt)}
    const here=page.url();
    await page.route(here,async route=>{
        const response=await route.fetch();
        const json=await response.json();
        json.props.sites.find(s=>s.id===firstId).enabled=false;
        await route.fulfill({response,json});
    });
    try{
        await button("Refresh").click();
        await first.getByText("Disabled",{exact:true}).waitFor();
        check(!await first.locator("a, time").count()&&!await button("Details",first).count(),"Disabled site loses observations and actions");
        await rows.last().getByText("Last publication",{exact:true}).waitFor();
        await page.getByRole("combobox",{name:"Site status",exact:true}).selectOption("disabled");
        check(await rows.count()===1&&await first.getAttribute("data-site")===firstId,"Filter follows refreshed status");
    }finally{await page.unroute(here)}
    await button("Refresh").click();
    await page.getByText("No sites match these filters.",{exact:true}).waitFor();
    await page.getByRole("combobox",{name:"Site status",exact:true}).selectOption("");
    await first.getByText("Last publication",{exact:true}).waitFor();
    await button("Details",first).waitFor();
    await page.getByRole("combobox",{name:"Sort by",exact:true}).selectOption("reverse");
    check(await first.getAttribute("data-site")===original[1],"Ordering keeps exact site identities");
    await page.getByRole("combobox",{name:"Sort by",exact:true}).selectOption("public");
    await page.getByRole("combobox",{name:"Site status",exact:true}).selectOption("disabled");
    await page.getByText("No sites match these filters.",{exact:true}).waitFor();
    await page.getByRole("combobox",{name:"Site status",exact:true}).selectOption("");
    const search=field("Search address or group");
    const group=page.getByRole("combobox",{name:"Site group",exact:true});
    const create=async name=>{
        await button("Add group").click();
        await field("Group name").fill(name);
        await dialog.getByRole("checkbox").first().check();
        await button("Save",dialog).click();
        await dialog.waitFor({state:"hidden"});
        await button(name,first).waitFor();
    };
    await create("کتاب‌های فارسی");
    await create("Magazine");
    await search.fill("كتابهاي فارسي");
    check(await rows.count()===1&&await first.getAttribute("data-site")===firstId,"Persian group search");
    await search.fill("");
    await page.reload();
    await button("Magazine",first).click();
    check(await rows.count()===1&&await button("کتاب‌های فارسی",first).count()===1,"Independent shared group memberships persist");
    await button("Edit group").click();
    await field("Group name").fill("Magazine updated");
    await dialog.getByRole("checkbox").last().check();
    await button("Save",dialog).click();
    await dialog.waitFor({state:"hidden"});
    check(await rows.count()===2&&await button("Magazine updated",rows.last()).count()===1,"Editing the selected group updates its membership");
    const remove=async()=>{
        await button("Edit group").click();
        await button("Delete group",dialog).click();
        await button("Delete group",dialog).click();
        await dialog.waitFor({state:"hidden"});
        check(await group.inputValue()==="","Deleted group clears filter");
    };
    await remove();
    await button("کتاب‌های فارسی",first).click();
    await remove();
    check(await rows.count()===2&&await page.getByRole("link",{name:"Open",exact:true}).count()===2,"Deleting groups preserves both destinations");
    console.log("PASS: Control inventory, stale refresh, details, search, order, filters, overlapping groups and site-preserving removal");
}

async function checkManagementBrowser(page, context, { management, control, publicOrigin }) {
    const a = management + "/", b = management + "/team";
    const check = (condition, label) => { if (!condition) throw new Error(label); };
    const errors = [];
    page.on("pageerror", error => {errors.push(error.message);console.error("Browser error:",error.stack||error.message)});
    const visit = async (url) => {
        const response = await page.goto(url);
        check(response?.status() === 200, "Management navigation failed");
    };
    const login = async (address, password) => {
        await visit(address);
        await checkFieldBoundary(page.locator("#login-username"));
        await checkFieldBoundary(page.locator("#login-password").locator(".."),page.locator("#login-password"));
        await page.locator("#login-username").fill("owner");
        await page.locator("#login-password").fill(password);
        const namespace = page.locator("#login-type");
        if (await namespace.count()) await namespace.selectOption("local");
        await page.getByRole("button", {name:"Sign in",exact:true}).click();
        await page.getByRole("button", {name:"Sign out",exact:true}).waitFor();
        check(new URL(page.url()).pathname === new URL(address).pathname,
            "Login must retain the actual management address");
    };

    const accountForm = (prefix) => page.locator("form").filter({has:page.locator("#"+prefix+"-login")});
    const linkForm = () => page.locator("form").filter({has:page.locator("#link-identity")});
    const accountRows = () => page.locator("section").filter({has:page.getByRole("heading",{name:"Accounts",exact:true})});
    const countAccount = name => accountRows().getByText(name,{exact:true}).count();
    const fillPassword = async (prefix,password) => {
        await page.locator("#"+prefix+"-password").fill(password);
        await page.locator("#"+prefix+"-confirm").fill(password);
    };
    const pendingCount = () => page.evaluate(() => {
        let count=0;
        for(let i=0;i<sessionStorage.length;i++) {
            const key=sessionStorage.key(i);
            if(!key?.startsWith('["achrix.creation",'))continue;
            const value=JSON.parse(sessionStorage.getItem(key));
            if(Object.keys(value).some(k=>/password|secret|hash/i.test(k)))throw new Error("Secret in recovery storage");
            count++;
        }
        return count;
    });
    const interrupted = async (action,form,button,commit=true) => {
        // Chromium itself sends the real request. Pause the actual server
        // response (or, for the unreceived case, the request before send)
        // and fail just that visit; no second HTTP client or product hook.
        const session=await context.newCDPSession(page);
        let id,ack,failure;
        const track=request=>{
            if(request.method()==="POST"&&new URL(request.url()).searchParams.get("action")===action)
                id=request.postDataJSON().creation_id;
        };
        const handler=async event=>{
            try {
                if(event.request.method!=="POST"){
                    await session.send("Fetch.continueRequest",{requestId:event.requestId});
                    return;
                }
                ack=event.responseStatusCode;
                await session.send("Fetch.failRequest",{requestId:event.requestId,errorReason:"Failed"});
            } catch(error) {
                failure=String(error.message).split("\n")[0];
            }
        };
        page.on("request",track);
        session.on("Fetch.requestPaused",handler);
        await session.send("Fetch.enable",{patterns:[{
            urlPattern:"*action="+action+"*",requestStage:commit?"Response":"Request"
        }]});
        try {
            await form.getByRole("button",{name:button,exact:true}).click();
            await form.getByRole("button",{name:"Retry creation",exact:true}).waitFor();
            await page.waitForFunction(()=>Array.from(document.querySelectorAll("button")).some(b=>b.textContent==="Retry creation"&&!b.disabled));
            check(!failure,"Chromium interruption failed: "+failure);
            check(typeof id==="string"&&id.length>0,"Original operation identity");
            if(commit)check(ack===303,"Actual server acknowledgement was not successful: "+ack);
            check(await pendingCount()===1,"One non-secret pending creation");
            return id;
        } finally {
            await session.send("Fetch.disable");
            session.off("Fetch.requestPaused",handler);
            page.off("request",track);
            await session.detach();
        }
    };
    const remount = async (form) => {
        await page.reload();
        await form.getByRole("button",{name:"Retry creation",exact:true}).waitFor();
        check(await pendingCount()===1,"Remount must retain pending identity");
    };
    const retry = async (action,form,id,outcome) => {
        const sequence=[];
        const listener=request=>{
            const u=new URL(request.url());
            if(request.method()==="GET"&&u.searchParams.get("view")==="accounts")sequence.push("read");
            if(request.method()==="POST"&&u.searchParams.get("action")===action)sequence.push(request.postDataJSON().creation_id);
        };
        page.on("request",listener);
        try {
            await form.getByRole("button",{name:"Retry creation",exact:true}).click();
            await page.getByRole("status").filter({hasText:outcome}).waitFor();
            check(sequence.indexOf("read")!==-1&&sequence.indexOf("read")<sequence.indexOf(id),
                "Authorized current Accounts read must precede exact POST retry");
            check(sequence.filter(x=>x===id).length===1,"One exact operation retry");
            check(await pendingCount()===0,"Confirmed operation must clear pending intent");
        } finally { page.off("request",listener); }
    };

    await login(a, "synthetic-local-a-password");
    await page.getByRole("heading",{name:"Overview",exact:true}).waitFor();
    await page.getByRole("heading",{name:/^(Live content|Last recorded content)$/}).waitFor();
    await page.setViewportSize({width:1280,height:844});
    await page.getByRole("heading",{name:"Content by type",exact:true}).waitFor();
    await page.getByRole("heading",{name:"Recent content",exact:true}).waitFor();
    const evidence=process.env.ACHRIX_TEST_UI_EVIDENCE_DIR;
    if(evidence)await page.screenshot({path:evidence+"/overview-en.jpg",type:"jpeg",quality:76});
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    if(evidence)await page.screenshot({path:evidence+"/overview-fa.jpg",type:"jpeg",quality:76});
    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Overview RTL mobile overflow");
    await checkMobileSite(page,publicOrigin+"/");
    await checkFieldBoundary(page.locator("#interface-language"));
    if(evidence)await page.screenshot({path:evidence+"/overview-fa-mobile.jpg",type:"jpeg",quality:76});
    await page.locator("#interface-language").selectOption("en");
    await page.waitForFunction(()=>document.documentElement.dir==="ltr");
    await checkMobileSite(page,publicOrigin+"/");
    const menu=page.getByRole("button",{name:"Open navigation",exact:true});
    await menu.focus();
    await page.keyboard.press("Enter");
    const drawer=page.getByRole("dialog",{name:"Management",exact:true});
    await drawer.waitFor();
    check(await drawer.getByRole("link",{name:"Overview",exact:true}).getAttribute("aria-current")==="page","Mobile current navigation state");
    if(evidence)await page.screenshot({path:evidence+"/overview-en-drawer.jpg",type:"jpeg",quality:76});
    await page.keyboard.press("Escape");
    await drawer.waitFor({state:"hidden"});
    check(await menu.evaluate(el=>el===document.activeElement),"Drawer dismissal restores focus");
    await page.setViewportSize({width:1280,height:844});
    await page.evaluate(() => {
        window.achrixNavigationMarker = true;
        window.achrixShellMarker = document.querySelector(".admin-topbar");
    });
    const navigationRequests=[];
    const trackNavigation=r=>{if(r.method()==="GET"&&new URL(r.url()).searchParams.get("view")==="accounts")navigationRequests.push(r)};
    page.on("request",trackNavigation);
    const navigationStart=Date.now();
    await page.getByRole("link", {name:"Accounts",exact:true}).click();
    await page.getByRole("heading", {name:"Accounts",exact:true}).first().waitFor();
    page.off("request",trackNavigation);
    check(navigationRequests.length===1,"Ordinary Accounts navigation makes one management GET");
    const navigationResponse=await navigationRequests[0].response();
    const navigationSizes=await navigationRequests[0].sizes();
    console.log("Navigation observation: accounts GET="+navigationRequests.length+
        " response_body_bytes="+navigationSizes.responseBodySize+" click_to_heading_ms="+(Date.now()-navigationStart));
    check(navigationResponse.headers()["x-inertia"]==="true","Navigation uses native Inertia");
    check(await page.evaluate(()=>window.achrixShellMarker===document.querySelector(".admin-topbar")),"Shell survives ordinary navigation");
    await page.goBack();
    await page.getByRole("heading",{name:"Overview",exact:true}).waitFor();
    await page.goForward();
    await page.getByRole("heading",{name:"Accounts",exact:true}).first().waitFor();
    check(await page.evaluate(()=>window.achrixShellMarker===document.querySelector(".admin-topbar")),"Shell survives browser history navigation");
    await page.getByRole("link", {name:"Settings",exact:true}).click();
    await page.getByRole("heading", {name:"Settings",exact:true}).first().waitFor();
    await page.getByRole("link",{name:"Open operations",exact:true}).focus();
    await page.keyboard.press("Enter");
    await page.getByRole("heading",{name:"Operations",exact:true}).waitFor();
    await page.locator("#operations-status").locator("..").getByText("Responded to this request",{exact:true}).waitFor();
    await page.getByRole("heading",{name:"Installation scope",exact:true}).waitFor();
    await page.getByRole("button",{name:"Refresh",exact:true}).click();
    await page.getByRole("button",{name:"Refresh",exact:true}).waitFor();
    const operationsPattern = url => url.searchParams.get("view")==="operations";
    const abortObservation = route => route.abort("internetdisconnected");
    await page.route(operationsPattern,abortObservation);
    await page.getByRole("button",{name:"Refresh",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"Refresh was not confirmed."}).waitFor();
    await page.unroute(operationsPattern,abortObservation);
    await page.getByRole("button",{name:"Refresh",exact:true}).click();
    await page.getByRole("button",{name:"Refresh",exact:true}).waitFor();
    check(await page.getByRole("alert").filter({hasText:"Refresh was not confirmed."}).count()===0,"Reconnection clears stale observation warning");
    await page.locator("summary").filter({hasText:"Diagnostics"}).focus();
    await page.keyboard.press("Enter");
    check(await page.getByText("Site identity",{exact:true}).isVisible(),"Keyboard expands operation details");
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    for (const width of [390,1280]){
        await page.setViewportSize({width,height:844});
        check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Operations RTL overflow");
    }
    await page.locator("#interface-language").selectOption("en");
    await page.waitForFunction(()=>document.documentElement.dir==="ltr");
    await page.getByRole("link",{name:"Back to settings",exact:true}).click();
    await page.getByRole("heading",{name:"Settings",exact:true}).first().waitFor();
    check(await page.evaluate(() => window.achrixNavigationMarker === true),
        "Ordinary management navigation must not reload the document");
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(() => document.documentElement.dir === "rtl");
    for (const width of [390, 1280]) {
        await page.setViewportSize({width,height:844});
        check(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
            "RTL management layout overflows its viewport");
    }
    await page.locator("#interface-language").selectOption("en");
    await page.waitForFunction(() => document.documentElement.dir === "ltr");
    if (process.env.ACHRIX_TEST_INSTALLED_LANGUAGE === "de") {
        const selector=page.locator("#interface-language");
        check(await selector.locator('option[value="de"]').count()===1,"Installed locale available after restart");
        check(await selector.locator('option[value="it"]').count()===0,"Malformed optional locale excluded");
        await selector.selectOption("de");
        await page.getByRole("heading",{name:"Einstellungen <Test>",exact:true}).first().waitFor();
        check(await page.locator("html").getAttribute("lang")==="de","Installed locale is selected");
        check(await page.getByRole("link",{name:"Accounts",exact:true}).count()===1,"Missing installed-locale message uses English fallback");
        check(await page.locator("test").count()===0,"Translation markup remains text");
        await selector.selectOption("en");
        await page.getByRole("heading",{name:"Settings",exact:true}).first().waitFor();
        console.log("PASS: new data-only locale after service restart, malformed optional locale isolation, fallback and escaped text");
    }
    console.log("PASS: actual root login, native Inertia no-document-reload navigation, Persian RTL/mobile and desktop");
    await checkExplicitRevisionEditing(page, context);
    const editorial = await checkEditorialBrowser(page, context);
    await checkPublicationDivergence(page,editorial);
    await checkPublicSettingsBrowser(page);

    await page.getByRole("link",{name:"Accounts",exact:true}).click();
    const create=page.getByRole("button",{name:"Create account",exact:true,expanded:false});
    await create.focus();
    await page.keyboard.press("Enter");
    const local=accountForm("local-create");
    const localPassword="  synthetic browser local password  ";
    const localName="browser-recovery-local";
    await page.locator("#local-create-login").fill(localName);
    await fillPassword("local-create",localPassword);
    await page.locator("#local-create-confirm").fill("synthetic mismatched password");
    await local.getByRole("button",{name:"Create account",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"The passwords do not match."}).waitFor();
    check(await pendingCount()===0&&await countAccount(localName)===0,"Known mismatch must not create or remain uncertain");
    await fillPassword("local-create",localPassword);
    const localId=await interrupted("create-local",local,"Create account");
    // A background library refresh must not consume the flash notice
    // meant for the next page after a committed POST lost its redirect.
    const refreshed=await page.request.get(a+"?action=media-list");
    check(refreshed.status()===200,"Background Media list");
    await refreshed.dispose();
    await remount(local);
    await page.getByRole("status").filter({hasText:"Account or identity created."}).waitFor();
    check(await page.locator("#local-create-login").inputValue()===localName,"Local intent restored");
    check(await page.locator("#local-create-password").inputValue()===""&&await page.locator("#local-create-confirm").inputValue()==="","No recovered plaintext password");
    check(await countAccount(localName)===1,"Committed local account visible after lost acknowledgement");
    // Qualify recovery in both directions and an Inertia component remount.
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"RTL recovery layout overflow");
    await page.locator("#interface-language").selectOption("en");
    await page.waitForFunction(()=>document.documentElement.dir==="ltr");
    await page.getByRole("button",{name:"Open navigation",exact:true}).click();
    await page.getByRole("link",{name:"Settings",exact:true}).click();
    await page.getByRole("heading",{name:"Settings",exact:true}).first().waitFor();
    await page.getByRole("button",{name:"Open navigation",exact:true}).click();
    await page.getByRole("link",{name:"Accounts",exact:true}).click();
    await local.getByRole("button",{name:"Retry creation",exact:true}).waitFor();
    await fillPassword("local-create",localPassword);
    await retry("create-local",local,localId,"The existing account or identity matches this request.");
    check(await countAccount(localName)===1,"No duplicate local account");
    await page.locator("#local-create-login").fill(localName);
    await fillPassword("local-create",localPassword);
    await local.locator("input[type=checkbox]").first().check();
    await local.getByRole("button",{name:"Create account",exact:true}).click();
    await page.locator("#local-create-taken").waitFor();
    check(await countAccount(localName)===1&&await pendingCount()===0,"Known duplicate directs to existing permissions");
    await page.locator("#local-create-login").fill("");
    await page.locator("#local-create-taken").waitFor({state:"detached"});
    await page.setViewportSize({width:1280,height:844});

    // A lost request before the server received it is also uncertain. It
    // must retain the same key, not create a fresh key merely on remount.
    const absentName="browser-recovery-not-received";
    await page.locator("#local-create-login").fill(absentName);
    await fillPassword("local-create",localPassword);
    const absentId=await interrupted("create-local",local,"Create account",false);
    await remount(local);
    check(await countAccount(absentName)===0,"Unsent request must have no account");
    await fillPassword("local-create",localPassword);
    await retry("create-local",local,absentId,"Account or identity created.");
    check(await countAccount(absentName)===1,"Absent operation created exactly once");

    // Deliberate current grant change after an unacknowledged create:
    // inspect the actual row and never replay the stale desired grants.
    const driftName="browser-recovery-drift";
    await page.locator("#local-create-login").fill(driftName);
    await fillPassword("local-create",localPassword);
    await interrupted("create-local",local,"Create account");
    await remount(local);
    const driftRow=accountRows().locator("tbody").filter({has:page.getByText(driftName,{exact:true})});
    await driftRow.getByRole("button",{name:"Manage",exact:true}).click();
    await driftRow.getByLabel("Edit drafts",{exact:true}).check();
    await driftRow.getByRole("button",{name:"Save",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Permissions saved."}).waitFor();
    await fillPassword("local-create",localPassword);
    let driftPosts=0;
    const trackDrift=request=>{if(request.method()==="POST"&&new URL(request.url()).searchParams.get("action")==="create-local")driftPosts++};
    page.on("request",trackDrift);
    await local.getByRole("button",{name:"Retry creation",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"Existing account state differs."}).waitFor();
    page.off("request",trackDrift);
    check(driftPosts===0&&await countAccount(driftName)===1&&await driftRow.getByText("Read content · Edit drafts",{exact:true}).count()===1,
        "Retained grants must not be overwritten or duplicated");
    await local.getByRole("button",{name:"Start a new creation",exact:true}).click();
    await local.getByRole("button",{name:"Create account",exact:true}).waitFor();
    check(await pendingCount()===0&&await page.locator("#local-create-login").inputValue()==="","Explicit new operation clears only pending intent");
    console.log("PASS: browser local create known failure, interrupted committed/unreceived requests, remount/RTL, exact retries, drift reconciliation and explicit new operation");

    // Ordinary UI-created accounts exercise the already-approved distinct
    // grants in fresh browser contexts. The parent administrator remains
    // logged in and controls only the disposable member account.
    const draftName="browser-draft-only";
    await page.locator("#local-create-login").fill(draftName);
    await fillPassword("local-create",localPassword);
    await local.getByLabel("Read content",{exact:true}).uncheck();
    await local.getByLabel("Edit drafts",{exact:true}).check();
    await local.getByRole("button",{name:"Create account",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Account or identity created."}).waitFor();
    const selectReady=async enabled=>{
        const row=accountRows().locator("tbody").filter({has:page.getByText(draftName,{exact:true})});
        await row.getByRole("button",{name:"Manage",exact:true}).click();
        const grant=row.getByLabel("Select ready images",{exact:true});
        check(await grant.isChecked()!==enabled,"Ready image access requires explicit selection");
        await grant.setChecked(enabled);
        await row.getByRole("button",{name:"Save",exact:true}).click();
        // "Edit drafts" is also a label inside the still-open form.
        // Observe the acknowledged grants in the account summary only.
        await grant.waitFor({state:"detached"});
        await row.locator("tr").first().getByText(enabled?"Edit drafts · Select ready images":"Edit drafts",{exact:true}).waitFor();
    };
    await checkEditorialRoles(context,a,editorial,{reader:localName,drafter:draftName,password:localPassword,selectReady});
    await checkWorkspaceRecovery(page,context,a,draftName,localPassword);

    await login(b, "synthetic-local-b-password");
    check(await page.getByRole("link", {name:"Accounts",exact:true}).count() === 0,
        "Member navigation must not display administrator controls");
    await login(control, "synthetic-control-password");
    await page.getByRole("heading", {name:"Sites",exact:true}).first().waitFor();
    const manage = page.getByRole("link", {name:"Open",exact:true});
    check(await manage.count() === 2, "Control inventory");
    await checkControlInventory(page);
    const selectSite = async index => {
        const target = await manage.nth(index).getAttribute("href");
        check(!!target, "Selected-site destination");
        await manage.nth(index).click();
        await page.waitForURL(new URL(target,page.url()).href);
        await page.getByRole("heading",{name:"Overview",exact:true}).first().waitFor();
        await page.getByRole("link",{name:"Accounts",exact:true}).click();
        await page.getByRole("heading", {name:"Accounts",exact:true}).first().waitFor();
    };
    const backToSites = async () => {
        await page.getByRole("link",{name:"Back to sites",exact:true}).click();
        await page.getByRole("heading",{name:"Sites",exact:true}).first().waitFor();
    };
    const inventorySearch=page.getByLabel("Search address or group",{exact:true});
    await inventorySearch.fill("localhost");
    await selectSite(1);
    await backToSites();
    check(await inventorySearch.inputValue()==="localhost","Back to sites keeps the inventory query");
    await inventorySearch.fill("");
    await selectSite(1);
    check((await page.locator("main").innerText()).includes(b), "Selected-site address");
    const selectedAddress=await page.locator(".admin-shell > .admin-sidebar .admin-site").getAttribute("title");
    check(new URL(selectedAddress).pathname!=="/","Selected nested public site");
    await page.setViewportSize({width:320,height:844});
    await checkMobileSite(page,selectedAddress);
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    await checkMobileSite(page,selectedAddress);
    await checkFieldBoundary(page.locator("#interface-language"));
    await page.locator("#interface-language").selectOption("en");
    await page.waitForFunction(()=>document.documentElement.dir==="ltr");
    await page.setViewportSize({width:1280,height:844});
    console.log("PASS: mobile selected-site identity, long addresses and actual field/focus contrast in both locales");
    console.log("PASS: actual nested login, member navigation, separate Control login and one selected-site view");

    await page.getByRole("button",{name:"Create shared identity",exact:true,expanded:false}).click();
    const shared=accountForm("shared-create");
    const sharedName="browser-recovery-shared";
    const sharedPassword="synthetic browser shared password";
    await page.locator("#shared-create-login").fill(sharedName);
    await fillPassword("shared-create",sharedPassword);
    const sharedId=await interrupted("create-shared",shared,"Create shared identity");
    // Installation-owned shared identity intent survives selected-site
    // navigation; site-local creation intent is scoped separately.
    await backToSites();
    await selectSite(0);
    await shared.getByRole("button",{name:"Retry creation",exact:true}).waitFor();
    check(await page.locator("#shared-create-login").inputValue()===sharedName,"Shared creation remains installation-owned");
    await backToSites();
    await selectSite(1);
    await remount(shared);
    check(await page.locator("#shared-create-login").inputValue()===sharedName&&await page.locator("#shared-create-password").inputValue()==="","Shared intent without password restored");
    check(await page.locator("#link-identity option").filter({hasText:sharedName}).count()===1,"One committed shared identity");
    await fillPassword("shared-create",sharedPassword);
    await retry("create-shared",shared,sharedId,"The existing account or identity matches this request.");
    check(await page.locator("#link-identity option").filter({hasText:sharedName}).count()===1,"No duplicate shared identity");
    console.log("PASS: browser shared identity interrupted acknowledgement, installation scope, remount, exact password retry and retained identity");

    await page.getByRole("button",{name:"Link a shared identity to this site",exact:true,expanded:false}).click();
    const linked=linkForm();
    await page.locator("#link-identity").selectOption(sharedId);
    const linkId=await interrupted("create-linked",linked,"Link a shared identity to this site");
    await remount(linked);
    check(await page.locator("#link-identity").inputValue()===sharedId&&await countAccount(sharedName)===1,"Retained membership and exact selected identity");
    await backToSites();
    await selectSite(0);
    check(await linked.getByRole("button",{name:"Retry creation",exact:true}).count()===0,"Membership recovery must not cross site targets");
    await backToSites();
    await selectSite(1);
    await linked.getByRole("button",{name:"Retry creation",exact:true}).waitFor();
    await retry("create-linked",linked,linkId,"The existing account or identity matches this request.");
    check(await countAccount(sharedName)===1,"No duplicate membership");
    await page.locator("#link-identity").selectOption(sharedId);
    await linked.getByRole("button",{name:"Link a shared identity to this site",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"Existing account state differs."}).waitFor();
    check(await pendingCount()===0&&await countAccount(sharedName)===1,"Known membership conflict must not create or remain uncertain");
    console.log("PASS: browser membership interrupted acknowledgement, target isolation, remount, exact retry and known conflict");

    const scoped = (await context.cookies()).filter(c => c.name.startsWith("achrix_session_"));
    check(scoped.length === 3 && scoped.every(c => c.secure && c.httpOnly), "Expected three scoped sessions");
    check(scoped.filter(c => c.domain === "localhost").map(c=>c.path).sort().join(",") === "/,/team",
        "Distinct same-host management paths");
    check(scoped.some(c=>c.domain==="127.0.0.1" && c.path==="/control"),"Control hostname/path");

    await visit(b);
    await page.getByRole("button",{name:"Sign out",exact:true}).click();
    await page.locator("#login-username").waitFor();
    await visit(a);
    await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
    await visit(control);
    await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
    await visit(publicOrigin + "/");
    check(await page.evaluate(() => document.body.dataset.fixture) === "a", "Public fixture A");
    check((await context.cookies([publicOrigin + "/"])).every(c=>!c.name.startsWith("achrix_session_")),
        "Distinct public hostname must not carry management sessions");
    await visit(publicOrigin + "/news/");
    check(await page.evaluate(() => document.body.dataset.fixture) === "b", "Public fixture B");
    check(errors.length === 0, "Unexpected JavaScript errors");
    console.log("PASS: actual Chromium scoped logout and isolated synthetic public origin; no page errors");
}


// Real top-level browser navigation: no shared cookies between hosts and
// no password re-entry at the destination. The fixture supplies both
// origins and the synthetic memberships created by the route regression.
async function checkLinkedBrowser(page, context, a, b, control) {
    const check = (condition,label)=>{ if(!condition)throw new Error(label); };
    const logout=async()=>{await page.getByRole("button",{name:"Sign out",exact:true}).click();await page.locator("#login-username").waitFor();};
    const login=async(address,name,password,kind)=>{
        await page.goto(address);
        await page.locator("#login-username").fill(name);
        await page.locator("#login-password").fill(password);
        if(await page.locator("#login-type").count())await page.locator("#login-type").selectOption(kind);
        await page.getByRole("button",{name:"Sign in",exact:true}).click();
        await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
    };
    const switchTo=async(address)=>{
        const selector=page.locator(".admin-shell > .admin-sidebar button.admin-site");
        await selector.press("Enter");
        check(await selector.getAttribute("aria-expanded")==="true","Authorized destinations are expanded");
        const destination=page.locator("#switch-sites form").filter({has:page.getByTitle(address,{exact:true})});
        await destination.getByRole("button").click();
        await page.waitForURL(u=>u.origin===new URL(address).origin&&u.pathname===new URL(address).pathname&&!u.searchParams.has("action")&&!u.hash);
        await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
    };
    const local="browser-recovery-local", shared="browser-recovery-shared";
    const localPassword="  synthetic browser local password  ", sharedPassword="synthetic browser shared password";
    await login(a,local,localPassword,"local");
    const accountIdentity=async()=>{
        const details=page.locator("details").filter({has:page.locator("summary").filter({hasText:/^Account$/})});
        await details.waitFor();
        if(!await details.evaluate(el=>el.open))await details.locator("summary").click();
        const id=await details.getByText(/Account ID [0-9]+/).innerText();
        check(/Account ID [0-9]+/.test(id),"Advanced account identity is visible");
        return id.match(/Account ID [0-9]+/)[0];
    };
    const oldAccount=await accountIdentity();
    await page.getByRole("button",{name:"Connect an existing shared identity",exact:true}).click();
    await page.locator("#associate-current").fill(localPassword);
    await page.locator("#associate-login").fill(shared);
    await page.locator("#associate-password").fill(sharedPassword);
    await page.getByLabel("I confirm that this account will use the selected shared identity instead of its local sign-in.").check();
    await page.getByRole("button",{name:"Connect an existing shared identity",exact:true}).click();
    await page.getByRole("status").filter({hasText:"The existing account is connected to the shared identity."}).waitFor();
    check((await accountIdentity())===oldAccount,"Stable account identity");
    await switchTo(b);
    check((await page.locator("header").first().innerText()).includes(shared),"Shared target actor");
    await switchTo(a);
    check((await accountIdentity())===oldAccount,"Matching source retained");
    await page.goto(b);
    await logout();
    await login(b,"owner","synthetic-local-b-password","local");
    await page.goto(a);
    await switchTo(b);
    await page.getByRole("alert").filter({hasText:"A different account is already signed in"}).waitFor();
    check((await page.locator("header").first().innerText()).includes("owner"),"Different destination account retained");
    await logout();
    await page.goto(a);
    await switchTo(b);
    check((await page.locator("header").first().innerText()).includes(shared),"New target after logout");
    await page.goto(control);
    await login(control,"owner","synthetic-control-password","local");
    const selected=page.locator("article[data-site]").filter({has:page.getByText(b,{exact:true})});
    await selected.getByRole("link",{name:"Accounts",exact:true}).click();
    await page.getByRole("button",{name:"Recover account",exact:true}).waitFor();
    await page.getByRole("button",{name:"Recover account",exact:true}).click();
    const recovery=page.locator("form").filter({has:page.getByLabel("I confirm this exact account should be connected to the selected shared identity.")});
    await recovery.locator("select").selectOption({label:"web-reassociation-shared"});
    await recovery.getByLabel("I confirm this exact account should be connected to the selected shared identity.").check();
    await recovery.getByRole("button",{name:"Recover account",exact:true}).click();
    await page.getByRole("status").filter({hasText:"The existing account is connected to the shared identity."}).waitFor();
    check(await page.getByRole("button",{name:"Recover account",exact:true}).count()===0,"Recovered exact unlinked account");
    console.log("PASS: actual Chromium explicit account association, cross-origin shared switch in both directions, matching destination, different-identity refusal and selected-site recovery");
}

// The actual product editor and publication UI, not a standalone Tiptap
// prototype. Interruption affects only the synthetic browser visit.
async function checkPublicSettingsBrowser(page) {
    const check=(condition,label)=>{if(!condition)throw new Error(label)};
    const link=name=>page.getByRole("link",{name,exact:true});
    const button=name=>page.getByRole("button",{name,exact:true});
    const status=text=>page.getByRole("status").filter({hasText:text}).waitFor();
    const state=()=>page.evaluate(async()=>{
        const url=new URL(location.href);
        url.searchParams.set("action","public-settings");
        const response=await fetch(url,{headers:{Accept:"application/json"}});
        if(!response.ok)throw new Error("Settings state HTTP "+response.status);
        return response.json();
    });
    await link("Settings").click();
    await page.getByRole("heading",{name:"Public site settings",exact:true}).waitFor();
    const before=await state();
    if(!before.selected_revision&&!before.intended_revision&&!before.active_revision){
        await status("Built-in settings selected.");
        check(await page.getByText("This selection matches the active settings.",{exact:true}).count()===0,"Defaults do not imply publication");
    }
    await page.getByLabel("Site title",{exact:true}).fill("Browser public settings");
    for(const slot of ["logo","favicon"]){
        await button("Choose "+slot).click();
        const picker=page.getByRole("dialog",{name:"Choose image",exact:true});
        await picker.getByRole("button",{name:"Choose image",exact:true}).first().click();
        check(!await picker.getByLabel("Alternative text").count(),"Identity picker uses the site title for the home link");
        await picker.getByRole("button",{name:"Insert image",exact:true}).click();
        await picker.waitFor({state:"hidden"});
    }
    // The textarea's retained default text can participate in the label
    // text read by getByLabel. Locate the associated accessible textbox.
    await page.getByRole("textbox",{name:/^Site description/}).fill("Versioned public description");
    const visits=[];
    const observe=request=>{if(request.isNavigationRequest()||request.headers()["x-inertia"])visits.push(request.method())};
    page.on("request",observe);
    await button("Sessions").focus();
    await page.keyboard.press("Enter");
    await page.getByLabel("Use installation default",{exact:true}).waitFor();
    page.off("request",observe);
    check(!visits.length,"Switching to Sessions stays local");
    await button("Save").click();
    await page.getByText("Settings saved.",{exact:true}).waitFor();
    page.on("request",observe);
    await button("General").click();
    check(await page.getByLabel("Site title",{exact:true}).inputValue()==="Browser public settings","Session policy is separate and retains the public draft");
    await button("Discovery").click();
    await page.getByLabel("Opt out of GPTBot training crawling",{exact:true}).check();
    await button("Navigation").click();
    await button("Add link").click();
    await button("General").click();
    await button("Save settings draft").click();
    await page.waitForFunction(()=>document.activeElement?.closest("[data-navigation]"));
    page.off("request",observe);
    check(!visits.length,"Settings groups and validation stay local");
    await page.getByLabel("Link label",{exact:true}).last().fill("Sample navigation");
    await page.getByLabel("Link address",{exact:true}).last().fill("/fixture-publication");
    await button("Add sublink").last().press("Enter");
    await page.getByLabel("Link label",{exact:true}).last().fill("تازه‌ها");
    await page.getByLabel("Link address",{exact:true}).last().fill("latest");
    await button("Add menu").press("Enter");
    await page.getByLabel("Menu name",{exact:true}).last().fill("About");
    await page.getByRole("combobox",{name:"Placement"}).last().selectOption("footer");
    await button("Add link").last().press("Enter");
    await page.getByLabel("Link label",{exact:true}).last().fill("Contact");
    await page.getByLabel("Link address",{exact:true}).last().fill("contact");
    await button("Save settings draft").click();
    await status("Settings draft saved.");
    await status("Select it to include it.");
    const saved=await state();
    check(saved.head_revision!==before.head_revision&&saved.active_revision===before.active_revision&&saved.intended_revision===before.intended_revision,"Save must only create an immutable settings draft");
    check(saved.settings.title==="Browser public settings"&&saved.settings.discovery.openai_training_opt_out,"Exact saved settings");
    const menus=saved.settings.navigation;
    check(menus.at(-2).links.at(-1).children[0].href==="latest"&&menus.at(-1).placement==="footer"&&menus.at(-1).links[0].label==="Contact","Nested and placed links saved together");
    await button("Select saved revision").click();
    await status("Publication intent saved.");
    await status("Review publication and confirm to update the live site.");
    const selected=await state();
    check(saved.settings.logo?.sourceRevision&&saved.settings.favicon?.sourceRevision===saved.settings.logo.sourceRevision,"Both identity slots retain exact shared Media");
    check(selected.intended_revision===saved.head_revision&&selected.active_revision===before.active_revision,"Selection must not activate settings");
    await link("Review publication").click();
    await page.getByRole("heading",{name:"Other changes",exact:true}).waitFor();
    check(await page.getByText("Browser public settings",{exact:true}).count()>0,"Review presents the selected settings difference");
    check(!(await page.locator(".admin-changes").innerText()).includes("No pending content changes."),"Settings changes appear in the main review");
    await page.getByText("Changes to categories and tags have their own publication review.",{exact:true}).waitFor();
    await page.getByRole("button",{name:/^(Publish now|Update now|Publish all reviewed changes)$/}).click();
    await page.locator("dialog[open]").getByText(/Public site settings/).waitFor();
    await page.locator("dialog[open] .admin-primary").click();
    await status("Generation activation confirmed.");
    await link("Settings").click();
    await page.getByRole("heading",{name:"Public site settings",exact:true}).waitFor();
    await status("This selection matches the active settings.");
    check((await state()).active_revision===saved.head_revision,"Applied generation owns exact settings revision");
    await button("Select built-in defaults").click();
    await status("Publication intent saved.");
    await link("Review publication").click();
    await page.getByRole("button",{name:/^(Publish now|Update now|Publish all reviewed changes)$/}).click();
    await page.locator("dialog[open]").getByText(/Public site settings/).waitFor();
    await page.locator("dialog[open] .admin-primary").click();
    await status("Generation activation confirmed.");
    await link("Settings").click();
    await page.getByRole("heading",{name:"Public site settings",exact:true}).waitFor();
    const restored=await state();
    check(restored.active_revision===null&&restored.head_revision===saved.head_revision,"Built-in selection is reversible without rewriting saved history");
    console.log("PASS: actual browser versioned public settings, draft/selection/activation distinction, exact review, provider opt-out and reversible defaults");
}

// Native sign-out/sign-in in a second tab must leave the original editor
// mounted. Only the intended workspace actor may consume retained input.
async function signInInTab(tab,address,name,password){
    await tab.goto(address);
    const logout=tab.getByRole("button",{name:"Sign out",exact:true});
    if(await logout.count()){
        await logout.click();
        await tab.locator("#login-username").waitFor();
    }
    await tab.locator("#login-username").fill(name);
    await tab.locator("#login-password").fill(password);
    const namespace=tab.locator("#login-type");
    if(await namespace.count())await namespace.selectOption("local");
    await tab.getByRole("button",{name:"Sign in",exact:true}).click();
    await logout.waitFor();
}
async function checkWorkspaceRecovery(page,context,address,replacement,password){
    const check=(value,label)=>{if(!value)throw new Error(label)};
    const button=name=>page.getByRole("button",{name,exact:true});
    const status=text=>page.getByRole("status").filter({hasText:text}).waitFor();
    const base=new URL(address);
    base.searchParams.set("view","posts");
    base.searchParams.set("new","1");
    await page.goto(base.toString());
    const doc=page.getByRole("textbox",{name:"Content",exact:true});
    await doc.waitFor();
    const title=page.getByLabel("Title",{exact:true});
    await title.fill("Workspace recovery fixture");
    await page.getByLabel("Permalink",{exact:true}).fill("/workspace-recovery-fixture");
    await doc.fill("Retained input متن فارسی");
    const tab=await context.newPage();
    try{
        await signInInTab(tab,address,replacement,password);
        // Let recovery see the replacement first. An explicit save must keep
        // its exact retry while announcing the shared session problem once.
        await doc.fill("Retained input متن فارسی after account switch");
        await status("A different account cannot submit this workspace.");
        const save=button("Save draft");
        let posts=0;
        const track=request=>{if(request.method()==="POST"&&new URL(request.url()).searchParams.get("action")==="content-save")posts++};
        page.on("request",track);
        await save.click();
        await status("A different account cannot submit this workspace.");
        await page.getByRole("button",{name:"Retry exact request",exact:true}).waitFor();
        const pending=await page.locator("p").filter({hasText:/^[0-9a-f]{8}-[0-9a-f-]{27}$/}).allTextContents();
        check(pending.length===1,"Retained exact pending operation identity");
        check(posts===0,"Replacement actor must not consume retained workspace input");
        check(await title.inputValue()==="Workspace recovery fixture"&&(await doc.innerText()).includes("متن فارسی"),"Different actor retained input");
        await button("Inspect receipt").click();
        await status("A different account cannot submit this workspace.");
        check(await tab.getByRole("link",{name:"Media",exact:true}).count()===0,"Current draft-only account has no Media access");
        await signInInTab(tab,address,"owner","synthetic-local-a-password");
        const request=page.waitForRequest(r=>r.method()==="POST"&&new URL(r.url()).searchParams.get("action")==="content-save");
        const session=page.waitForResponse(r=>new URL(r.url()).searchParams.get("action")==="workspace-session"&&r.status()===200);
        await button("Retry exact request").click();
        const fresh=await (await session).json();
        const sent=await request;
        const exact=JSON.parse(sent.postDataJSON().draft_json);
        check(exact.operation_id===pending[0]&&exact.title==="Workspace recovery fixture","Retry retains exact operation and input");
        check((await sent.allHeaders())["x-csrf-token"]===fresh.csrf,"Retry uses fresh native session token");
        await status("Draft revision saved.");
        page.off("request",track);
        const revisionUrl=new URL(address);revisionUrl.searchParams.set("action","content-revision");revisionUrl.searchParams.set("content",exact.content_id);
        const saved=await page.evaluate(async url=>{const r=await fetch(url);return r.json()},revisionUrl.toString());
        check(saved.actor_key===(await sent.allHeaders())["x-achrix-workspace-actor"],"Revision attribution is the original workspace actor");
        check(saved.title===exact.title,"Recovered revision retains submitted input");
        await page.getByRole("link",{name:"Back to content",exact:true}).click();
        await page.getByRole("link",{name:"Workspace recovery fixture",exact:true}).waitFor();
        console.log("PASS: actual Chromium different-account session replacement refuses retained mutation, preserves exact input and identity, native same-actor sign-in refreshes CSRF and saves with correct attribution");
    }finally{await tab.close();}
}

async function checkExplicitRevisionEditing(page, context) {
    const check=(condition,label)=>{if(!condition)throw new Error("R178-04: "+label)};
    const link=name=>page.getByRole("link",{name,exact:true});
    const button=name=>page.getByRole("button",{name,exact:true});
    const status=text=>page.getByRole("status").filter({hasText:text}).waitFor();
    const title=page.getByLabel("Title",{exact:true}),description=page.getByLabel("Summary",{exact:true});
    const doc=page.getByRole("textbox",{name:"Content",exact:true});
    // Existing Tiptap text must be selected/replaced with a real keyboard
    // interaction; locator.fill can insert before the existing paragraph.
    const replaceBody=async(tab,value)=>{
        const editor=tab.getByRole("textbox",{name:"Content",exact:true});
        await editor.click();await editor.press("ControlOrMeta+a");await tab.keyboard.insertText(value);
        check((await editor.innerText()).trim()===value,"Exact body replacement: "+await editor.innerText());
    };
    const preview=()=>page.locator(".admin-editor-actions").getByRole("link",{name:"Preview",exact:true}).getAttribute("href");
    const revision=async()=>new URL(await preview()).searchParams.get("revision");
    const saveRequest=tab=>tab.waitForRequest(r=>r.method()==="POST"&&new URL(r.url()).searchParams.get("action")==="content-save");
    const payload=async req=>JSON.parse((await req).postDataJSON().draft_json);
    const compare=()=>button("Compare with current revision");
    const verifyPreview=async(text,unexpected)=> {
        const html=await page.evaluate(async url=>{const r=await fetch(url);if(!r.ok)throw new Error("Preview "+r.status);return r.text()},await preview());
        check(html.includes(text)&&!html.includes(unexpected),"Preview must render exact immutable saved content: expected="+text);
    };
    await link("Posts").click();
    await link("New post").click();
    await doc.waitFor();
    await title.fill("Explicit revision editing fixture");
    await description.fill("Original immutable description");
    await doc.fill("Original immutable body");
    const first=saveRequest(page);
    await button("Save draft").click();
    const created=await payload(first);
    await status("Draft revision saved.");
    const a=await revision();
    const address=new URL(page.url());address.searchParams.delete("new");address.searchParams.set("content",created.content_id);
    await link("Back to content").click();
    await link("Explicit revision editing fixture").click();
    await doc.waitFor();
    await page.getByText("Revision history",{exact:true}).click();
    const openHead=link("Open").first();
    check(new URL(await openHead.getAttribute("href"),page.url()).searchParams.get("revision")===a,"History link addresses current revision");
    await openHead.click();
    await page.waitForURL(url=>url.searchParams.get("revision")===a);
    await doc.waitFor();
    check(new URL(page.url()).searchParams.get("revision")===a,"Opening current revision must use explicit history URL");
    const explicit=new URL(page.url());
    const evidence=process.env.ACHRIX_TEST_UI_EVIDENCE_DIR;
    const captureState=async name=>{if(evidence)await page.screenshot({path:evidence+"/r17804-"+name+".jpg",fullPage:true})};
    const other=await context.newPage();
    try{
        await description.fill("Retained local description");
        await replaceBody(page,"Retained local body");
        await other.goto(address.toString());
        await other.getByLabel("Summary",{exact:true}).fill("External newer description");
        await replaceBody(other,"External newer body");
        await other.getByRole("button",{name:"Save draft",exact:true}).click();
        await other.getByRole("status").filter({hasText:"Draft revision saved."}).waitFor();
        const b=new URL(await other.getByRole("link",{name:"Preview",exact:true}).getAttribute("href")).searchParams.get("revision");
        // Force the supported current observation read rather than depending
        // on background-tab visibility scheduling in headless Chromium.
        await button("Refresh publication status").click();
        await page.getByText("A different saved head now exists.",{exact:false}).waitFor();
        check(await description.isEnabled()&&await button("Save draft").isEnabled(),"Established explicit-revision workspace becomes read-only after head divergence");
        check(await description.inputValue()==="Retained local description"&&(await doc.innerText()).includes("Retained local body")&&await revision()===a,"Observation preserves unsaved draft and exact preview");
        await verifyPreview("Original immutable body","External newer body");
        await captureState("diverged");
        // Native Back/Forward restores this exact history entry, not a new
        // historical viewing session, even while a newer head exists.
        await page.goBack();
        await page.waitForURL(url=>url.searchParams.get("content")===created.content_id&&!url.searchParams.has("revision"));
        await page.goForward();
        await page.waitForURL(explicit.toString());
        await page.getByText("A different saved head now exists.",{exact:false}).waitFor();
        check(await description.isEnabled()&&await description.inputValue()==="Retained local description"&&(await doc.innerText()).includes("Retained local body")&&await revision()===a,"History restoration preserves intent, input and exact preview");
        const conflict=saveRequest(page);
        await button("Save draft").click();
        const conflictedDraft=await payload(conflict);
        check(conflictedDraft.expected_head===a,"Original expected head must not advance silently");
        check(JSON.stringify(conflictedDraft.document).includes("Retained local body")&&!JSON.stringify(conflictedDraft.document).includes("Original immutable body"),"Conflict request must retain exact edited document: "+JSON.stringify(conflictedDraft.document));
        await status("The saved head changed.");
        await button("Reconcile manually").waitFor();
        await captureState("conflict");
        page.once("dialog",dialog=>dialog.accept());
        await button("Reconcile manually").click();
        check(await description.inputValue()==="Retained local description","Manual reconciliation must retain input");
        const reconciled=saveRequest(page);
        await button("Save draft").click();
        const reconciledDraft=await payload(reconciled);
        check(reconciledDraft.expected_head===b&&reconciledDraft.description==="Retained local description","Explicit reconcile saves against observed head");
        check(JSON.stringify(reconciledDraft.document)===JSON.stringify(conflictedDraft.document),"Reconciliation must retain exact document: "+JSON.stringify(reconciledDraft.document));
        await status("Draft revision saved.");
        const c=await revision();
        check(c!==a&&c!==b,"Reconciliation creates a fresh immutable revision");
        await verifyPreview("Retained local body","Original immutable body");
        await other.goto(address.toString());
        check(await other.getByLabel("Summary",{exact:true}).inputValue()==="Retained local description"&&(await other.getByRole("textbox",{name:"Content",exact:true}).innerText()).trim()==="Retained local body","Persisted reconciled input matches editor");
        // A fresh opening of the very same explicit URL is now genuinely
        // historical: it cannot edit until an explicit Restore.
        await page.goto(explicit.toString());
        await doc.waitFor();
        await page.getByText("Viewing an immutable historical revision.",{exact:false}).waitFor();
        check(await description.isDisabled()&&await button("Save draft").count()===0&&await revision()===a,"Genuine historical view is read-only");
        await page.getByText("Advanced",{exact:true}).click();
        await compare().click();
        await button("Restore as new draft").waitFor();
        await captureState("historical");
        // Lose the actual committed restore acknowledgement. Receipt
        // inspection must adopt the restored immutable content, not B/C.
        let restoreRequest,ack;
        const session=await context.newCDPSession(page);
        const capture=r=>{if(r.method()==="POST"&&new URL(r.url()).searchParams.get("action")==="content-restore")restoreRequest=JSON.parse(r.postDataJSON().draft_json)};
        const interrupt=async e=>{
            if(e.request.method==="POST"){ack=e.responseStatusCode;await session.send("Fetch.failRequest",{requestId:e.requestId,errorReason:"Failed"})}
            else await session.send("Fetch.continueRequest",{requestId:e.requestId});
        };
        page.on("request",capture);
        session.on("Fetch.requestPaused",interrupt);
        await session.send("Fetch.enable",{patterns:[{urlPattern:"*action=content-restore*",requestStage:"Response"}]});
        try{
            page.once("dialog",dialog=>dialog.accept());
            await button("Restore as new draft").click();
            await status("Save outcome is unknown.");
            check(ack===200&&restoreRequest?.revision_id===a&&restoreRequest.expected_head===c,"Restore copies exact A against C; acknowledgement interrupted");
        }finally{
            await session.send("Fetch.disable");session.off("Fetch.requestPaused",interrupt);page.off("request",capture);await session.detach();
        }
        const exactRead=url=>url.searchParams.get("action")==="content-revision"&&url.searchParams.has("revision");
        await page.route(exactRead,route=>route.abort("internetdisconnected"));
        try{
            const read=page.waitForRequest(r=>exactRead(new URL(r.url())));
            await button("Inspect receipt").click();
            await read;
            await page.waitForFunction(()=>Array.from(document.querySelectorAll("button")).some(b=>b.textContent==="Retry exact request"&&!b.disabled));
            check(await revision()===a&&await description.isDisabled()&&await description.inputValue()==="Original immutable description","Failed receipt readback must retain exact pending restore and old preview");
        }finally{await page.unroute(exactRead)}
        const retry=page.waitForRequest(r=>r.method()==="POST"&&new URL(r.url()).searchParams.get("action")==="content-restore");
        const replay=page.waitForResponse(r=>r.request().method()==="POST"&&new URL(r.url()).searchParams.get("action")==="content-restore");
        await button("Retry exact request").click();
        check(JSON.stringify(await payload(retry))===JSON.stringify(restoreRequest),"Restore retry reuses exact original request");
        const replayed=await (await replay).json();
        check(replayed.status==="replayed"&&replayed.receipt?.revision_id,"Restore retry must replay the committed receipt");
        await status("Draft revision saved.");
        const d=await revision();
        check(d===replayed.receipt.revision_id&&d!==a&&d!==b&&d!==c&&await description.isEnabled()&&await description.inputValue()==="Original immutable description"&&(await doc.innerText()).includes("Original immutable body"),"Restore receipt must display actual immutable restored revision as editable");
        await verifyPreview("Original immutable body","Retained local body");
        await captureState("restored");
        await other.goto(address.toString());
        check(await other.getByLabel("Summary",{exact:true}).inputValue()==="Original immutable description"&&(await other.getByRole("textbox",{name:"Content",exact:true}).innerText()).trim()==="Original immutable body","Persisted restore matches acknowledgement");
        await link("Back to content").click();
        await link("Explicit revision editing fixture").waitFor();
    }finally{await other.close()}
    console.log("PASS: R178-04 explicit head history URL, external divergence, native history, exact expected head/reconciliation/preview and lost restore acknowledgement");
}

async function checkEditorialBrowser(page, context) {
    let workspace;
    const check=(condition,label)=>{if(!condition)throw new Error(label)};
    const status=text=>page.getByRole("status").filter({hasText:text}).waitFor();
    const link=name=>page.getByRole("link",{name,exact:true});
    const button=name=>page.getByRole("button",{name,exact:true});
    const interrupted=async(action,trigger,{captureReceipt=false}={})=>{
        const session=await context.newCDPSession(page);
        let exact,ack,failure,result;
        const track=request=>{
            if(request.method()==="POST"&&new URL(request.url()).searchParams.get("action")===action){
                exact=JSON.parse(request.postDataJSON().draft_json);
                const headers=request.headers();
                workspace={"X-AChrix-Workspace-Actor":headers["x-achrix-workspace-actor"],"X-AChrix-Workspace-Site":headers["x-achrix-workspace-site"]};
            }
        };
        const paused=async event=>{
            try {
                if(event.request.method==="POST"){
                    ack=event.responseStatusCode;
                    if(captureReceipt){
                        const response=await session.send("Fetch.getResponseBody",{requestId:event.requestId});
                        result=JSON.parse(response.base64Encoded?Buffer.from(response.body,"base64").toString("utf8"):response.body);
                    }
                    await session.send("Fetch.failRequest",{requestId:event.requestId,errorReason:"Failed"});
                }else await session.send("Fetch.continueRequest",{requestId:event.requestId});
            }catch(error){failure=String(error.message)}
        };
        page.on("request",track);
        session.on("Fetch.requestPaused",paused);
        await session.send("Fetch.enable",{patterns:[{urlPattern:"*action="+action+"*",requestStage:"Response"}]});
        try{
            await trigger();
            await button("Retry exact request").waitFor();
            await page.waitForFunction(()=>Array.from(document.querySelectorAll("button")).some(b=>b.textContent==="Retry exact request"&&!b.disabled));
            check(!failure&&ack===200&&(captureReceipt?Array.isArray(exact?.selections)&&exact.selections.length>0&&Array.isArray(result):!!exact?.operation_id),"Actual committed operation acknowledgement interruption: "+action+" "+ack+" "+failure);
            return captureReceipt?{request:exact,result}:exact;
        }finally{
            await session.send("Fetch.disable");
            page.off("request",track);
            session.off("Fetch.requestPaused",paused);
            await session.detach();
        }
    };
    await link("Media").click();
    const image=await page.evaluate(()=>{
        const c=document.createElement("canvas");c.width=4;c.height=3;
        const ctx=c.getContext("2d");ctx.fillStyle="#234567";ctx.fillRect(0,0,4,3);
        return c.toDataURL("image/png").split(",")[1];
    });
    const mediaEvidence=process.env.ACHRIX_TEST_UI_EVIDENCE_DIR;
    // Collect the two independently observable recovery defects so the
    // reviewed baseline can exercise both paths in the same fixture. Any
    // failure still fails this journey; no baseline-only product behavior.
    const mediaRecoveryFailures=[];
    const mediaRecoveryCheck=(condition,label)=>{
        if(!condition){mediaRecoveryFailures.push(label);console.error(label)}
        return condition;
    };
    const exactMediaSnapshot=original=>page.evaluate(async original=>{
        const address=new URL(original);
        const read=async url=>{
            const response=await fetch(url,{cache:"no-store",credentials:"same-origin"});
            if(!response.ok)throw new Error("Exact read failed: "+response.status);
            return response;
        };
        const history=new URL(address);history.searchParams.set("action","media-history");history.searchParams.delete("source");
        const publication=new URL(address);publication.searchParams.set("action","publication-review");publication.searchParams.delete("source");publication.searchParams.delete("media");
        const observed=await (await read(publication)).json();
        return {original:Array.from(new Uint8Array(await (await read(address)).arrayBuffer())),
            history:await (await read(history)).json(),
            publication:{active_generation:observed.active_generation,intent_version:observed.intent_version,dependency_digest:observed.dependency_digest,pending_count:observed.pending_count}};
    },original);
    const exactImageUrl=original=>{const url=new URL(original);url.searchParams.set("action","media-image");return url.toString()};
    const recoverPreview=async(card,original,surface,open)=>{
        const exact=exactImageUrl(original),matches=url=>url.href===exact;
        const before=await exactMediaSnapshot(original);
        let interrupted=0;
        await page.route(matches,async route=>{interrupted++;await route.abort("internetdisconnected")});
        try{
            await open();
            await card.scrollIntoViewIfNeeded();
            await card.getByText("Preview unavailable",{exact:true}).waitFor();
            check(interrupted>0,"R179-01 exact preview transport was interrupted: "+surface);
            check(await card.getByText("Ready",{exact:true}).isVisible(),"Preview failure is not preparation failure: "+surface);
            if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/r17901-"+surface+"-failed.jpg",type:"jpeg",quality:76});
        }finally{await page.unroute(matches)}
        const retry=card.getByRole("button",{name:"Retry preview",exact:true});
        if(mediaRecoveryCheck(await retry.isVisible(),"R179-01: Failed exact preview has no recovery action in "+surface)){
            const group=card.getByRole("group",{name:"Media preview",exact:true});
            check(await group.evaluate(el=>{
                const a=el.getBoundingClientRect(),b=el.querySelector("button").getBoundingClientRect();
                return el.scrollHeight<=el.clientHeight+1&&el.scrollWidth<=el.clientWidth+1&&b.top>=a.top-1&&b.bottom<=a.bottom+1&&b.left>=a.left-1&&b.right<=a.right+1;
            }),"R179-01 recovery control fits its preview: "+surface);
            const response=page.waitForResponse(r=>r.url()===exact&&r.request().method()==="GET"&&r.ok());
            await retry.press("Enter");
            await response;
            await card.locator("img").waitFor();
            await card.locator("img").evaluate(img=>img.decode());
            check(await card.locator("img").evaluate((img,url)=>img.src===url&&img.complete&&img.naturalWidth>0,exact),"Rendered exact preview recovered: "+surface);
            check(await group.evaluate(el=>el===document.activeElement),"Keyboard preview retry preserves logical focus: "+surface);
            check(await card.getByText("Ready",{exact:true}).isVisible(),"Prepared status retained after recovery: "+surface);
            if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/r17901-"+surface+"-recovered.jpg",type:"jpeg",quality:76});
        }
        check(JSON.stringify(await exactMediaSnapshot(original))===JSON.stringify(before),"Preview recovery preserves source history, original bytes and publication state: "+surface);
    };
    const libraryHeading=page.getByRole("heading",{name:"Media library",exact:true});
    const uploadDialog=page.getByRole("dialog",{name:"Upload image",exact:true});
    const openUpload=async()=>{await button("Upload image").click();await uploadDialog.waitFor()};
    const chooseFile=(name,bytes=Buffer.from(image,"base64"))=>uploadDialog.locator('input[type="file"]').setInputFiles({name,mimeType:"image/png",buffer:bytes});
    const submitUpload=()=>uploadDialog.getByRole("button",{name:"Upload image",exact:true}).click();
    await libraryHeading.waitFor();
    const opener=button("Upload image");
    await opener.focus();
    await opener.press("Enter");
    await uploadDialog.waitFor();
    check(await uploadDialog.evaluate(el=>el.contains(document.activeElement)),"Upload dialog contains keyboard focus");
    await page.keyboard.press("Escape");
    await uploadDialog.waitFor({state:"hidden"});
    await page.waitForFunction(()=>document.activeElement?.textContent?.trim()==="Upload image");
    check(await opener.evaluate(el=>el===document.activeElement),"Cancelling an empty upload returns focus");
    await openUpload();
    await chooseFile("editorial-browser-fixture.png");
    const selectedFilename=uploadDialog.getByLabel("Filename",{exact:true});
    await selectedFilename.fill("editorial-browser-fixture.png");
    // Native history restores the File and its independent filename in the
    // owning history entry, not in serialized browser state or a new asset.
    await page.goBack();
    await page.waitForURL(url=>url.searchParams.get("view")==="posts");
    await page.goForward();
    await page.waitForURL(url=>url.searchParams.get("view")==="media");
    await uploadDialog.waitFor();
    check(await selectedFilename.inputValue()==="editorial-browser-fixture.png","Native history retains unsubmitted upload filename");
    check(await uploadDialog.getByText("Selected file",{exact:true}).isVisible(),"Native history retains the actual selected file");
    await submitUpload();
    await status("Image ready. Private original retained.");
    await uploadDialog.waitFor({state:"hidden"});
    const uploadedHeading=page.getByRole("heading",{name:"editorial-browser-fixture.png",exact:true});
    await uploadedHeading.waitFor();
    await page.waitForFunction(()=>document.activeElement?.matches("h2")&&document.activeElement.textContent==="editorial-browser-fixture.png");
    // The fallback is immediately usable. Let the independent encoder finish
    // before comparing the entire history across a failed preview request.
    const mediaDetail=page.locator("section").filter({has:uploadedHeading}).last();
    const prepared=mediaDetail.getByText("Ready",{exact:true});
    await prepared.waitFor();
    await mediaDetail.getByText(/^Prepared files/).waitFor();
    const regenerated=page.waitForResponse(r=>new URL(r.url()).searchParams.get("action")==="media-regenerate"&&r.ok());
    await mediaDetail.getByRole("button",{name:"Regenerate",exact:true}).click();
    await regenerated;
    await mediaDetail.getByText("Ready to use · Optimizing sizes",{exact:true}).waitFor();
    await prepared.waitFor();
    const originalDownload=await link("Download private original").getAttribute("href");
    const uploadedCard=page.getByRole("article",{name:"editorial-browser-fixture.png",exact:true});
    await recoverPreview(uploadedCard,originalDownload,"library",()=>button("Back to Media").click());
    await uploadedCard.waitFor();
    check((await uploadedCard.innerText()).includes("PNG")&&(await uploadedCard.innerText()).includes("Ready"),"Library displays actual format and preparation status");
    check((await uploadedCard.getByRole("link",{name:"Download private original",exact:true}).getAttribute("href")).includes("action=media-original"),"Private original remains an exact download action");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-library-en.jpg",type:"jpeg",quality:76});
    // A failed current library read is not an empty library or a failed
    // mutation. The previous list is marked stale and can be refreshed.
    const libraryRead=url=>url.searchParams.get("action")==="media-list";
    await page.route(libraryRead,route=>route.abort());
    await button("Refresh").first().click();
    await page.getByText("Showing the last loaded list; it may be out of date.",{exact:true}).waitFor();
    check(await uploadedCard.isVisible(),"Failed read retains previous library observation");
    await page.unroute(libraryRead);
    const freshLibrary=page.waitForResponse(r=>libraryRead(new URL(r.url()))&&r.ok());
    await button("Refresh").first().click();
    await freshLibrary;
    await page.getByText("Showing the last loaded list; it may be out of date.",{exact:true}).waitFor({state:"hidden"});
    await page.locator("#interface-language").selectOption("fa");
    await page.waitForFunction(()=>document.documentElement.dir==="rtl");
    await page.getByRole("heading",{name:"کتابخانهٔ رسانه",exact:true}).waitFor();
    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Media library RTL mobile overflow");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-library-fa-mobile.jpg",type:"jpeg",quality:76});
    await page.getByRole("button",{name:"بارگذاری تصویر",exact:true}).click();
    const faUpload=page.getByRole("dialog",{name:"بارگذاری تصویر",exact:true});
    await faUpload.waitFor();
    // A file input is a button-like native control: pointer-induced
    // programmatic focus need not match :focus-visible. Exercise actual
    // keyboard movement, then measure the focused input.
    const faFile=faUpload.locator('input[type="file"]');
    await faFile.focus();
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    check(await faFile.evaluate(el=>el===document.activeElement&&el.matches(":focus-visible")),"Keyboard-visible focus on Persian file input");
    await checkFieldBoundary(faFile);
    check(await faUpload.evaluate(el=>el.scrollWidth<=el.clientWidth&&el.getBoundingClientRect().width<=window.innerWidth),"Media upload RTL dialog fits narrow viewport");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-upload-fa-mobile.jpg",type:"jpeg",quality:76});
    await page.keyboard.press("Escape");
    await faUpload.waitFor({state:"hidden"});
    await page.setViewportSize({width:1280,height:844});
    await page.locator("#interface-language").selectOption("en");
    await libraryHeading.waitFor();
    console.log("PASS: Media library native upload history, private exact source, stale-read recovery, keyboard dialog focus and Persian mobile");
    await link("Posts").click();
    await link("New post").click();
    const doc=page.getByRole("textbox",{name:"Content",exact:true});
    try{await doc.waitFor({timeout:10000})}catch(error){
        console.error("Editor opening failed:",page.url(),(await page.locator("body").innerText()).slice(0,2000));
        const evidence=process.env.ACHRIX_TEST_UI_EVIDENCE_DIR;
        if(evidence)await page.screenshot({path:evidence+"/editor-failure.jpg",type:"jpeg",quality:76});
        throw error;
    }
    const permalink=page.locator(".admin-permalink");
    const permalinkInput=page.getByLabel("Permalink",{exact:true});
    await checkFieldBoundary(permalink,permalinkInput,true);
    check(await permalinkInput.inputValue()==="","Empty permalink is available");
    await page.getByLabel("Title",{exact:true}).fill("Browser editorial fixture");
    const route=page.getByLabel("Permalink",{exact:true});
    check(await route.inputValue()==="browser-editorial-fixture","New Latin title suggests a slug");
    await route.fill("browser-editorial-fixture");
    check(await route.inputValue()==="browser-editorial-fixture","Permalink omits mandatory leading slash");
    await checkFieldBoundary(permalink,permalinkInput,true);
    await page.getByLabel("Content language",{exact:true}).selectOption("fa");
    await page.getByLabel("Text direction",{exact:true}).selectOption("rtl");
    await doc.fill("متن فارسی with English");
    const evidence=process.env.ACHRIX_TEST_UI_EVIDENCE_DIR;
    await doc.evaluate(el=>{window.achrixEditorMarker=el});
    const unexpected=[];
    const noDiscard=async d=>{unexpected.push(d.type());await d.dismiss()};
    page.on("dialog",noDiscard);
    try{
        await page.locator("#interface-language").selectOption("fa");
        await page.waitForFunction(()=>document.documentElement.dir==="rtl");
        const faDoc=page.getByRole("textbox",{name:"محتوا",exact:true});
        await faDoc.waitFor();
        await checkFieldBoundary(permalink,page.locator("#editorial-route"),true);
        check(await faDoc.evaluate(el=>el===window.achrixEditorMarker),"Locale change retains editor DOM");
        check(await page.getByLabel("عنوان",{exact:true}).inputValue()==="Browser editorial fixture","Locale change retains input");
        if(evidence)await page.screenshot({path:evidence+"/editor-fa.jpg",type:"jpeg",quality:76});
        await page.setViewportSize({width:390,height:844});
        check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Persian mobile editor fits viewport");
        if(evidence)await page.screenshot({path:evidence+"/editor-fa-mobile.jpg",type:"jpeg",quality:76});
        await page.setViewportSize({width:1280,height:844});
        await page.locator("#interface-language").selectOption("en");
        await doc.waitFor();
        check(await doc.evaluate(el=>el===window.achrixEditorMarker),"Return locale retains editor DOM");
        await page.goBack();
        await link("New post").waitFor();
        await page.goForward();
        await doc.waitFor();
        check(await page.getByLabel("Title",{exact:true}).inputValue()==="Browser editorial fixture","History restores draft title");
        check((await doc.innerText()).includes("متن فارسی with English"),"History restores unsaved document");
        check(await route.inputValue()==="browser-editorial-fixture","History restores permalink");
        check(unexpected.length===0,"Locale and history navigation do not discard input");
        if(evidence)await page.screenshot({path:evidence+"/editor-en.jpg",type:"jpeg",quality:76});
    }finally{page.off("dialog",noDiscard);}

    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Editorial RTL content mobile overflow");
    check(await doc.getAttribute("aria-multiline")==="true","Editor accessible multiline semantics");
    const details=page.locator("details").filter({has:page.getByLabel("Permalink",{exact:true})});
    const summary=details.locator(":scope > summary");
    await summary.focus();
    await summary.press("Enter");
    check(!await details.evaluate(el=>el.open),"Keyboard collapse of mobile inspector");
    await summary.press("Enter");
    check(await details.evaluate(el=>el.open),"Keyboard restore of mobile inspector");
    await page.setViewportSize({width:1280,height:844});
    const bold=page.getByRole("group",{name:"Document formatting",exact:true}).getByRole("button",{name:"Bold",exact:true});
    await doc.press("Control+a");
    await bold.focus();
    await bold.press("Space");
    check(await doc.locator("strong").count()===1,"Keyboard formatting preserves selected text");
    check(await bold.getAttribute("aria-pressed")==="true","Formatting exposes current pressed state");
    // An insertion replaces the current selection by design. Collapse the
    // formatting selection before inserting a separate Media block.
    await doc.press("End");
    check(await page.evaluate(()=>window.getSelection().isCollapsed),"Keyboard caret after formatting");


    const picker=page.getByRole("dialog",{name:"Choose image",exact:true});
    const card=picker.getByRole("article",{name:"editorial-browser-fixture.png",exact:true});
    await recoverPreview(card,originalDownload,"picker",()=>button("Insert image").click());
    // The exact source remains selectable even if the visual preview failed.
    await card.getByRole("button",{name:"Choose image",exact:true}).click();
    await picker.getByLabel("Alternative text").fill("تصویر نمونه");
    await picker.getByRole("button",{name:"Insert image",exact:true}).click();
    await doc.locator('img[alt="تصویر نمونه"]').waitFor();
    const exactSave=await interrupted("content-save",()=>button("Save draft").click());
    check(exactSave.route==="/browser-editorial-fixture","Permalink stored in canonical existing format");
    check(exactSave.document.content.some(n=>n.type==="mediaReference"),"Exact media reference retained in submitted document");
    const authTab=await context.newPage();
    try{
        const management=new URL(page.url());management.search="";
        await authTab.goto(management.toString());
        await authTab.getByRole("button",{name:"Sign out",exact:true}).click();
        await authTab.locator("#login-username").waitFor();
        await button("Inspect receipt").click();
        await status("Keep this tab open, then retry the retained request.");
        check(await page.getByLabel("Title",{exact:true}).inputValue()==="Browser editorial fixture","Session loss retains draft input");
        await signInInTab(authTab,management.toString(),"owner","synthetic-local-a-password");
        await button("Inspect receipt").click();
        await status("Draft revision saved.");
        await page.waitForURL(url=>url.searchParams.get("content")===exactSave.content_id&&!url.searchParams.has("new"));
        console.log("PASS: actual native session termination and same-actor reentry reconcile exact committed save without remount");
    }finally{await authTab.close();}
    const preview=await link("Preview").getAttribute("href");
    const response=await page.evaluate(async url=>{const r=await fetch(url);return {status:r.status,text:await r.text(),robots:r.headers.get("x-robots-tag")}},preview);
    check(response.status===200&&response.text.includes("متن فارسی")&&response.robots?.includes("noindex"),"Exact private preview: status="+response.status+" contains-text="+response.text.includes("متن فارسی")+" noindex="+!!response.robots?.includes("noindex"));
    const readReview=content=>page.evaluate(async content=>{
        const u=new URL(location.href);u.search="";u.searchParams.set("action","publication-review");u.searchParams.set("content",content);
        const r=await fetch(u,{headers:{Accept:"application/json"}});if(!r.ok)throw new Error("Review read: "+r.status);return r.json();
    },content);
    const beforeSelection=await readReview(exactSave.content_id);
    // The editor had been restored before its first save. Its successful
    // receipt must now reveal the current observation, not a permanent
    // history-refresh placeholder.
    await page.locator(".admin-editor-details").getByText("Draft",{exact:true}).waitFor();
    const direct=async label=>{
        const here=page.url();
        await doc.evaluate(el=>window.directEditor=el);
        const done=page.waitForResponse(r=>new URL(r.url()).searchParams.get("action")==="publication-apply");
        await button(label).click();
        const response=await done;
        check(response.ok(),"direct status "+response.status());
        const request=JSON.parse(response.request().postDataJSON().draft_json);
        check(request.direct.content_id===exactSave.content_id,"only this content");
        await status("Generation activation confirmed.");
        check(page.url()===here&&await doc.evaluate(el=>el===window.directEditor),"publish in place");
        check(!await page.locator('dialog[open]').count(),"no confirmation");
        return request;
    };
    await page.getByLabel("Summary",{exact:true}).fill("Edited description before publication");
    const initialDirect=await direct("Publish");
    const chosenRevision=new URL(await page.locator("a[href*='action=content-preview']").first().getAttribute("href")).searchParams.get("revision");
    check(chosenRevision!==new URL(preview).searchParams.get("revision"),"Publish saves unsaved changes as a new exact revision");
    check(initialDirect.direct.revision_id===chosenRevision,"saved exact head");
    const actions=page.locator(".admin-editor-details");
    const published=await readReview(exactSave.content_id);
    check(published.focused_content.active_revision===chosenRevision,"Explicit apply activates chosen revision");
    check(published.active_generation!==beforeSelection.active_generation,"direct activation");
    await actions.getByText("Published",{exact:true}).waitFor();
    await link("Posts").click();
    await link("Browser editorial fixture").waitFor();
    const observationRead=url=>url.searchParams.get("action")==="content-observation";
    await page.route(observationRead,route=>route.abort("internetdisconnected"));
    await page.goBack();
    await doc.waitFor();
    await status("Current publication state could not be read.");
    await actions.locator('span.admin-status').filter({hasText:/^Current publication state not confirmed$/}).waitFor();
    check(await actions.getByText("Publication pending",{exact:true}).count()===0,"Failed refresh must not present historical selection as current");
    check(await page.getByLabel("Title",{exact:true}).inputValue()==="Browser editorial fixture","Failed history read retains editor input");
    check(await button("Save draft").isEnabled(),"Read failure does not disable normal save");
    check(new URL(await link("Preview").getAttribute("href")).searchParams.get("revision")===chosenRevision,"Failed history read retains exact preview");
    await doc.evaluate(el=>window.achrixHistoryEditor=el);
    await page.unroute(observationRead);
    await button("Refresh publication status").click();
    await actions.getByText("Published",{exact:true}).waitFor();
    check(await doc.evaluate(el=>el===window.achrixHistoryEditor),"Refresh reconciles without remounting editor");
    check(await page.getByText("The selected revision is pending publication.",{exact:false}).count()===0,"No stale selected-pending notice after activation");
    console.log("PASS: direct activation, failed history observation and exact editor/preview preservation");
    await link("Pages").click();
    await link("New page").click();
    await doc.waitFor();
    await page.getByLabel("Title",{exact:true}).fill("Browser review scope page");
    await page.getByLabel("Permalink",{exact:true}).fill("browser-review-scope/page");
    await doc.fill("A separately selected page");
    const queue=async()=>{
       await button("Save draft").click();
       await status("Draft revision saved.");
       const advanced=page.locator(".admin-editor-details details.admin-advanced");
       if(!await advanced.evaluate(node=>node.open))await advanced.locator("summary").first().click();
       const req=page.waitForRequest(r=>new URL(r.url()).searchParams.get("action")==="publication-select");
       await button("Select saved revision").click();
       const selected=JSON.parse((await req).postDataJSON().draft_json);
       await page.getByText(/Publication intent saved/).first().waitFor();
       return selected.content_id;
    }
    const pageContent=await queue();
    await link("Posts").click();
    await link("Browser editorial fixture").click();
    await doc.waitFor();
    await page.getByLabel("Summary",{exact:true}).fill("Updated alongside reviewed page");
    const updated=await direct("Update");
    const waiting=await readReview(pageContent);
    check(waiting.pending_count===1&&waiting.focused_content.active_revision===null&&waiting.focused_content.intended_revision,"sibling stays queued");
    const changed=await readReview(exactSave.content_id);
    check(changed.focused_content.active_revision===updated.direct.revision_id,"post live independently");
    await page.getByLabel("Summary",{exact:true}).fill("Queue a separate batch update");
    await queue();
    await link("Review publication").first().click();
    await page.getByRole("heading",{name:"Publication",exact:true}).waitFor();
    const multi=await readReview(exactSave.content_id);
    check(multi.pending_count===2,"Site-wide review includes both explicit selections");
    await button("Publish all reviewed changes").waitFor();
    await button("Publish all reviewed changes").click();
    await page.getByRole("dialog").getByRole("button",{name:"Cancel",exact:true}).click();
    check((await readReview(exactSave.content_id)).active_generation===changed.active_generation,"Declining site-wide apply preserves generation");
    await button("Publish all reviewed changes").click();
    await page.locator("dialog[open] .admin-primary").click();
    await status("Generation activation confirmed.");
    check((await readReview(pageContent)).focused_content.active_revision!==null,"Reviewed page activated only by explicit site-wide apply");
    await link("Posts").click();
    await link("Browser editorial fixture").click();
    await doc.waitFor();
    await page.getByLabel("Summary",{exact:true}).fill("Single content update");
    const exactApply=await interrupted("publication-apply",()=>button("Update").click());
    // A clean editor can reload without a beforeunload prompt. Never
    // consume the next unrelated discard confirmation.
    const acceptReload=dialog=>dialog.accept();
    page.once("dialog",acceptReload);
    try{await page.reload()}finally{page.off("dialog",acceptReload)}
    await button("Retry exact request").waitFor();
    const retry=page.waitForRequest(request=>request.method()==="POST"&&new URL(request.url()).searchParams.get("action")==="publication-apply");
    await button("Retry exact request").click();
    check(JSON.stringify(JSON.parse((await retry).postDataJSON().draft_json))===JSON.stringify(exactApply),"Publication remount must retry the exact request");
    await status("Generation activation confirmed.");
    check(await page.evaluate(()=>!Object.keys(sessionStorage).some(k=>k.startsWith('["achrix.publication",'))),"Terminal receipt cleared only the scoped publication intent");
    // The receipt precedes the final status read. Confirm the live
    // revision and completion of the guarded publish action before leaving.
    await actions.getByText("Published",{exact:true}).waitFor();
    await button("Update").waitFor();
    console.log("PASS: direct Publish/Update, queued sibling isolation, reviewed batch and exact retry");
    await link("Posts").click();
    await page.getByRole("link",{name:"Browser editorial fixture",exact:true}).waitFor();
    console.log("PASS: actual Chromium editorial and Media journey, mixed-direction mobile content, exact receipt recovery and private preview, explicit publication with lost acknowledgement and reload");
    // Exercise the installed editor rather than a standalone Tiptap model.
    await link("New post").click();
    await doc.waitFor();
    await page.getByLabel("Title",{exact:true}).fill("Browser large document");
    await page.getByLabel("Permalink",{exact:true}).fill("/browser-large-document");
    await doc.fill("Keyboard prefix");
    await doc.press("End");
    await doc.press("Enter");
    await page.keyboard.type("undo marker");
    await doc.press("Control+z");
    check(!(await doc.innerText()).includes("undo marker"),"Keyboard undo on actual document");
    await doc.press("Control+y");
    check((await doc.innerText()).includes("undo marker"),"Keyboard redo on actual document");
    // Paste as a whole document, not an open slice into the existing
    // keyboard paragraph (which intentionally inherits that block type).
    await doc.press("Control+a");
    const started=Date.now();
    await doc.evaluate(element=>{
        const data=new DataTransfer();
        const paragraphs=Array.from({length:1000},(_,i)=>'<p>Paragraph '+i+' — متن فارسی <strong>bold</strong></p>').join("");
        data.setData("text/html",'<h2>Paste heading</h2><ol start="3"><li><p>Ordered entry</p></li></ol>'+paragraphs);
        data.setData("text/plain","Paste heading");
        element.dispatchEvent(new ClipboardEvent("paste",{bubbles:true,cancelable:true,clipboardData:data}));
    });
    await doc.getByText("Paragraph 999 — متن فارسی",{exact:false}).waitFor();
    check(await doc.locator('ol[start="3"]').count()===1,"Paste ordered-list start");
    check(await doc.locator('h2').count()===1,"Paste heading semantics: "+await doc.evaluate(el=>Array.from(el.children).slice(0,4).map(n=>n.tagName+":"+n.textContent).join("|")));
    check(await doc.locator('strong').count()>=1000,"Paste inline formatting");
    const pasteMs=Date.now()-started;
    const capture=page.waitForRequest(request=>request.method()==="POST"&&new URL(request.url()).searchParams.get("action")==="content-save");
    const saveAt=Date.now();
    await button("Save draft").click();
    const exactLarge=JSON.parse((await capture).postDataJSON().draft_json);
    await status("Draft revision saved.");
    const saveMs=Date.now()-saveAt;
    check(exactLarge.document.content.length>=1002,"Large document semantic block count");
    const savedPreview=await link("Preview").getAttribute("href");
    const savedAddress=new URL(page.url());savedAddress.searchParams.delete("new");savedAddress.searchParams.set("content",exactLarge.content_id);
    await link("Back to content").click();
    await page.getByRole("link",{name:"Browser large document",exact:true}).waitFor();
    await page.goto(savedAddress.toString());
    await doc.getByText("Paragraph 999 — متن فارسی",{exact:false}).waitFor();
    check(await doc.locator('ol[start="3"]').count()===1&&await doc.locator('strong').count()>=1000,"Saved and reopened document preserves pasted semantics");
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Large document desktop overflow");
    await page.setViewportSize({width:390,height:844});
    check(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),"Large document mobile overflow");
    await page.setViewportSize({width:1280,height:844});
    const previewLarge=await page.evaluate(async url=>{const r=await fetch(url);return {status:r.status,text:await r.text()}},savedPreview);
    check(previewLarge.status===200&&previewLarge.text.includes("Paragraph 999")&&previewLarge.text.includes('start="3"'),"Native preview preserves large document semantics");
    // Independent tab advances the saved head while this tab keeps input.
    const other=await context.newPage();
    try{
        await other.goto(savedAddress.toString());
        await other.getByRole("textbox",{name:"Content",exact:true}).waitFor();
        await page.getByLabel("Title",{exact:true}).fill("Uncommitted local title");
        await other.getByLabel("Title",{exact:true}).fill("Concurrent saved title");
        await other.getByRole("button",{name:"Save draft",exact:true}).click();
        await other.getByRole("status").filter({hasText:"Draft revision saved."}).waitFor();
        await button("Save draft").click();
        await status("The saved head changed.");
        check(await page.getByLabel("Title",{exact:true}).inputValue()==="Uncommitted local title","Head conflict retains local title");
        check(await doc.getByText("Paragraph 999 — متن فارسی",{exact:false}).count()===1,"Head conflict retains large document");
        page.once("dialog",dialog=>dialog.dismiss());
        await link("Back to content").click();
        check(await page.getByLabel("Title",{exact:true}).inputValue()==="Uncommitted local title","Declined discard preserves input");
        page.once("dialog",dialog=>dialog.accept());
        await link("Back to content").click();
        await page.getByRole("link",{name:"Concurrent saved title",exact:true}).waitFor();
        await page.goto(savedAddress.toString());
        await doc.waitFor();
        await page.getByText("Advanced",{exact:true}).click();
        await button("Lock editing").click();
        await status("Editing lock state updated.");
        check(await page.getByText("You hold the editing lock.",{exact:false}).count()===1,"Explicit lock ownership");
        await button("Unlock editing").click();
        await status("Editing lock state updated.");
        await page.getByText("Unlocked. Editors",{exact:false}).waitFor();
        const historical=new URL(savedAddress);historical.searchParams.set("revision",new URL(savedPreview).searchParams.get("revision"));
        await page.goto(historical.toString());
        await doc.waitFor();
        await page.getByText("Advanced",{exact:true}).click();
        await button("Compare with current revision").click();
        await page.getByRole("heading",{name:"Compare with current revision",exact:true}).waitFor();
        check(await page.getByText("Current saved revision",{exact:true}).count()===1,"Comparison current snapshot");
        page.once("dialog",dialog=>dialog.accept());
        await button("Restore as new draft").click();
        await status("Draft revision saved.");
        check(await page.getByLabel("Title",{exact:true}).inputValue()==="Browser large document","Restore exact historical draft");
        check(new URL(await link("Preview").getAttribute("href")).searchParams.get("revision")!==historical.searchParams.get("revision"),"Restore creates new immutable revision");
        await other.goto(savedAddress.toString());
        await other.getByRole("textbox",{name:"Content",exact:true}).waitFor();
        await page.getByLabel("Title",{exact:true}).fill("Reconciled local title");
        await other.getByLabel("Title",{exact:true}).fill("Later concurrent title");
        await other.getByRole("button",{name:"Save draft",exact:true}).click();
        await other.getByRole("status").filter({hasText:"Draft revision saved."}).waitFor();
        await button("Save draft").click();
        await status("The saved head changed.");
        await button("Reconcile manually").waitFor();
        page.once("dialog",dialog=>dialog.accept());
        await button("Reconcile manually").click();
        check(await page.getByLabel("Title",{exact:true}).inputValue()==="Reconciled local title","Explicit manual reconciliation retains input");
        await button("Save draft").click();
        await status("Draft revision saved.");
        await link("Back to content").click();
        await page.getByRole("link",{name:"Reconciled local title",exact:true}).waitFor();
    }finally{await other.close();}
    console.log("PASS: installed large-document paste, keyboard undo/redo, saved/reopened semantics, responsive document and two-tab head-conflict input preservation; blocks="+exactLarge.document.content.length+" JSON bytes="+Buffer.byteLength(JSON.stringify(exactLarge.document))+" paste_ms="+pasteMs+" save_ms="+saveMs);
    await link("Media").click();
    const initialCard=page.getByRole("article",{name:"editorial-browser-fixture.png",exact:true});
    await initialCard.waitFor();
    const originalSource=new URL(await initialCard.getByRole("link",{name:"Download private original",exact:true}).getAttribute("href")).searchParams.get("source");
    await initialCard.getByRole("button",{name:"Manage",exact:true}).click();
    await page.getByRole("heading",{name:"editorial-browser-fixture.png",exact:true}).waitFor();
    // The history read can render the heading before the upload button
    // becomes enabled. Keyboard input must target the settled control.
    await page.waitForFunction(()=>Array.from(document.querySelectorAll("button")).some(b=>b.textContent?.trim()==="Upload image"&&!b.disabled));
    await button("Upload image").focus();
    await page.keyboard.press("Enter");
    await uploadDialog.waitFor();
    check(await uploadDialog.evaluate(el=>el.contains(document.activeElement)),"R179-02 keyboard opens existing asset upload");
    const createVersion=uploadDialog.getByRole("radio",{name:/Create new version/});
    check(await createVersion.isChecked(),"Existing asset defaults to independent exact version creation");
    await uploadDialog.getByRole("radio",{name:/Update existing usages/}).check();
    await chooseFile("browser-replacement.png");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-version-upload-en.jpg",type:"jpeg",quality:76});
    // Upload and history readback succeed, then the usage read fails.
    // Retrying must review the original source, not the newly refreshed head.
    const usageRead=url=>url.searchParams.get("action")==="media-usages";
    const historyRead=r=>new URL(r.url()).searchParams.get("action")==="media-history"&&r.ok();
    await page.route(usageRead,route=>route.abort());
    const firstHistory=page.waitForResponse(historyRead);
    const firstUsage=page.waitForRequest(r=>usageRead(new URL(r.url())));
    await submitUpload();
    const afterFirst=await (await firstHistory).json();
    check(new URL((await firstUsage).url()).searchParams.get("source")===originalSource,"Initial usage review addresses exact original source");
    await status("Upload outcome unknown. Retry the exact retained file and identity.");
    await page.unroute(usageRead);
    // Closing an unconfirmed upload disables/removes its original opener.
    // Neither the chosen asset nor the pending request is discarded.
    await uploadDialog.getByRole("button",{name:"Close",exact:true}).press("Enter");
    await uploadDialog.waitFor({state:"hidden"});
    const resume=button("Resume upload");
    await resume.waitFor();
    mediaRecoveryCheck(await resume.evaluate(el=>el===document.activeElement),"R179-02: Retained upload closure did not focus Resume upload");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/r17902-resume-focus.jpg",type:"jpeg",quality:76});
    await resume.press("Enter");
    await uploadDialog.waitFor();
    check(await uploadDialog.evaluate(el=>el.contains(document.activeElement)),"R179-02 keyboard resumes with dialog focus");
    check(await uploadDialog.getByRole("button",{name:"Retry exact request",exact:true}).isEnabled(),"R179-02 exact retry remains available");
    check(await uploadDialog.getByText("Retained upload",{exact:true}).isVisible(),"Closing recovery preserves exact upload");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-upload-recovery-en.jpg",type:"jpeg",quality:76});
    const replayHistory=page.waitForResponse(historyRead);
    const replayUsage=page.waitForRequest(r=>usageRead(new URL(r.url())));
    await uploadDialog.getByRole("button",{name:"Retry exact request",exact:true}).click();
    const afterReplay=await (await replayHistory).json();
    check(afterReplay.head_revision===afterFirst.head_revision&&afterReplay.versions.items.length===afterFirst.versions.items.length,"Exact upload replay does not duplicate source versions");
    check(new URL((await replayUsage).url()).searchParams.get("source")===originalSource,"Retry still reviews original source");
    await status("Image ready. Private original retained.");
    await page.waitForFunction(()=>document.activeElement?.matches("h2")&&document.activeElement.textContent==="browser-replacement.png");
    const use=page.getByRole("checkbox",{name:/Browser editorial fixture/});
    await use.waitFor();
    check(!(await use.isChecked()),"Bulk usage update requires explicit reviewed selection");
    await use.check();
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-usage-review-en.jpg",type:"jpeg",quality:76});
    // Lose an actual committed usage update acknowledgement and prove the
    // exact batch is replayed rather than constructing fresh draft operations.
    const usageUpdate=url=>url.searchParams.get("action")==="media-update-usages";
    page.once("dialog",dialog=>dialog.accept());
    const committed=await interrupted("media-update-usages",()=>page.getByRole("button",{name:/Update selected drafts/}).click(),{captureReceipt:true});
    await status("Some effects may be unconfirmed. Retry the exact request.");
    check(committed.result[0]?.outcome?.receipt,"Usage update committed before acknowledgement loss");
    const exactBatch=page.waitForRequest(r=>r.method()==="POST"&&usageUpdate(new URL(r.url())));
    const batchResult=page.waitForResponse(r=>usageUpdate(new URL(r.url()))&&r.ok());
    await button("Retry exact request").click();
    check(JSON.stringify(JSON.parse((await exactBatch).postDataJSON().draft_json))===JSON.stringify(committed.request),"Usage recovery retries exact reviewed operation identities");
    const replayedBatch=await (await batchResult).json();
    check(replayedBatch[0]?.outcome?.receipt?.revision_id===committed.result[0].outcome.receipt.revision_id,"Usage replay returns original immutable draft receipt");
    await status("Review the outcome of each selected draft.");
    await page.getByRole("link",{name:"Open",exact:true}).waitFor();
    await openUpload();
    await createVersion.check();
    await chooseFile("browser-next-version.png");
    await submitUpload();
    await status("Image ready. Private original retained.");
    await openUpload();
    await uploadDialog.getByRole("radio",{name:/Save as new file/}).check();
    await chooseFile("browser-copy.png");
    const filename=uploadDialog.getByLabel("Filename",{exact:true});
    check(await filename.inputValue()==="browser-copy.png","Suggested independent filename");
    await filename.fill("browser-custom-name.png");
    await submitUpload();
    await status("Image ready. Private original retained.");
    await page.getByRole("heading",{name:"browser-custom-name.png",exact:true}).waitFor();
    // A recognized PNG with incomplete image data is retained privately
    // but cannot be represented as a ready preview.
    await button("Back to Media").click();
    await libraryHeading.waitFor();
    await openUpload();
    await chooseFile("browser-unprepared.png",Buffer.from(image,"base64").subarray(0,24));
    await submitUpload();
    await status("Original retained; a clean representation could not be prepared.");
    await page.getByRole("heading",{name:"browser-unprepared.png",exact:true}).waitFor();
    check(await page.getByText("Preparation failed",{exact:true}).count()>0,"Unprepared original has explicit failed preparation status");
    await button("Retry preparation").click();
    await status("Original retained; a clean representation could not be prepared.");
    await button("Back to Media").click();
    const failedAsset=page.getByRole("article",{name:"browser-unprepared.png",exact:true});
    await failedAsset.waitFor();
    check(await failedAsset.getByRole("link",{name:"Download private original",exact:true}).isVisible(),"Failed preparation preserves private original download");
    if(mediaEvidence)await page.screenshot({path:mediaEvidence+"/media-preparation-failed-en.jpg",type:"jpeg",quality:76});
    const oldPreview=await page.evaluate(async url=>{const response=await fetch(url);return {status:response.status,body:await response.text()}},preview);
    check(oldPreview.status===200&&oldPreview.body.includes("تصویر نمونه"),"Exact historical preview remains available after all three Media choices");
    console.log("PASS: actual Chromium three Media choices, exact upload and usage replay, preparation failure, explicit reviewed usage selection, editable independent filename and preserved exact old preview");
    check(mediaRecoveryFailures.length===0,mediaRecoveryFailures.join("; "));
    console.log("PASS: R179-01 exact preview recovery in library/picker with unchanged original, history and publication; R179-02 keyboard close/resume and exact retry");
    return {content:exactSave.content_id,preview,workspace,template:exactSave};
}

async function checkPublicationDivergence(page,fixture) {
    const call=(action,body,tab=page)=>tab.evaluate(async ({action,body,workspace})=>{
        const url=new URL(location.href);url.search="";
        const headers={Accept:"application/json",...workspace};
        if(body){
            url.searchParams.set("action","workspace-session");
            const session=await fetch(url,{headers,cache:"no-store"});
            if(!session.ok)throw new Error("Workspace session: "+session.status);
            headers["X-CSRF-TOKEN"]=(await session.json()).csrf;
            headers["Content-Type"]="application/json";
        }
        url.searchParams.set("action",action);
        const response=await fetch(url,{headers,method:body?"POST":"GET",body:body?JSON.stringify({draft_json:JSON.stringify(body)}):undefined,cache:"no-store"});
        if(!response.ok)throw new Error(action+": "+response.status+" "+await response.text());
        return response.json();
    },{action,body,workspace:fixture.workspace});
    const id=await page.evaluate(()=>crypto.randomUUID());
    const title="Overview divergence fixture";
    const save=async(expected_head,body,tab=page)=>{
        const operation_id=await tab.evaluate(()=>crypto.randomUUID());
        const result=await call("content-save",{...fixture.template,content_id:id,operation_id,expected_head,title,route:"/overview-divergence-fixture",description:body,document:{type:"doc",content:[{type:"paragraph",content:[{type:"text",text:body}]}]}},tab);
        if(result.status!=="saved"||!result.receipt?.revision_id)throw new Error("Divergence save: "+JSON.stringify(result));
        return result.receipt.revision_id;
    };
    const select=async(revision_id,tab=page)=>{
        const review=await call("publication-review",undefined,tab);
        await call("publication-select",{content_id:id,revision_id,expected_intent:review.intent_version,expected_generation:review.active_generation},tab);
    };
    const inspect=async(active,intended,head,primary)=>{
        const link=name=>page.getByRole("link",{name,exact:true});
        await link("Posts").click();
        await page.getByRole("heading",{name:"Posts",exact:true}).first().waitFor();
        const read=page.waitForResponse(r=>r.request().method()==="GET"&&new URL(r.url()).searchParams.get("view")==="overview"&&r.headers()["x-inertia"]==="true");
        await link("Overview").click();
        const view=(await (await read).json()).props.overview;
        const observed=view.content.recent.find(row=>row.id===id);
        if(!observed||observed.active_revision!==active||observed.intended_revision!==intended||observed.head_revision!==head)
            throw new Error("Divergence projection: "+JSON.stringify(observed));
        const row=page.getByRole("row").filter({hasText:title});
        await row.getByText(primary,{exact:true}).waitFor();
        await row.getByText("Unselected saved edits",{exact:true}).waitFor();
        await link("Posts").click();
        const listRow=page.getByRole("row").filter({hasText:title});
        await listRow.getByText(primary,{exact:true}).waitFor();
        await listRow.getByText("Unselected saved edits",{exact:true}).waitFor();
        await listRow.getByRole("link",{name:title,exact:true}).click();
        await page.getByRole("textbox",{name:"Content",exact:true}).waitFor();
        const editor=page.locator(".admin-editor-details");
        await editor.getByText(primary,{exact:true}).waitFor();
        await editor.getByText("Unselected saved edits",{exact:true}).waitFor();
    };
    const a=await save(null,"Selected first publication");
    await select(a);
    const b=await save(a,"Newer saved revision");
    await inspect(null,a,b,"Publication pending");
    const review=await call("publication-review");
    if(review.pending_count!==1)throw new Error("Unexpected unrelated selected changes in fixture");
    const operation_id=await page.evaluate(()=>crypto.randomUUID());
    const applied=await call("publication-apply",{operation_id,expected_intent:review.intent_version,expected_generation:review.active_generation,expected_dependencies:review.dependency_digest});
    if(applied.state!=="confirmed")throw new Error("Divergence activation: "+JSON.stringify(applied));
    await select(b);
    const c=await save(b,"Third saved revision");
    await inspect(a,b,c,"Pending update");
    const input=page.getByLabel("Summary",{exact:true});
    const retained="Unsaved local input during external change";
    await input.fill(retained);
    const preview=page.getByRole("link",{name:"Preview",exact:true});
    if(new URL(await preview.getAttribute("href")).searchParams.get("revision")!==c)throw new Error("Unexpected saved preview");
    await page.goBack();
    await page.getByRole("row").filter({hasText:title}).waitFor();
    const tab=await page.context().newPage();
    try{
        await tab.goto(new URL(page.url()).origin+"/");
        await select(null,tab);
        const d=await save(c,"Newer external-tab head",tab);
        await page.goForward();
        await input.waitFor();
        const editor=page.locator(".admin-editor-details");
        await editor.getByText("Withdrawal pending",{exact:true}).waitFor();
        await editor.getByText("Unselected saved edits",{exact:true}).waitFor();
        await page.getByText("A different saved head now exists.",{exact:false}).waitFor();
        if(await input.inputValue()!==retained||new URL(await preview.getAttribute("href")).searchParams.get("revision")!==c)
            throw new Error("External state reconciliation must not replace dirty input or exact preview");
        await page.goBack();
        await page.getByRole("row").filter({hasText:title}).waitFor();
        const withdrawal=await call("publication-review",undefined,tab);
        const op=await tab.evaluate(()=>crypto.randomUUID());
        const result=await call("publication-apply",{operation_id:op,expected_intent:withdrawal.intent_version,expected_generation:withdrawal.active_generation,expected_dependencies:withdrawal.dependency_digest},tab);
        if(result.state!=="confirmed")throw new Error("Withdrawal not confirmed");
        await page.goForward();
        await editor.getByText("Draft",{exact:true}).waitFor();
        if(await input.inputValue()!==retained)throw new Error("Forward after withdrawal loses dirty input");
        const observed=await page.evaluate(async id=>{
            const url=new URL(location.href);url.search="";url.searchParams.set("action","content-observation");url.searchParams.set("content",id);
            const r=await fetch(url,{cache:"no-store"});return r.json();
        },id);
        if(observed.head_revision!==d||observed.publication.active_revision!==null||observed.publication.intended_revision!==null)
            throw new Error("Withdrawal/external head observation incorrect");
        // Leave by explicit user discard, not a silent input replacement.
        page.once("dialog",dialog=>dialog.accept());
        await page.getByRole("link",{name:"Back to content",exact:true}).click();
        await page.getByRole("row").filter({hasText:title}).waitFor();
    }finally{await tab.close()}
    console.log("PASS: three distinct identities in Overview, list and editor; external-tab head/withdrawal, dirty history and exact selected activation");
}

async function checkEditorialRoles(context,address,editorial,users) {
    const check=(condition,label)=>{if(!condition)throw new Error(label)};
    async function withRole(name,run) {
        const roleContext=await context.browser().newContext({viewport:{width:390,height:844}});
        try {
            const page=await roleContext.newPage();
            page.on("pageerror",error=>console.error("Role browser error:",error.stack||error.message));
            await page.goto(address);
            await page.locator("#login-username").fill(name);
            await page.locator("#login-password").fill(users.password);
            const namespace=page.locator("#login-type");
            if(await namespace.count())await namespace.selectOption("local");
            await page.getByRole("button",{name:"Sign in",exact:true}).click();
            await page.getByRole("button",{name:"Sign out",exact:true}).waitFor();
            const link=name=>page.getByRole("link",{name,exact:true});
            await page.getByRole("button",{name:"Open navigation",exact:true}).click();
            await link("Posts").waitFor();
            check(await link("Media").count()===0&&await link("Publication").count()===0,"Role must not expose unrelated Media/publish navigation");
            await run(page,link);
        }finally{await roleContext.close();}
    }
    await withRole(users.reader,async(page,link)=>{
        check(await page.evaluate(async address=>{
            const url=new URL(address);
            url.searchParams.set("view","overview");
            const response=await fetch(url);
            const doc=new DOMParser().parseFromString(await response.text(),"text/html");
            const data=doc.querySelector('script[type="application/json"]')?.textContent||doc.querySelector('#app').dataset.page;
            const {props}=JSON.parse(data);
            return response.ok&&props.screen==="overview"&&props.editorial_context.can_read&&
                !props.editorial_context.can_publish&&!Object.hasOwn(props,"post_schedules");
        },address),"A reader receives no schedule data");
        await link("Posts").click();
        await page.getByRole("link",{name:"Browser editorial fixture",exact:true}).waitFor();
        check(await link("New post").count()===0,"Reader must not gain draft creation");
        const target=new URL(address);target.searchParams.set("view","posts");target.searchParams.set("content",editorial.content);
        const response=await page.goto(target.toString());
        check(response.status()===200,"Reader can open the saved document");
        const doc=page.getByRole("textbox",{name:"Content",exact:true});
        await doc.waitFor();
        check(await doc.getAttribute("contenteditable")==="false","Reader document is not editable");
        check(await page.getByRole("group",{name:"Document formatting",exact:true}).count()===0,"Reader has no editing toolbar");
        check(await page.getByRole("button",{name:"Save draft",exact:true}).count()===0,"Reader has no Save control");
        const img=doc.locator('img[alt="تصویر نمونه"]');
        await img.waitFor();
        await img.evaluate(el=>{el.loading="eager"});
        await page.waitForFunction(()=>Array.from(document.images).some(i=>i.alt==="تصویر نمونه"&&i.complete&&i.naturalWidth>0));
        check(new URL(await img.getAttribute("src")).searchParams.get("action")==="revision-image","Reader loads only the exact revision image");
        const preview=await page.evaluate(async url=>{const r=await fetch(url);return {status:r.status,text:await r.text()}},editorial.preview);
        check(preview.status===200&&preview.text.includes("متن فارسی"),"Reader exact private preview");
    });
    await withRole(users.drafter,async(page,link)=>{
        await link("Posts").click();
        await page.getByText("Your grant allows creating drafts, but does not grant browsing saved content.",{exact:true}).waitFor();
        check(await page.getByText("Browser editorial fixture",{exact:true}).count()===0,"Draft-only member cannot browse saved content");
        // Wait for the preceding Inertia navigation and its heading focus
        // restoration before exercising the next keyboard-only action.
        await page.locator('main[aria-busy="false"]').waitFor();
        const create=link("New post");
        await create.focus();
        check(await create.evaluate(el=>document.activeElement===el),"Draft-only creation receives keyboard focus");
        const doc=page.getByRole("textbox",{name:"Content",exact:true});
        try {
            await create.press("Enter");
            await page.waitForURL(url=>url.searchParams.get("view")==="posts"&&url.searchParams.get("new")==="1");
            await doc.waitFor();
        } catch(error) {
            console.error("Draft-only keyboard navigation failed:",page.url(),await page.locator("body").innerText());
            throw error;
        }
        check(await page.getByRole("button",{name:"Insert image",exact:true}).count()===0,"Draft-only member has no Media picker");
        await page.getByLabel("Title",{exact:true}).fill("Browser draft-only fixture");
        await page.getByLabel("Permalink",{exact:true}).fill("/browser-draft-only-fixture");
        await doc.fill("Draft-only keyboard workflow");
        const save=page.getByRole("button",{name:"Save draft",exact:true});
        await save.focus();
        await save.press("Enter");
        await page.getByRole("status").filter({hasText:"Draft revision saved."}).waitFor();
        await doc.fill("Resume a draft-only private copy");
        await page.getByText("Private recovery copy saved",{exact:true}).waitFor();
        page.once("dialog",dialog=>dialog.accept());
        await page.reload();
        await page.getByRole("button",{name:"Recover",exact:true}).first().click();
        await page.getByText("Private recovery copy saved",{exact:true}).waitFor();
        check((await doc.innerText()).includes("Resume a draft-only private copy"),"Recovered own edit with a saved base");
        const committed=page.waitForResponse(r=>new URL(r.url()).searchParams.get("action")==="content-save");
        await save.click();
        const response=await committed;
        check(JSON.parse(response.request().postDataJSON().draft_json).expected_head,"Expected head preserved during private recovery");
        await page.getByRole("status").filter({hasText:"Draft revision saved."}).waitFor();
        check(await link("Preview").count()===0,"Draft-only member has no read/preview grant");
        check(await page.getByRole("button",{name:"Publish",exact:true}).count()===0,"Draft-only member has no publication grant");
        await link("Back to content").click();
        await page.getByText("Your grant allows creating drafts, but does not grant browsing saved content.",{exact:true}).waitFor();
        check(await page.getByText("Browser draft-only fixture",{exact:true}).count()===0,"Own saved receipt does not grant broad discovery");
    });
    await users.selectReady(true);
    await withRole(users.drafter,async(page,link)=>{
        await link("Posts").click();
        await link("New post").click();
        const doc=page.getByRole("textbox",{name:"Content",exact:true});
        await doc.waitFor();
        await page.getByLabel("Title",{exact:true}).fill("Writer image selection");
        await page.getByLabel("Permalink",{exact:true}).fill("/writer-image-selection");
        await doc.fill("Ready images only");
        await page.getByRole("button",{name:"Insert image",exact:true}).click();
        const picker=page.getByRole("dialog",{name:"Choose image",exact:true});
        const tile=picker.getByRole("article").first();
        await tile.waitFor();
        check(await picker.getByRole("button",{name:/^(Upload image|Versions)$/}).count()===0,"No media management for writers");
        await tile.getByRole("button",{name:"Choose image",exact:true}).click();
        await picker.getByLabel("Alternative text").fill("Writer selection");
        await picker.getByRole("button",{name:"Insert image",exact:true}).click();
        const image=doc.locator('img[alt="Writer selection"]');
        await image.waitFor();
        await image.evaluate(img=>img.decode());
        const selected=new URL(await image.getAttribute("src"));
        check(selected.searchParams.get("action")==="media-image","Writer sees clean image preview");
        selected.searchParams.set("action","media-original");
        check((await page.request.get(selected.toString())).status()===403,"No original bytes for writers");
        await page.getByRole("button",{name:"Save draft",exact:true}).click();
        await page.getByRole("status").filter({hasText:"Draft revision saved."}).waitFor();
        check(await page.getByRole("button",{name:"Publish",exact:true}).count()===0,"Image selection grants no publication");
        selected.searchParams.set("action","media-image");
        check((await page.request.get(selected.toString())).status()===200,"Ready image available before revocation");
        await users.selectReady(false);
        check((await page.request.get(selected.toString())).status()===403,"Live revocation denies clean image access");
    });
    console.log("PASS: browser read-only and draft-only workflows, keyboard creation/save, opt-in ready images, private original denial and revocation");
}

// Repository-owned executable test. The browser runtime is supplied by the
// isolated development/test environment, not an application dependency.
import { createRequire } from "node:module";
const require=createRequire(import.meta.url);
const { chromium }=require(process.env.ACHRIX_TEST_PLAYWRIGHT_MODULE||"playwright");
const pin=process.env.ACHRIX_TEST_CERT_SPKI;
if(!pin)throw new Error("The disposable HTTPS certificate pin is required");
const browser=await chromium.launch({headless:true,args:["--ignore-certificate-errors-spki-list="+pin]});
try {
    const context=await browser.newContext();
    try {
        const page=await context.newPage();
        if(process.env.ACHRIX_TEST_LINKED_BROWSER==="1") {
            await checkLinkedBrowser(page,context,process.env.MANAGEMENT_URL+"/",process.env.LINKED_DESTINATION_URL,process.env.CONTROL_URL);
        } else await checkManagementBrowser(page,context,{
            management:process.env.MANAGEMENT_URL,
            control:process.env.CONTROL_URL,
            publicOrigin:process.env.PUBLIC_URL,
        });
    } finally { await context.close(); }
} finally { await browser.close(); }
