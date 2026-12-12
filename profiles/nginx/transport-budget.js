// SPDX-License-Identifier: MPL-2.0
// Optional declared-length preflight for an explicitly aligned management
// proxy. Native application admission remains authoritative. No defaults,
// new limits, buffering or body inspection are introduced here.
function decimal(value) {
    if (typeof value !== 'string' || !/^[0-9]+$/.test(value)) return null;
    const n = Number(value);
    return Number.isSafeInteger(n) ? n : null;
}

function rejected(r) {
    const length = decimal(r.headersIn['Content-Length']);
    if (length === null) return '0';
    const type = (r.headersIn['Content-Type'] || '').split(';')[0].trim().toLowerCase();
    const budget = decimal(process.env[type === 'multipart/form-data'
        ? 'ACHRIX_UPLOAD_BODY_BYTES' : 'ACHRIX_REQUEST_BODY_BYTES']);
    return budget !== null && length > budget ? '1' : '0';
}

export default { rejected };
