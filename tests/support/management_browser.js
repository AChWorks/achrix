// SPDX-License-Identifier: MPL-2.0
// Run against the actual AChrix executable in the disposable HTTPS fixture.
async function checkManagementBrowser(page, context, { management, control, publicOrigin }) {
    const a = management + "/", b = management + "/team";
    const check = (condition, label) => { if (!condition) throw new Error(label); };
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    const visit = async (url) => {
        const response = await page.goto(url);
        check(response?.status() === 200, "Management navigation failed");
    };
    const login = async (address, password) => {
        await visit(address);
        await page.locator("#login-username").fill("owner");
        await page.locator("#login-password").fill(password);
        const namespace = page.locator("#login-type");
        if (await namespace.count()) await namespace.selectOption("local");
        await page.getByRole("button", {name:"Sign in",exact:true}).click();
        await page.getByRole("button", {name:"Sign out",exact:true}).waitFor();
        check(new URL(page.url()).pathname === new URL(address).pathname,
            "Login must retain the actual management address");
    };

    await login(a, "synthetic-local-a-password");
    await page.evaluate(() => { window.achrixNavigationMarker = true; });
    await page.getByRole("link", {name:"Accounts",exact:true}).click();
    await page.getByRole("heading", {name:"Accounts",exact:true}).first().waitFor();
    await page.getByRole("link", {name:"Settings",exact:true}).click();
    await page.getByRole("heading", {name:"Settings",exact:true}).first().waitFor();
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
    console.log("PASS: actual root login, native Inertia no-document-reload navigation, Persian RTL/mobile and desktop");

    await login(b, "synthetic-local-b-password");
    check(await page.getByRole("link", {name:"Accounts",exact:true}).count() === 0,
        "Member navigation must not display administrator controls");
    await login(control, "synthetic-control-password");
    await page.getByRole("heading", {name:"Sites",exact:true}).first().waitFor();
    const manage = page.getByRole("link", {name:"Manage",exact:true});
    check(await manage.count() === 2, "Control inventory");
    await manage.nth(1).click();
    await page.getByRole("heading", {name:"Accounts",exact:true}).first().waitFor();
    check((await page.locator("main").innerText()).includes(b), "Selected-site address");
    console.log("PASS: actual nested login, member navigation, separate Control login and one selected-site view");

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
