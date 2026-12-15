// SPDX-License-Identifier: MPL-2.0
// Nginx+njs adapter for the immutable AChrix publication tree.
// The operator's verified host/location chooses the owned publication root.
// No private-root, SQL, CMS service or dynamic HTML processing is involved.
import fs from 'fs';
import crypto from 'crypto';

const bodyTypes = ['html', 'xml', 'txt', 'css', 'js', 'png', 'jpeg', 'svg', 'webp', 'woff', 'woff2', 'json'];
const rootIdentity = /^objects\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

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
        if (!rootIdentity.test(selected) || !fs.statSync(root + '/' + selected).isDirectory()) {
            throw new Error('Invalid selected publication root');
        }
        const hash = crypto.createHash('sha256').update(key).digest('hex');
        const relative = '/' + selected + '/' + hash.slice(0, 2) + '/' + hash.slice(2, 4) + '/' + hash;
        const path = root + relative;
        let retained;
        try { retained = fs.readFileSync(path + '.key'); }
        catch (error) {
            if (missing(error)) return r.return(404);
            throw error;
        }
        if (!retained.equals(Buffer.from(key))) return r.return(404);
        if (fileExists(path + '.gone')) return r.return(410);
        if (fileExists(path + '.redirect')) {
            const target = fs.readFileSync(path + '.redirect', 'utf8');
            if (!/^https?:\/\//.test(target) || /[\r\n]/.test(target)) {
                throw new Error('Invalid retained publication redirect');
            }
            return r.return(308, target);
        }
        for (let i = 0; i < bodyTypes.length; i++) {
            const type = bodyTypes[i];
            if (fileExists(path + '.' + type)) {
                // Active document policy is part of the same immutable route
                // leaf, resolved from the already selected root.
                if (type === 'svg') {
                    const policy = fs.readFileSync(path + '.csp', 'utf8');
                    if (!policy.startsWith("default-src 'none';") || /[\r\n]/.test(policy)) {
                        throw new Error('Invalid retained SVG resource policy');
                    }
                    r.variables.achrix_csp = policy;
                }
                r.variables.achrix_file = relative + '.' + type;
                return r.internalRedirect('@achrix_static');
            }
        }
        throw new Error('Selected publication key has no artifact');
    } catch (error) {
        r.error('AChrix public route resolution failed: ' + error.message);
        return r.return(503);
    }
}

export default { serve };
