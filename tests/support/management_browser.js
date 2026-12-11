// SPDX-License-Identifier: MPL-2.0
// Run in an isolated Playwright context against the disposable HTTPS fixture.
// A caller supplies the three READY URLs. No product UI is implied.
async function checkManagementBrowser(page, context, { management, control, publicOrigin }) {
    const a = management, b = management + "/team";
    const check = (condition, label) => {
        if (!condition) throw new Error(label);
    };
    const get = async (url, expected, contains) => {
        const response = await page.goto(url);
        check(response.status() === expected, "Unexpected navigation status: " + url);
        if (contains) check((await response.text()).includes(contains), "Wrong fixture result: " + url);
    };
    const post = async (path, payload) => {
        return page.evaluate(async ({path, payload}) => {
            const xsrf = document.cookie.split("; ").find(c => c.startsWith("XSRF-TOKEN="));
            const headers = {"Content-Type": "application/json", "Accept": "application/json"};
            if (xsrf) headers["X-XSRF-TOKEN"] = decodeURIComponent(xsrf.slice("XSRF-TOKEN=".length));
            const response = await fetch(path, {method: "POST", headers, body: JSON.stringify(payload)});
            return {status: response.status, body: await response.text()};
        }, {path, payload});
    };
    const login = async (base, prefix, password, expected) => {
        await get(base + "/probe", 200);
        const result = await post(prefix + "/login/local", {login: "owner", password});
        check(result.status === 200 && result.body === "1:owner", "Ordinary fixture login failed");
        await get(base + "/who", 200, expected);
    };
    const aScope = "site:10000000-0000-4000-8000-000000000002";
    const bScope = "site:10000000-0000-4000-8000-000000000003";
    await login(a, "", "synthetic-local-a-password", aScope + ":1:owner:true:true");
    await login(b, "/team", "synthetic-local-b-password", bScope + ":1:owner:true:false");
    const cookieAtTeam = (await context.cookies([b + "/who"])).filter(c => c.name === "XSRF-TOKEN");
    const firstXsrf = await page.evaluate(() =>
        document.cookie.split("; ").find(c => c.startsWith("XSRF-TOKEN="))?.slice("XSRF-TOKEN=".length));
    check(cookieAtTeam.length === 2, "Expected root and nested native CSRF cookies");
    check(firstXsrf === cookieAtTeam.find(c => c.path === "/team")?.value, "Nested page must observe its own token first");
    await login(control, "/control", "synthetic-control-password", "control:1:owner:true:true");
    const selected = await post("/control/selected", {});
    check(selected.status === 200 && selected.body.startsWith("retained:"),
        "Control must reconcile the retained selected-site account through actual ingress");
    const scoped = (await context.cookies()).filter(c => c.name.startsWith("achrix_session_"));
    check(scoped.length === 3 && scoped.every(c => c.secure && c.httpOnly), "Expected three secure HttpOnly sessions");
    check(scoped.filter(c => c.domain === "localhost").map(c => c.path).sort().join(",") === "/,/team",
        "Distinct same-host management paths");
    check(scoped.some(c => c.domain === "127.0.0.1" && c.path === "/control"), "Distinct Control hostname");
    await get(a + "/who", 200, aScope + ":1:owner:true:true");
    await get(b + "/who", 200, bScope + ":1:owner:true:false");
    const loggedOut = await post("/team/logout", {});
    check(loggedOut.status === 200, "Nested logout failed");
    await get(b + "/who", 401);
    await get(a + "/who", 200, aScope + ":1:owner:true:true");
    await get(control + "/who", 200, "control:1:owner:true:true");
    await get(publicOrigin + "/", 200, "public site A");
    check(await page.evaluate(() => document.body.dataset.fixture) === "a", "Public fixture script A");
    check((await context.cookies([publicOrigin + "/"])).every(c => !c.name.startsWith("achrix_session_")),
        "Management sessions must not belong to the distinct public hostname");
    await get(publicOrigin + "/news/", 200, "public site B");
    check(await page.evaluate(() => document.body.dataset.fixture) === "b", "Public fixture script B");
    await get(publicOrigin + "/asset.txt", 200, "asset A");
    await get(publicOrigin + "/news/asset.txt", 200, "asset B");
    console.log("PASS: Chromium native HTTPS login, nested cookie selection, distinct Control hostname, selected-site reconciliation, ordinary scoped logout, and separate executable public fixture origin and assets");
}
