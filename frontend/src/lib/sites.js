// Pure helpers for the Sites list: health roll-up, "routes to" summary, sorting and filtering.
// Kept free of Svelte so they can be unit tested with node --test.

export const CERT_WARN_DAYS = 14;
export const CERT_BAD_DAYS = 7;

const RANK = { bad: 0, warn: 1, unknown: 2, pending: 3, ok: 4 };

/** Catch-all blocks: `(any host)`, wildcards and bare ports. Pinned above the rest of the list. */
export const isCatchAll = (s) => s.hosts.some((h) => h.startsWith('(') || h.startsWith('*') || h.startsWith(':'));

const SLD = new Set(['co', 'com', 'net', 'org', 'gov', 'ac', 'edu', 'ne', 'or', 'ltd', 'plc']);

/** The domain most hosts share (e.g. `davis.im`), so the table can mute it. '' when nothing dominates. */
export function baseDomain(sites) {
  const counts = new Map();
  for (const s of sites) {
    for (const h of s.hosts) {
      const labels = h.toLowerCase().split('.');
      if (labels.length < 2 || h.startsWith('(')) continue;
      // `x.example.co.uk`: treat common second-level suffixes (co.uk, com.au…) as part of the TLD.
      const n = labels.length >= 3 && labels.at(-1).length === 2 && SLD.has(labels.at(-2)) ? 3 : 2;
      if (labels.length < n) continue;
      const d = labels.slice(-n).join('.');
      counts.set(d, (counts.get(d) ?? 0) + 1);
    }
  }
  let best = '';
  let n = 0;
  for (const [d, c] of counts) if (c > n) [best, n] = [d, c];
  return n >= 3 ? best : '';
}

/** `bazarr.davis.im` → ['bazarr', '.davis.im'] when base is `davis.im`; otherwise [host, '']. */
export function splitHost(host, base) {
  if (base && host.toLowerCase().endsWith(`.${base}`) && host.length > base.length + 1) {
    const cut = host.length - base.length - 1;
    return [host.slice(0, cut), host.slice(cut)];
  }
  return [host, ''];
}

/** `foo.com:8443` → `foo.com`, `[::1]:443` → `[::1]`; other values unchanged (lowercased). */
export function stripPort(authority) {
  const a = authority.toLowerCase();
  if (a.startsWith('[')) return a.slice(0, a.indexOf(']') + 1) || a;
  const i = a.lastIndexOf(':');
  return i > 0 && a.indexOf(':') === i && /^\d+$/.test(a.slice(i + 1)) ? a.slice(0, i) : a;
}

// Logged hosts keep any explicit port; merge them per hostname. Cached per traffic object.
const merged = new WeakMap();
function byHostname(traffic) {
  let out = merged.get(traffic);
  if (out) return out;
  out = Object.create(null); // hostnames like `constructor` must not hit Object.prototype
  for (const [k, t] of Object.entries(traffic)) {
    const h = stripPort(k);
    const o = (out[h] ??= { requests: 0, errors_4xx: 0, errors_5xx: 0 });
    o.requests += t.requests;
    o.errors_4xx += t.errors_4xx;
    o.errors_5xx += t.errors_5xx;
  }
  merged.set(traffic, out);
  return out;
}

/**
 * Sum of the per-host traffic counters for a site, or null when it saw no requests.
 * Traffic is keyed by the requested hostname, so a wildcard host (`*.example.com`) also collects
 * requests for single-label subdomains that no other site claims exactly (`exactHosts`, lowercased).
 * `(any host)` catch-alls are not attributed: the overview can't tell which requests fell through to them.
 */
export function siteTraffic(s, traffic, exactHosts = new Set()) {
  if (!traffic) return null;
  traffic = byHostname(traffic);
  const keys = new Set();
  for (const h of s.hosts) {
    const host = h.toLowerCase();
    if (host.startsWith('*.')) {
      const suffix = host.slice(1);
      for (const k of Object.keys(traffic)) {
        const sub = k.endsWith(suffix) ? k.slice(0, -suffix.length) : '';
        if (sub && !sub.includes('.') && !exactHosts.has(k)) keys.add(k);
      }
    } else {
      keys.add(host);
    }
  }
  let requests = 0;
  let errors_4xx = 0;
  let errors_5xx = 0;
  for (const k of keys) {
    const t = traffic[k];
    if (t) {
      requests += t.requests;
      errors_4xx += t.errors_4xx;
      errors_5xx += t.errors_5xx;
    }
  }
  return requests > 0 ? { requests, errors_4xx, errors_5xx } : null;
}

/**
 * What the site does, in one line: where it proxies to, which folder it serves, where it
 * redirects, or what fixed response it returns. `also` lists the other kinds the site mixes in.
 */
export function siteTarget(s) {
  const kinds = [];
  const hs = s.handlers ?? [];
  const proxy = s.upstreams.length > 0 || hs.some((h) => h.kind === 'reverse_proxy');
  // Roots can come from `root` directives or a file_server's own `root`, possibly on different
  // path branches; the flattened handler list can't say which serves what, so show the first
  // file_server root (else the first `root`) and count the rest.
  const roots = [...new Set([
    ...hs.filter((h) => h.kind === 'file_server' && h.detail).map((h) => h.detail.replace(/^root /, '')),
    ...hs.filter((h) => h.kind === 'root').map((h) => h.detail),
  ])];
  const files = hs.some((h) => h.kind === 'file_server');
  const redirect = hs.find((h) => h.kind === 'static_response' && h.detail.startsWith('redirect '));
  const response = hs.find((h) => h.kind === 'static_response' && !h.detail.startsWith('redirect '));
  if (proxy) kinds.push('proxy');
  if (files) kinds.push('files');
  if (redirect) kinds.push('redirect');
  if (response) kinds.push('response');

  let t;
  if (proxy) {
    const isDyn = (h) => /^dynamic \(/.test(h.detail); // backend marker for dynamic_upstreams
    const dyn = hs.find((h) => h.kind === 'reverse_proxy' && isDyn(h));
    // `upstreams` comes back sorted; the handler detail keeps the configured order.
    const configured = hs
      .filter((h) => h.kind === 'reverse_proxy' && !isDyn(h))
      .flatMap((h) => h.detail.split(', ').map((d) => d.replace(/^https:\/\//, '')))
      .find((d) => s.upstreams.some((u) => u.dial === d));
    const primary = s.upstreams.find((u) => u.dial === configured) ?? s.upstreams[0];
    const others = primary ? s.upstreams.filter((u) => u !== primary).map((u) => u.dial) : [];
    if (primary && dyn) others.push(dyn.detail); // a dynamic route next to static ones
    t = primary
      ? { kind: 'proxy', text: primary.dial, upstream: primary, more: others.length, others }
      : { kind: 'proxy', text: dyn?.detail || 'proxy', more: 0, others };
  } else if (files) {
    t = { kind: 'files', text: roots[0] ?? 'file server', more: Math.max(0, roots.length - 1), roots };
  } else if (redirect) {
    const m = redirect.detail.match(/^redirect (\S+) → (.*)$/);
    t = { kind: 'redirect', text: m ? m[2] : redirect.detail, code: m?.[1], more: 0 };
  } else if (response) {
    t = { kind: 'response', text: response.detail.trim(), more: 0 };
  } else {
    t = { kind: 'none', text: '', more: 0 };
  }
  t.also = kinds.filter((k) => k !== t.kind);
  return t;
}

/** Full handler chain and matched paths, for a tooltip. */
export function handlerChain(s) {
  const lines = (s.handlers ?? []).map((h) => (h.detail ? `${h.kind}: ${h.detail}` : h.kind));
  if (s.paths?.length) lines.push(`paths: ${s.paths.join(' ')}`);
  return lines.join('\n');
}

/**
 * Roll a site's upstreams, certificate and recent 5xx errors into one level plus the reasons for it.
 * `checking` / `certChecking`: upstream dials and certificate hosts whose checks are still in flight.
 * `certProbe`: whether certificate probing is configured (otherwise a missing cert says nothing).
 * `exactHosts`: every exact hostname in the config, for wildcard traffic attribution.
 */
export function siteHealth(s, { traffic, exactHosts, checking, certChecking, certProbe = false } = {}) {
  const bad = [];
  const warn = [];
  for (const u of s.upstreams) {
    if (u.reachable === false) bad.push(`${u.dial} is unreachable`);
  }
  const days = s.cert?.days_left;
  if (days != null && days < CERT_BAD_DAYS) bad.push(`Certificate expires in ${days}d`);
  else if (days != null && days < CERT_WARN_DAYS) warn.push(`Certificate expires in ${days}d`);
  const tr = siteTraffic(s, traffic, exactHosts);
  if (tr?.errors_5xx) {
    const msg = `${tr.errors_5xx} of ${tr.requests} recent requests returned 5xx`;
    if (tr.requests >= 10 && tr.errors_5xx / tr.requests >= 0.5) bad.push(msg);
    else warn.push(msg);
  }
  if (bad.length) return { level: 'bad', reasons: [...bad, ...warn] };
  if (warn.length) return { level: 'warn', reasons: warn };
  const unknown = s.upstreams.filter((u) => u.reachable == null);
  if (unknown.some((u) => checking?.has(u.dial))) return { level: 'pending', reasons: ['Checking upstreams…'] };
  if (!s.cert && s.cert_host && certChecking?.has(s.cert_host)) return { level: 'pending', reasons: ['Checking certificate…'] };
  if (unknown.length) return { level: 'unknown', reasons: ['Upstream reachability unknown'] };
  if ((s.handlers ?? []).some((h) => h.kind === 'reverse_proxy' && /^dynamic \(/.test(h.detail))) {
    return { level: 'unknown', reasons: ['Dynamic upstreams are not probed'] };
  }
  if (certProbe && s.cert_host && !s.cert) return { level: 'unknown', reasons: [`No certificate could be read for ${s.cert_host}`] };
  return { level: 'ok', reasons: ['Healthy'] };
}

/** The 24h history of the site's worst upstream, or null when there are no probes yet. */
export function siteUptime(s, history) {
  let worst = null;
  for (const u of s.upstreams) {
    const h = history?.[u.dial];
    if (!h || !h.samples) continue;
    if (!worst || h.uptime_pct < worst.uptime_pct) worst = { ...h, dial: u.dial };
  }
  return worst;
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

/** First activation direction per sortable column. */
export const SORT_DEFAULT_DIR = { status: 'asc', name: 'asc', uptime: 'asc', traffic: 'desc', cert: 'asc' };

/**
 * Sort rows by a column. `value(row, key)` returns the sort value (number, string or null).
 * Nulls always go last; ties fall back to the site name.
 */
export function sortRows(rows, key, dir, value) {
  const f = dir === 'desc' ? -1 : 1;
  return [...rows].sort((a, b) => {
    const va = value(a, key);
    const vb = value(b, key);
    if (va == null && vb != null) return 1;
    if (vb == null && va != null) return -1;
    let c = 0;
    if (va != null && vb != null) c = typeof va === 'number' ? va - vb : collator.compare(va, vb);
    return c * f || collator.compare(value(a, 'name'), value(b, 'name'));
  });
}

export const healthRank = (level) => RANK[level] ?? 9;

/** 1234 → '1.2k', 1_500_000 → '1.5M'. */
export function compactNum(n) {
  if (n < 1000) return String(n);
  if (n < 1e6) return `${(n / 1000).toFixed(n < 10000 ? 1 : 0).replace(/\.0$/, '')}k`;
  return `${(n / 1e6).toFixed(1).replace(/\.0$/, '')}M`;
}
