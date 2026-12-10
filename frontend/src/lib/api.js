export async function api(path, { method = 'GET', body } = {}) {
  const t0 = performance.now();
  console.debug(`[caddyshack] → ${method} ${path}`);
  let res;
  try {
    res = await fetch(`/api${path}`, {
      method,
      headers: body ? { 'Content-Type': 'application/json' } : {},
      body: body ? JSON.stringify(body) : undefined,
      credentials: 'same-origin',
    });
  } catch (e) {
    console.error(`[caddyshack] ✗ ${method} ${path} network error after ${Math.round(performance.now() - t0)}ms`, e);
    throw new Error(`Network error: ${e.message}`);
  }
  const data = await res.json().catch(() => ({}));
  const ms = Math.round(performance.now() - t0);
  (res.ok ? console.debug : console.warn)(`[caddyshack] ← ${method} ${path} ${res.status} in ${ms}ms`, res.ok ? '' : data);
  if (!res.ok) {
    const err = new Error(data.error || `Request failed (${res.status})`);
    err.status = res.status;
    throw err;
  }
  return data;
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// `ts` is a unix timestamp in seconds (as stored by the backend).
export function fmtAgo(ts) {
  if (ts == null) return '';
  const secs = Math.max(0, Date.now() / 1000 - ts);
  const units = [
    [86400, 'day'],
    [3600, 'hour'],
    [60, 'minute'],
  ];
  for (const [size, name] of units) {
    const n = Math.floor(secs / size);
    if (n >= 1) return `${n} ${name}${n === 1 ? '' : 's'}`;
  }
  return 'less than a minute';
}

export function fmtDate(ts) {
  return ts ? new Date(ts * 1000).toLocaleString() : '';
}
