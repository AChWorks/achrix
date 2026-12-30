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

function serve(r) {
    if (r.method !== 'GET' && r.method !== 'HEAD') {
        r.headersOut.Allow = 'GET, HEAD';
        return r.return(405);
    }
    const key = routeKey(r.variables.request_uri);
    if (key === null || key !== r.uri) return r.return(404);
    const root = r.variables.achrix_publication_root;
    try {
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
        const hash = crypto.createHash('sha256').update(key).digest('hex');
        const relative = '/' + selected + '/' + hash.slice(0, 2) + '/' + hash.slice(2, 4) + '/' + hash;
        const path = root + relative;
        let retained;
        try { retained = fs.readFileSync(path + '.record'); }
        catch (error) {
            if (missing(error)) {
                if (!fs.statSync(root + '/' + selected).isDirectory()) throw new Error('Invalid selected publication root');
                return r.return(404);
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
