// SPDX-License-Identifier: MPL-2.0
// Nginx+njs adapter for the immutable AChrix publication tree.
// The operator's verified host/location chooses the owned publication root.
// No private-root, SQL, CMS service or dynamic HTML processing is involved.
import fs from 'fs';
import crypto from 'crypto';

const bodyTypes = ['html', 'xml', 'txt', 'css', 'js', 'png', 'jpeg', 'svg', 'webp', 'avif', 'woff', 'woff2', 'json'];
const rootIdentity = /^objects-v3\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function missing(error) {
    return error.code === 'ENOENT';
}

// Match Binding::normalize_path and the tree's decoded, exact UTF-8 route
// key. Reject ambiguous aliases instead of letting a normalized request
// cross an operator-configured site/management location boundary.
function routeKey(raw) {
    const path = raw.split('?')[0];
    if (path === '/') return path;
    if (!path.startsWith('/')) return null;
    const segments = path.slice(1).split('/');
    const trailing = segments[segments.length - 1] === '';
    if (trailing) segments.pop();
    if (segments.length === 0) return null;
    const result = [];
    for (let i = 0; i < segments.length; i++) {
        const segment = segments[i];
        if (!segment || segment.includes('#')) return null;
        let decoded;
        try { decoded = decodeURIComponent(segment); }
        catch (_) { return null; }
        if (decoded === '.' || decoded === '..' || /[/\\\x00-\x1f\x7f-\x9f]/.test(decoded)) return null;
        result.push(decoded);
    }
    return '/' + result.join('/') + (trailing ? '/' : '');
}

const optionalStat = { throwIfNoEntry: false };

function fileExists(path) {
    const stat = fs.statSync(path, optionalStat);
    if (stat === undefined) return false;
    if (!stat.isFile()) throw new Error('Invalid publication artifact');
    return true;
}

// If-None-Match uses weak comparison on GET and HEAD. Commas are valid
// inside opaque tags. Only accept a complete list, never a matching prefix
// of a malformed condition. A weak tag cannot satisfy If-Match or If-Range.
function matches(condition, opaque) {
    if (!condition) return false;
    if (/^[ \t]*\*[ \t]*$/.test(condition)) return true;
    const parts = condition.split('"');
    if (parts.length % 2 === 0) return false;
    let found = false;
    for (let i = 1; i < parts.length; i += 2) {
        const prefix = parts[i - 1];
        if (i > 1 && !prefix.includes(',')) return false;
        if (!/^[ \t,]*(?:W\/)?$/.test(prefix)) return false;
        if (/[^\x21\x23-\x7e\x80-\xff]/.test(parts[i])) return false;
        if (parts[i] === opaque) found = true;
    }
    return found && /^[ \t,]*$/.test(parts[parts.length - 1]);
}

// These keys contain an empty path segment and cannot be public routes.
// Use a single selected generation for all reads, even during activation.
function locationOf(selected, key) {
    const hash = crypto.createHash('sha256').update(key).digest('hex');
    return '/' + selected + '/' + hash.slice(0, 2) + '/' + hash.slice(2, 4) + '/' + hash;
}

function indexConfig(root, selected) {
    let data;
    try { data = fs.readFileSync(root + locationOf(selected, '//achrix/discovery') + '.txt'); }
    catch (error) {
        if (missing(error)) return null;
        throw error;
    }
    const config = JSON.parse(data.toString());
    if (config.version !== 1 || !Array.isArray(config.shards)) throw new Error('Invalid discovery index');
    return config;
}

function html(value) {
    return value.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
}

function page(r, config, code, title, content, query) {
    r.headersOut['Content-Type'] = 'text/html; charset=utf-8';
    r.headersOut['X-Robots-Tag'] = 'noindex';
    r.headersOut['Referrer-Policy'] = 'no-referrer';
    r.headersOut['Content-Security-Policy'] = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";
    // Older selected generations only supply a title and home address.
    // New generations include trusted built-in markup and no theme scripts.
    const shell = config.shell;
    const head = shell ? shell.head : '<style>body{font:1rem/1.75 system-ui;max-width:48rem;margin:2rem auto;padding:0 1rem;overflow-wrap:anywhere}h1{font-size:1.6rem}h2{font-size:1.15rem;margin-bottom:0}p{margin-top:.25rem}input,button{font:inherit;padding:.3rem .6rem;max-width:100%;box-sizing:border-box}a{color:#1846a5}form,nav{display:flex;gap:.6rem;flex-wrap:wrap}nav{margin-block:2rem}input{flex:auto;min-width:0}</style>';
    const header = shell ? shell.before_query + ' value="' + html(query || '') + '"' + shell.after_query :
        '<header><a href="' + html(config.home) + '">' + html(config.title || config.home) + '</a></header>';
    const body = '<!doctype html><html lang="' + html(config.language) + '" dir="' + html(config.direction) +
        '"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>' +
        html(title) + (shell && config.title ? ' · ' + html(config.title) : '') + '</title>' + head +
        '</head><body>' + header + '<main><h1>' + html(title) + '</h1>' + content + '</main>' +
        (shell ? shell.footer : '') + '</body></html>';
    return r.return(code, body);
}

function notFound(r, root, selected, key) {
    const config = indexConfig(root, selected);
    if (!config || !key.startsWith(decodeURIComponent(config.home))) return r.return(404);
    if (config.record_missing && r.method === 'GET') {
        // Retain a path only. Never include search terms, raw request line,
        // headers, IP, time or identity. Reporting cannot change the status.
        try {
            const log = root + '/missing-paths.log';
            const info = fs.lstatSync(log, optionalStat);
            if (info !== undefined && !info.isFile()) throw new Error('Invalid counter file');
            fs.appendFileSync(log, key.split('/').map(encodeURIComponent).join('/') + '\n', { mode: 384 });
        } catch (_) { /* A request-scoped error log would also capture the client and query. */ }
    }
    if (config.custom_not_found) {
        // The private key is unreachable as a public URL. Resolve it against
        // this request's generation, without another read of "current".
        const path = root + locationOf(selected, '//achrix/404');
        if (fs.readFileSync(path + '.record').toString() !== 'html\n//achrix/404') {
            throw new Error('Invalid retained error page');
        }
        const body = fs.readFileSync(path + '.html');
        r.headersOut['Content-Type'] = 'text/html; charset=utf-8';
        r.headersOut['Cache-Control'] = 'no-cache';
        r.headersOut['X-Content-Type-Options'] = 'nosniff';
        r.headersOut['X-Robots-Tag'] = 'noindex';
        r.headersOut['Referrer-Policy'] = 'no-referrer';
        return r.return(404, body);
    }
    const fa = /^fa(-|$)/i.test(config.language);
    const title = config.not_found_title || (fa ? 'صفحه پیدا نشد' : 'Page not found');
    const message = config.not_found_message || (fa ? 'نشانی را بررسی کنید یا به صفحهٔ اصلی برگردید.' : 'Check the address or return to the home page.');
    return page(r, config, 404, title, '<p>' + html(message) + '</p>');
}

// Keep equivalent to src/search.rs. Query interpretation and ranking are
// independent of the form, the published document schema and the CMS.
function fold(text) {
    return text.toLowerCase().replace(/[\s\u200c\u200d]/g, '').replace(/[يى]/g, 'ی').replace(/ك/g, 'ک');
}
function score(fields, phrase, words) {
    if (fields[0] === phrase) return 7;
    for (let k = 0; k < fields.length; k++) {
        if (fields[k].includes(phrase)) return 6 - k;
    }
    let best = 0;
    for (let i = 0; i < words.length; i++) {
        let rank = 0;
        for (let k = 0; k < fields.length; k++) {
            if (fields[k].includes(words[i])) { rank = 3 - k; break; }
        }
        if (!rank) return 0;
        best = Math.max(best, rank);
    }
    return best;
}

async function search(r, root, selected, config, query) {
    const phrase = fold(query);
    const words = query.split(/\s+/).map(fold).filter(Boolean);
    const matches = [];
    if (phrase) {
        // Each match contains every word, even when they occur in separate
        // fields. Skip JSON decoding for negative shards. Escaped bytes must
        // always go through the structured matcher to avoid false negatives.
        const probes = words.filter(word => !/["\\\x00-\x1f]/.test(word))
            .sort((a,b) => b.length - a.length).map(word => Buffer.from(word));
        // Let ordinary HTTP work run between expensive batches. Continue
        // reading the same immutable generation until this request ends.
        // A zero-delay timer can run in the same nginx event-loop turn.
        // Use byte budgets so small sites do not pay a timer per shard.
        let scanned = 0;
        let decoded = 0;
        for (let i = 0; i < config.shards.length; i++) {
            if (scanned >= 1024 * 1024 || decoded >= 192 * 1024) {
                await new Promise(resolve => setTimeout(resolve, 1));
                scanned = decoded = 0;
            }
            const prefix = config.shards[i];
            if (!/^[0-9a-f]{2}$/.test(prefix)) throw new Error('Invalid search partition');
            const file = root + locationOf(selected, '//achrix/search/' + prefix) + '.txt';
            const bytes = fs.readFileSync(file);
            scanned += bytes.length;
            if (probes.some(probe => bytes.indexOf(probe) < 0)) continue;
            decoded += bytes.length;
            const rows = JSON.parse(bytes.toString());
            const ids = Object.keys(rows);
            for (let j = 0; j < ids.length; j++) {
                const row = rows[ids[j]];
                const rank = score(row.fields, phrase, words);
                if (rank) matches.push({ rank, title:row.title, route:row.route, description:row.description });
            }
        }
        matches.sort((a,b) => b.rank - a.rank || (a.route < b.route ? -1 : a.route > b.route ? 1 : 0));
    }
    const fa = /^fa(-|$)/i.test(config.language);
    const title = fa ? 'جست‌وجو' : 'Search';
    let result = config.shell ? '' : '<form role="search" action="' + html(config.home) + '"><input type="search" name="q" dir="auto" aria-label="' +
        title + '" value="' + html(query) + '"><button>' + title + '</button></form>';
    const size = 20;
    const n = Number(r.args.page);
    const current = Number.isSafeInteger(n) && n > 0 && (n-1)*size < matches.length ? n : 1;
    const start = (current - 1) * size;
    if (phrase && !matches.length) result += '<p>' + (fa ? 'نتیجه‌ای پیدا نشد.' : 'No results found.') + '</p>';
    for (let i = start; i < Math.min(start + size, matches.length); i++) {
        const item = matches[i];
        result += '<article dir="auto"><h2><a href="' + html(item.route) + '">' + html(item.title) + '</a></h2><p>' +
            html(item.description) + '</p></article>';
    }
    const next = '?q=' + html(encodeURIComponent(query)) + '&amp;page=';
    if (matches.length > size) {
        result += '<nav>';
        if (start) result += '<a rel="prev" href="' + next + (current-1) + '">' + (fa ? 'قبلی' : 'Previous') + '</a>';
        if (start+size < matches.length) result += '<a rel="next" href="' + next + (current+1) + '">' + (fa ? 'بعدی' : 'Next') + '</a>';
        result += '</nav>';
    }
    return page(r, config, 200, title, result, query);
}

function serve(r) {
    if (r.method !== 'GET' && r.method !== 'HEAD') {
        r.headersOut.Allow = 'GET, HEAD';
        return r.return(405);
    }
    let key = routeKey(r.variables.request_uri);
    if (key === null || key !== r.uri) return r.return(404);
    const root = r.variables.achrix_publication_root;
    try {
        // Installation state is independent of the immutable generation.
        // Check before any content, redirect, search, feed or validator.
        if (fileExists(root + '/.achrix-disabled')) {
            r.headersOut['Cache-Control'] = 'no-store';
            return r.return(503);
        }
        // Read the pointer exactly once. Native serving receives only the
        // immutable root identity, never a path through "current".
        let selected;
        try { selected = fs.readlinkSync(root + '/current'); }
        catch (error) {
            if (missing(error)) return r.return(404);
            throw error;
        }
        if (!rootIdentity.test(selected)) {
            throw new Error('Invalid selected publication root');
        }
        if (r.args.q !== undefined || r.args.feed === 'rss') {
            const config = indexConfig(root, selected);
            if (config && key === decodeURIComponent(config.home)) {
                if (r.args.q !== undefined) {
                    const q = Array.isArray(r.args.q) ? r.args.q[0] : r.args.q;
                    return search(r, root, selected, config, q).catch(() => r.return(503));
                }
                key = '//achrix/rss';
            }
        }
        const relative = locationOf(selected, key);
        const path = root + relative;
        let retained;
        try { retained = fs.readFileSync(path + '.record'); }
        catch (error) {
            if (missing(error)) {
                if (!fs.statSync(root + '/' + selected).isDirectory()) throw new Error('Invalid selected publication root');
                return notFound(r, root, selected, key);
            }
            throw error;
        }
        const split = retained.indexOf(10);
        if (split < 1) throw new Error('Invalid retained route record');
        const end = retained.indexOf(10, split + 1);
        const keyEnd = end === -1 ? retained.length : end;
        if (!retained.slice(split + 1, keyEnd).equals(Buffer.from(key))) return r.return(404);
        const type = retained.slice(0, split).toString();
        if (type === 'gone') {
            if (end !== -1) throw new Error('Invalid retained Gone record');
            return r.return(410);
        }
        if (type === 'redirect') {
            if (end === -1) throw new Error('Invalid retained publication redirect');
            const target = retained.slice(end + 1).toString();
            if (!/^https?:\/\//.test(target) || /[\r\n]/.test(target)) throw new Error('Invalid retained publication redirect');
            return r.return(308, target);
        }
        if (!bodyTypes.includes(type)) throw new Error('Invalid retained artifact type');
        if (type === 'svg') {
            if (end === -1) throw new Error('Invalid retained SVG resource policy');
            const policy = retained.slice(end + 1).toString();
            if (!policy.startsWith("default-src 'none';") || /[\r\n]/.test(policy)) throw new Error('Invalid retained SVG resource policy');
            r.variables.achrix_csp = policy;
        } else if (end !== -1) {
            throw new Error('Unexpected retained route payload');
        }
        if (!fileExists(path + '.' + type)) throw new Error('Selected publication key has no artifact');
        // The immutable root identifies the bytes. The verified record
        // binds the route, MIME type and SVG policy. Identity and gzip
        // are semantically equivalent, not interchangeable byte ranges.
        const opaque = crypto.createHash('sha256').update(selected).update(retained).digest('hex');
        r.headersOut.ETag = 'W/"' + opaque + '"';
        const match = r.headersIn['If-Match'];
        // Defer competing preconditions to the native static handler.
        if ((match === undefined || match === '*') && r.headersIn['If-Unmodified-Since'] === undefined &&
            matches(r.headersIn['If-None-Match'], opaque)) {
            // No Content-Length is preferable to the length of an empty
            // body. A 304 describes the selected 200, including its policy.
            r.status = 304;
            r.headersOut.Vary = 'Accept-Encoding';
            if (type === 'svg') r.headersOut['Content-Security-Policy'] = r.variables.achrix_csp;
            r.sendHeader();
            return r.finish();
        }
        r.variables.achrix_file = relative + '.' + type;
        return r.internalRedirect('@achrix_static');
    } catch (error) {
        r.error('AChrix public route resolution failed: ' + error.message);
        return r.return(503);
    }
}

export default { serve };
