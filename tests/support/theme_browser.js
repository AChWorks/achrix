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
try {
  const context=await browser.newContext({acceptDownloads:true});
  try{
    const page=await context.newPage();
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
    await editor.fill('document.body.dataset.themeFixture = "yes";');
    await page.getByRole("button",{name:"Assets",exact:true}).click();
    await page.getByLabel("Declared relative path").fill("assets/fixture.txt");
    await page.getByLabel("Asset file",{exact:true}).setInputFiles({name:"fixture.txt",mimeType:"text/plain",buffer:Buffer.from("synthetic theme asset")});
    await page.getByRole("button",{name:"Upload asset",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Asset admitted."}).waitFor();
    await page.getByRole("button",{name:"Save draft",exact:true}).click();
    await page.getByRole("status").filter({hasText:"Theme revision saved."}).waitFor();
    await page.getByRole("button",{name:"site.js",exact:true}).click();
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
    await page.getByRole("button",{name:"Prepare preview",exact:true}).click();
    const link=page.getByRole("link",{name:"Open isolated preview",exact:true});
    await link.waitFor();
    const url=await link.getAttribute("href");
    check(new URL(url).origin===process.env.PREVIEW_URL,"Dedicated preview origin");
    const preview=await context.newPage();
    let response;
    try {response=await preview.goto(url)}catch{throw new Error("Preview navigation failed")}
    check(response?.status()===200,"Actual preview HTTP");
    check(response.headers()["cache-control"]?.includes("no-store"),"Preview no-store");
    check(response.headers()["x-robots-tag"]?.includes("noindex"),"Preview noindex");
    await preview.waitForFunction(()=>document.body.dataset.themeFixture==="yes").catch(()=>{throw new Error("Theme script did not execute in isolated preview")});
    check((await context.cookies(url)).length===0,"Preview host has no management cookie");
    const asset=await preview.evaluate(async()=>{const r=await fetch(new URL("assets/fixture.txt",location.href));return [r.status,await r.text()]});
    check(asset[0]===200&&asset[1]==="synthetic theme asset","Exact preview asset");
    await preview.close();
    await page.getByRole("button",{name:"Sign out",exact:true}).click();
    await page.locator("#login-username").waitFor();
    const afterLogout=await context.newPage();
    let rejected;try{rejected=await afterLogout.goto(url)}catch{throw new Error("Preview revocation navigation failed")}
    check(rejected?.status()===410,"Preview expires on source logout");
    await afterLogout.close();
    console.log("PASS: Chromium Theme source editing, read-only diff, typed asset upload, actual ZIP export/import, isolated runnable preview and logout invalidation");
  }finally{await context.close()}
}finally{await browser.close()}
