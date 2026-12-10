// Pure helpers over the visual-editor site model (see PLAN-visual-editor.md).
// Rule for contributors: when you change an item, set raw = null (touch) so the
// backend re-synthesizes it; untouched items round-trip byte-for-byte via raw.

const ROUTE_TYPES = ['route', 'proxy', 'file_server', 'redir', 'respond'];
const ACTION_TYPES = ['proxy', 'file_server', 'redir', 'respond'];
const COMPANION_TYPES = ['root', 'try_files', 'import', 'encode', 'header', 'basic_auth'];
const OPTION_TYPES = ['encode', 'log', 'tls', 'basic_auth'];

export const SECURITY_HEADERS = [
  ['Strict-Transport-Security', '"max-age=31536000; includeSubDomains"'],
  ['X-Content-Type-Options', '"nosniff"'],
  ['X-Frame-Options', '"DENY"'],
  ['Referrer-Policy', '"strict-origin-when-cross-origin"'],
];

const unquote = (s) =>
  typeof s === 'string' && s.length >= 2 && /^(["`]).*\1$/s.test(s) ? s.slice(1, -1) : s;
const lc = (s) => (s || '').toLowerCase();

function base(type, fields) {
  return { type, raw: null, comment: null, matcher: null, ...fields };
}

// ---- touching ----

export function touch(item) {
  item.raw = null;
  return item;
}

export function touchHeader(model) {
  if (model.kind !== 'nested' && model.header) model.header.raw = null;
  if (model.matcher) model.matcher.raw = null;
  return model;
}

// ---- routes ----

export function isRoute(item) {
  return !!item && ROUTE_TYPES.includes(item.type);
}

function summarize(item) {
  const at = item.matcher && item.matcher !== '*' ? ` ${item.matcher}` : '';
  switch (item.type) {
    case 'proxy': return `proxy${at} to ${item.upstreams.join(' ')}`;
    case 'file_server': return `files${at}`;
    case 'redir': return `redirect${at} to ${item.to}${item.code ? ' ' + item.code : ''}`;
    case 'respond': return `respond${at}${item.status ? ' ' + item.status : ''}`;
    case 'route': {
      const a = routeAction(item);
      const inner = a.action ? summarize(a.action) : `${item.form} block`;
      return `${item.form}${at}: ${inner}`;
    }
    default: return item.type;
  }
}

export function routes(model) {
  const out = [];
  model.items.forEach((item, index) => {
    if (isRoute(item)) out.push({ index, item, summary: summarize(item) });
  });
  return out;
}

// Caddy's directive order, for the directives a route row can be.
// handle_path is adapted as a handle, so the two sort together.
const DIRECTIVE_POS = { redir: 0, handle: 1, route: 2, respond: 3, proxy: 4, file_server: 5 };

function directiveOf(item) {
  if (item.type !== 'route') return item.type;
  return item.form === 'route' ? 'route' : 'handle';
}

// The single path a route matches, or null; mirrors Caddy, which only compares a lone
// path (inline `/x`, or a named matcher defined as exactly `path /x`).
function singlePath(model, item) {
  const m = item.matcher;
  if (!m || m === '*') return null;
  if (m.startsWith('/')) return m;
  if (!m.startsWith('@')) return null;
  const def = model.items.find((x) => x.type === 'matcher' && x.name === m);
  return def && def.def.length === 2 && def.def[0] === 'path' ? unquote(def.def[1]) : null;
}

const hasMatcher = (item) => !!item.matcher && item.matcher !== '*';

// Caddy's sortRoutes comparator (caddyconfig/httpcaddyfile/directives.go).
function caddyLess(a, b) {
  if (a.dir !== b.dir) return DIRECTIVE_POS[a.dir] < DIRECTIVE_POS[b.dir];
  if (a.path && b.path) {
    const at = a.path.replace(/\*$/, '');
    const bt = b.path.replace(/\*$/, '');
    if (at === bt) return a.path.length < b.path.length;
    if (at.length === bt.length) return at < bt; // equal length: lexical
    return at.length > bt.length;
  }
  return a.matched && !b.matched;
}

// Go's sort.SliceStable (insertion sort in blocks of 20, then SymMerge). Caddy's comparator
// is not transitive (a host matcher vs. two paths), so matching Go's algorithm matters.
function goStableSort(data, less) {
  const swap = (i, j) => { [data[i], data[j]] = [data[j], data[i]]; };
  const insertion = (a, b) => {
    for (let i = a + 1; i < b; i++) for (let j = i; j > a && less(data[j], data[j - 1]); j--) swap(j, j - 1);
  };
  const swapRange = (a, b, n) => { for (let i = 0; i < n; i++) swap(a + i, b + i); };
  const rotate = (a, m, b) => {
    let i = m - a;
    let j = b - m;
    while (i !== j) {
      if (i > j) { swapRange(m - i, m, j); i -= j; } else { swapRange(m - i, m + j - i, i); j -= i; }
    }
    swapRange(m - i, m, i);
  };
  const symMerge = (a, m, b) => {
    if (m - a === 1) {
      let i = m;
      let j = b;
      while (i < j) { const h = (i + j) >>> 1; if (less(data[h], data[a])) i = h + 1; else j = h; }
      for (let k = a; k < i - 1; k++) swap(k, k + 1);
      return;
    }
    if (b - m === 1) {
      let i = a;
      let j = m;
      while (i < j) { const h = (i + j) >>> 1; if (!less(data[m], data[h])) i = h + 1; else j = h; }
      for (let k = m; k > i; k--) swap(k, k - 1);
      return;
    }
    const mid = (a + b) >>> 1;
    const n = mid + m;
    let start;
    let r;
    if (m > mid) { start = n - b; r = mid; } else { start = a; r = m; }
    const p = n - 1;
    while (start < r) {
      const c = (start + r) >>> 1;
      if (!less(data[p - c], data[c])) start = c + 1; else r = c;
    }
    const end = n - start;
    if (start < m && m < end) rotate(start, m, end);
    if (a < start && start < mid) symMerge(a, start, mid);
    if (mid < end && end < b) symMerge(mid, end, b);
  };
  const n = data.length;
  let block = 20;
  let a = 0;
  let b = block;
  while (b <= n) { insertion(a, b); a = b; b += block; }
  insertion(a, n);
  while (block < n) {
    a = 0;
    b = 2 * block;
    while (b <= n) { symMerge(a, a + block, b); a = b; b += 2 * block; }
    if (a + block < n) symMerge(a, a + block, n);
    block *= 2;
  }
  return data;
}

// Caddy's evaluation order of the route rows (see the sorting algorithm in Caddy's docs).
export function effectiveOrder(model) {
  const rows = routes(model).map((r) => ({
    ...r, dir: directiveOf(r.item), path: singlePath(model, r.item), matched: hasMatcher(r.item),
  }));
  return goStableSort(rows, caddyLess).map(({ index, item, summary }) => ({ index, item, summary }));
}

const isCatchAll = (item) => !item.matcher || item.matcher === '*';

// Item indices of catch-all routes that are not last in effective order.
export function shadowed(model) {
  const order = effectiveOrder(model);
  return order.slice(0, -1).filter((r) => isCatchAll(r.item)).map((r) => r.index);
}

export function routeAction(route) {
  if (ACTION_TYPES.includes(route.type)) {
    return { kind: route.type, action: route, companions: [], others: [] };
  }
  const actions = [];
  const companions = [];
  const others = [];
  for (const it of route.items || []) {
    if (ACTION_TYPES.includes(it.type)) actions.push(it);
    else if (COMPANION_TYPES.includes(it.type)) companions.push(it);
    else others.push(it);
  }
  const clean = others.every((o) => o.type === 'blank' || o.type === 'comment');
  if (actions.length === 1 && clean) {
    return { kind: actions[0].type, action: actions[0], companions, others };
  }
  return { kind: 'custom', action: actions[0] || null, companions, others };
}

// ---- builders ----

function handle(path, items) {
  return base('route', { form: 'handle', matcher: path || null, items });
}

// A new route's default path: `/*` matches everything under /, while `/` alone matches
// only the exact path /.
export const DEFAULT_ROUTE_PATH = '/*';

export function newProxyRoute(path, upstream) {
  const p = base('proxy', {
    upstreams: upstream ? [upstream] : [], tls_insecure: false, headers: [], extra: [],
  });
  return path ? handle(path, [p]) : p;
}

export function newFilesRoute(path, root) {
  const items = [base('root', { matcher: '*', path: root }), base('file_server', { browse: false, extra: [] })];
  return handle(path, items); // root must be scoped, so always a handle
}

export function newRedirectRoute(path, to, code) {
  return base('redir', { matcher: path || null, to, code: code == null ? null : String(code) });
}

export function newRespondRoute(path, body, status) {
  return base('respond', {
    matcher: path || null, body: body ?? null, status: status ?? null, extra: [],
  });
}

const AUTH_DIRECTIVES = ['basic_auth', 'basicauth', 'forward_auth'];
const AUTH_WORD = /(^|[^A-Za-z0-9_])(basic_auth|basicauth|forward_auth)(?![A-Za-z0-9_])/;

// Imported directives known not to answer or reorder requests; anything else blocks a
// switch to redirect/respond.
const ACTION_SAFE_IMPORTED = new Set(['header', 'encode', 'log', 'tls', 'import']);
const UNSAFE_WORD = /(^|[\s{])(route|handle|handle_path|basic_auth|basicauth|forward_auth)(?=[\s{]|$)/;
function redirectUnsafe(d, snippet) {
  if (/\{[^\s}]/.test(d.text)) {
    return `The snippet "${snippet}" uses placeholders such as {args...}, so what it adds can't be checked.`;
  }
  if (UNSAFE_WORD.test(d.text)) return `The snippet "${snippet}" contains routing or authentication directives.`;
  if (d.name.startsWith('@') || ACTION_SAFE_IMPORTED.has(d.name)) return null;
  return `The snippet "${snippet}" contains "${d.name}", which isn't known to be safe here.`;
}

// Every import in the site at any depth: structured import items, and `import` lines in
// custom text (route blocks, Advanced items, ...), as {type: 'import', name, args}.
function allImports(items, out = []) {
  for (const it of items || []) {
    if (it.type === 'import') out.push({ type: 'import', name: it.name || '', args: it.args || [] });
    if (Array.isArray(it.items)) allImports(it.items, out);
    for (const l of [...(it.lines || []), ...(it.extra || [])]) {
      const w = l.replace(/(^|\s)#.*$/, '').trim().split(/\s+/);
      if (w[0] === 'import') out.push({ type: 'import', name: w[1] || '', args: w.slice(2) });
    }
  }
  return out;
}

// Why no route in this site may switch to `kind` (redir/respond), or null. Deliberately
// broad: Caddy sorts redir/respond ahead of most directives (auth included) wherever they
// end up, so any authentication anywhere in the site (structured, custom text, nested
// blocks or imports) blocks it, as does any import that doesn't resolve to snippets made
// only of known-safe directives.
// Whether any item at any depth, other than `except`, carries authentication: structured
// auth items, or basic_auth/basicauth/forward_auth in any custom text, extra lines or other
// field. Comments (comment items, `comment` fields, `# ...` in lines) are skipped.
function siteHasAuth(items, except = null) {
  const strip = (v) => (typeof v === 'string' ? v.replace(/(^|\s)#.*$/, '') : v);
  const scan = (v) => {
    if (Array.isArray(v)) return v.some(scan);
    if (v && typeof v === 'object') {
      if (v === except || v.type === 'comment') return false;
      return Object.entries(v).some(([k, x]) => k !== 'comment' && scan(x));
    }
    return typeof v === 'string' && AUTH_WORD.test(strip(v));
  };
  return scan(items || []);
}

export function actionBlocked(model, kind, snippetBodies = {}) {
  if (kind !== 'redir' && kind !== 'respond') return null;
  const items = model?.items || [];
  if (siteHasAuth(items)) {
    return 'This site uses authentication (basic_auth or forward_auth). Caddy runs redirects and fixed responses before it, so they could skip the login. Edit the route as Custom or in the Caddyfile.';
  }
  const why = importsResolve({ items: allImports(items) }, snippetBodies, redirectUnsafe);
  if (why) return `${why} A redirect or fixed response could skip what it adds. Edit the route as Custom or in the Caddyfile.`;
  return null;
}

// Change a route row's action. A route block keeps its wrapper (form, matcher, comment) and
// companions (auth, headers, imports, ...); only the action item is swapped. root/try_files
// only make sense for Files, so they are dropped when leaving it and `root` is added when
// entering it. A bare directive becomes the new builder result (Files needs a handle).
// Returns the item that should occupy the row (the same object for route blocks).
export function replaceAction(item, kind, snippetBodies = {}, model = { items: [item] }) {
  const m = item.matcher === '*' ? null : item.matcher;
  const build = {
    proxy: () => newProxyRoute(null, ''),
    file_server: () => base('file_server', { browse: false, extra: [] }),
    redir: () => newRedirectRoute(null, '', 308),
    respond: () => newRespondRoute(null, '', 200),
  }[kind];
  if (!build) throw new Error(`unknown action: ${kind}`);
  const why = actionBlocked(model, kind, snippetBodies);
  if (why) throw new Error(why);
  if (item.type !== 'route') {
    if (kind === 'file_server') return newFilesRoute(m, '/srv');
    const n = build();
    n.matcher = m;
    n.comment = item.comment ?? null;
    return n;
  }
  const { action } = routeAction(item);
  const fresh = build();
  // The old action may carry its own matcher inside the block; keep that restriction.
  if (action && action.matcher) fresh.matcher = action.matcher;
  let items = item.items;
  if (kind !== 'file_server') items = items.filter((it) => it.type !== 'root' && it.type !== 'try_files');
  const at = action ? items.indexOf(action) : -1;
  if (at >= 0) items = [...items.slice(0, at), fresh, ...items.slice(at + 1)];
  else items = [...items, fresh];
  if (kind === 'file_server' && !items.some((it) => it.type === 'root')) {
    items.splice(items.indexOf(fresh), 0, base('root', { matcher: '*', path: '/srv' }));
  }
  item.items = items;
  return item;
}

// ---- insertion / removal ----

function lastIndex(items, pred) {
  for (let i = items.length - 1; i >= 0; i--) if (pred(items[i])) return i;
  return -1;
}

function afterLeadingBlanks(items) {
  let i = 0;
  while (i < items.length && items[i].type === 'blank') i++;
  return i;
}

function afterImports(items) {
  const li = lastIndex(items, (it) => it.type === 'import');
  return li >= 0 ? li + 1 : afterLeadingBlanks(items);
}

// Returns the index the item was inserted at.
export function insertAt(model, item, slot) {
  const items = model.items;
  let at;
  if (slot === 'imports') {
    at = afterImports(items);
  } else if (slot === 'options') {
    at = afterImports(items);
    while (at < items.length && OPTION_TYPES.includes(items[at].type) && unconditional(items[at])) at++;
  } else if (slot === 'routes') {
    const li = lastIndex(items, (it) => it.type !== 'blank' && it.type !== 'comment');
    const last = items[li];
    at = last && last.type === 'route' && last.form === 'handle' && isCatchAll(last) ? li : items.length;
  } else if (slot === 'end') {
    at = items.length;
  } else {
    throw new Error(`unknown slot: ${slot}`);
  }
  items.splice(at, 0, item);
  return at;
}

function firstRouteIndex(model) {
  const i = model.items.findIndex(isRoute);
  return i < 0 ? model.items.length : i;
}

function removeWhere(model, pred) {
  const before = model.items.length;
  model.items = model.items.filter((it) => !pred(it));
  return model.items.length !== before;
}

// ---- composites ----

// Whether `name` (an @matcher) is used anywhere besides its own definition `def`: in any item
// at any depth (structured fields or custom lines) or in a snippet body.
function matcherReferenced(model, name, def, snippetBodies = {}) {
  const re = new RegExp(`${name.replace(/[^A-Za-z0-9@]/g, '\\$&')}(?![A-Za-z0-9_-])`);
  return re.test(JSON.stringify(model.items.filter((it) => it !== def))) ||
    Object.values(snippetBodies || {}).some((t) => re.test(t));
}

// A matcher name (`@base`, `@base2`, ...) not defined or referenced anywhere in the site or in
// the given snippet bodies (imports can define matchers too).
export function freeMatcherName(model, want, snippetBodies = {}) {
  const text = JSON.stringify(model.items) + '\n' + Object.values(snippetBodies || {}).join('\n');
  const used = new Set(text.match(/@[A-Za-z0-9_-]+/g) || []);
  if (!used.has(want)) return want;
  for (let n = 2; ; n++) if (!used.has(`${want}${n}`)) return `${want}${n}`;
}

// The recognized www -> apex redirect: { r, m, apex }, or null.
function findWwwRedirect(model) {
  for (const r of model.items) {
    if (r.type !== 'redir' || !r.matcher || !r.matcher.startsWith('@')) continue;
    const m = model.items.find((x) => x.type === 'matcher' && x.name === r.matcher);
    if (!m || lc(m.def[0]) !== 'host' || m.def.length !== 2) continue;
    const www = lc(m.def[1]);
    const apex = www.startsWith('www.') ? www.slice(4) : null;
    // Exactly what setWwwRedirect emits: http(s)://<apex>{uri} with code 308 (only).
    if (apex && (r.to === `https://${apex}{uri}` || r.to === `http://${apex}{uri}`) && String(r.code) === '308') {
      return { r, m, apex };
    }
  }
  return null;
}

// Returns the apex host string when a www -> apex redirect exists, else null.
export function getWwwRedirect(model) {
  return findWwwRedirect(model)?.apex ?? null;
}

// Removes only the recognized redirect, and its matcher when nothing else uses it.
export function setWwwRedirect(model, on, apex, snippetBodies = {}) {
  const cur = findWwwRedirect(model);
  if (cur) {
    removeWhere(model, (it) => it === cur.r);
    if (!matcherReferenced(model, cur.m.name, cur.m, snippetBodies)) removeWhere(model, (it) => it === cur.m);
  }
  if (!on) return model;
  const host = lc(apex);
  const at = firstRouteIndex(model);
  const name = freeMatcherName(model, '@www', snippetBodies);
  model.items.splice(at, 0,
    base('matcher', { name, def: ['host', `www.${host}`] }),
    base('redir', { matcher: name, to: `${siteScheme(model)}://${host}{uri}`, code: '308' }));
  return model;
}

// The scheme the site is served on: http when HTTPS is off, else https.
const siteScheme = (model) => (httpsMode(model) === 'off' ? 'http' : 'https');

// Point an existing generated www redirect at the site's current scheme.
function syncWwwScheme(model) {
  const cur = findWwwRedirect(model);
  const to = cur && `${siteScheme(model)}://${cur.apex}{uri}`;
  if (cur && cur.r.to !== to) { cur.r.to = to; touch(cur.r); }
}

function ipAllowParts(model) {
  const m = model.items.find((x) => x.type === 'matcher' && x.def[0] === 'not' && x.def[1] === 'remote_ip');
  if (!m) return null;
  const r = model.items.find((x) => x.type === 'respond' && x.matcher === m.name && x.status === 403);
  return r ? { m, r } : null;
}

// Whether a site item (or, with inSnippet, a directive {name} from an imported snippet) is
// sure not to answer a request before the allowlist's `respond @denied 403` (`own`).
// Caddy's ordering (caddyconfig/httpcaddyfile/directives.go): directives are sorted by its
// directive order, where redir, handle and route come before respond, and reverse_proxy and
// file_server after it. Within respond, matched routes come before unmatched ones but
// otherwise keep their written order, so only an unmatched (catch-all) respond is sure to
// run after ours. Snippets are pasted wherever they are imported, so inside them only
// directives that never answer a request are safe (imports are followed separately).
const IP_SAFE_TYPES = new Set(['import', 'matcher', 'header', 'encode', 'log', 'basic_auth', 'tls', 'proxy',
  'file_server', 'root', 'try_files', 'comment', 'blank']);
const IP_SAFE_SNIPPET_DIRECTIVES = new Set(['header', 'encode', 'log', 'tls', 'import']);
function ipAllowSafe(it, own, inSnippet = false) {
  if (inSnippet) return it.name.startsWith('@') || IP_SAFE_SNIPPET_DIRECTIVES.has(it.name);
  if (it.type === 'respond') return it === own || unconditional(it);
  return IP_SAFE_TYPES.has(it.type);
}

// Top-level directive lines of a snippet body: [{name, args}] for each line at brace depth
// 0 (comments and nested block contents skipped).
function topDirectives(text) {
  const out = [];
  let depth = 0;
  let cur = null;
  for (const line of text.split('\n')) {
    const code = line.replace(/"(?:[^"\\]|\\.)*"|`[^`]*`/g, '""').replace(/(^|\s)#.*$/, '');
    const words = code.trim().split(/\s+/).filter(Boolean);
    if (depth === 0 && words.length) { cur = { name: words[0], args: words.slice(1), text: '' }; out.push(cur); }
    if (cur) cur.text += code + '\n';
    for (const c of code) {
      if (c === '{') depth++;
      else if (c === '}') depth = Math.max(0, depth - 1);
    }
  }
  return out;
}

// Whether any directive-position token of a snippet (a line's first word, or the word after a
// `{` that opens a block, at any depth) contains `{`, i.e. a placeholder such as {args[0]}
// that import substitutes before parsing. Comments and quoted strings are skipped.
function placeholderDirective(text) {
  for (const line of text.split('\n')) {
    const code = line.replace(/"(?:[^"\\]|\\.)*"|`[^`]*`/g, '""').replace(/(^|\s)#.*$/, '');
    const words = code.trim().split(/\s+/).filter(Boolean);
    for (let i = 0; i < words.length; i++) {
      const pos = i === 0 || words[i - 1] === '{';
      if (pos && words[i] !== '{' && words[i] !== '}' && words[i].includes('{')) return true;
    }
  }
  return false;
}

// Follows the `import` items of model.items through snippetBodies ({name: text}),
// recursively. Calls predicate({name, args}, snippet) for every other top-level directive of
// each imported snippet and returns its first non-null result. An import that can't be
// resolved (unknown snippet, placeholders, empty import, cycle) returns a reason instead, so
// callers treat it as blocking. Returns null when nothing matched.
export function importsResolve(model, snippetBodies, predicate) {
  const bodies = snippetBodies || {};
  const walk = (name, args, seen) => {
    if ([name, ...args].some((a) => a.includes('{'))) return `The import "${name}" uses placeholders, so what it adds can't be checked.`;
    if (!Object.prototype.hasOwnProperty.call(bodies, name)) return `The import "${name}" isn't a known snippet, so what it adds can't be checked.`;
    if (seen.has(name)) return `The snippet "${name}" imports itself.`;
    const chain = new Set(seen).add(name);
    if (placeholderDirective(bodies[name])) {
      return `The snippet "${name}" uses placeholders as directive names, so what it adds can't be checked.`;
    }
    for (const d of topDirectives(bodies[name])) {
      const why = d.name !== 'import' ? predicate(d, name)
        : d.args.length ? walk(d.args[0], d.args.slice(1), chain) : `The snippet "${name}" has an empty import.`;
      if (why) return why;
    }
    return null;
  };
  for (const it of model.items) {
    if (it.type !== 'import') continue;
    const why = walk(it.name || '', it.args || [], new Set());
    if (why) return why;
  }
  return null;
}

// What a site inherits through its top-level imports (resolved recursively through
// snippetBodies): {auth, tls, encode, log, header, answers} each the first snippet name that
// sets it (answers = redir/respond), or null; unresolved is the reason an import couldn't be
// followed (unknown, placeholder, cycle, ...), in which case anything may be inherited.
const INHERIT_KEYS = { basic_auth: 'auth', basicauth: 'auth', forward_auth: 'auth', tls: 'tls', encode: 'encode',
  log: 'log', header: 'header', redir: 'answers', respond: 'answers' };
export function inheritedDirectives(model, snippetBodies = {}) {
  const out = { auth: null, tls: null, encode: null, log: null, header: null, answers: null, unresolved: null };
  out.unresolved = importsResolve({ items: (model?.items || []).filter((it) => it.type === 'import') }, snippetBodies, (d, snip) => {
    const k = INHERIT_KEYS[d.name];
    if (k && !out[k]) out[k] = snip;
    return null;
  });
  return out;
}

// Whether any item, at any depth, is a redirect or fixed response (structured, or a
// redir/respond line in custom text), other than the given exceptions.
function hasAnswer(items, except) {
  for (const it of items || []) {
    if (except.includes(it)) continue;
    if (it.type === 'redir' || it.type === 'respond') return true;
    if (Array.isArray(it.items) && hasAnswer(it.items, except)) return true;
    for (const l of [...(it.lines || []), ...(it.extra || [])]) {
      if (/^\s*(redir|respond)(\s|$)/.test(l.replace(/(^|\s)#.*$/, ''))) return true;
    }
  }
  return false;
}

// Why Basic auth can't be enabled/edited here, or null. Caddy runs redir/respond before
// basic_auth, so existing redirects/fixed responses would skip the login (the generated
// www redirect and the allowlist's deny response are exceptions: neither serves content).
// Inherited or unverifiable auth would be duplicated, and two auth handlers each demand
// their own users.
//
// authGate returns {why, locked}: locked means the whole card is read-only (auth set or
// possibly set elsewhere); otherwise why only blocks turning auth on. orderOverrides
// (site-form `order_overrides`) means a global `order` may move handlers ahead of auth.
export function authGate(model, snippetBodies = {}, orderOverrides = false) {
  const items = model?.items || [];
  const inh = inheritedDirectives(model, snippetBodies);
  const lock = (why) => ({ why, locked: true });
  if (inh.auth) return lock(`Set by snippet "${inh.auth}". Edit that snippet to change it.`);
  if (inh.unresolved) return lock(`${inh.unresolved} Basic auth can't be edited here because the snippet can't be verified.`);
  if (siteHasAuth(items, topOf(model, 'basic_auth'))) {
    return lock('This site already has authentication in custom text or a route (basic_auth or forward_auth). Edit it there or in the Caddyfile; a second login here would lock users out.');
  }
  const nested = importsResolve({ items: allImports(items) }, snippetBodies,
    (d, snip) => (AUTH_WORD.test(d.text) ? `The snippet "${snip}" adds authentication.` : null));
  if (nested) return lock(`${nested} Basic auth can't be edited here; edit the Caddyfile.`);
  if (orderOverrides) {
    return { why: 'The Caddyfile\'s global options change the directive order (order ...), so Basic auth may not run first. Edit the Caddyfile directly.', locked: false };
  }
  const except = [findWwwRedirect(model)?.r, ipAllowParts(model)?.r].filter(Boolean);
  if (inh.answers || hasAnswer(items, except)) {
    return { why: 'This site has a redirect or fixed response, which Caddy runs before Basic auth, so they would skip the login. Remove them first or edit the Caddyfile.', locked: false };
  }
  return { why: null, locked: false };
}

export function authBlocked(model, snippetBodies = {}, orderOverrides = false) {
  return authGate(model, snippetBodies, orderOverrides).why;
}

// Why the HTTPS mode can't be changed here (inherited or unverifiable tls), or null.
export function httpsBlocked(model, snippetBodies = {}) {
  const inh = inheritedDirectives(model, snippetBodies);
  if (inh.tls) return `Set by snippet "${inh.tls}". Edit that snippet to change HTTPS.`;
  if (inh.unresolved) return `${inh.unresolved} HTTPS can't be changed here because the snippet can't be verified.`;
  return null;
}

// Why a top-level `respond @denied 403` might not protect this site, or null.
// snippetBodies: site-form `snippet_bodies` ({name: text}).
// orderOverrides: site-form `order_overrides` (the global options set an `order`), which
// can move any directive ahead of respond, so the allowlist can't be trusted then.
export function ipAllowBlocked(model, snippetBodies = {}, orderOverrides = false) {
  if (orderOverrides) {
    return 'The Caddyfile\'s global options change the directive order (order ...), so this rule may not run first. Edit the Caddyfile directly.';
  }
  const own = ipAllowParts(model)?.r;
  const snippetCheck = (d, snip) => (ipAllowSafe(d, own, true) ? null
    : `The imported snippet "${snip}" contains "${d.name}", which Caddy may run before this rule.`);
  for (const it of model.items) {
    if (it.type === 'import') {
      const why = importsResolve({ items: [it] }, snippetBodies, snippetCheck);
      if (why) return `${why} Edit the Caddyfile directly.`;
    } else if (it.type === 'route') {
      return 'Caddy runs handle and route blocks before this rule, so it would not protect them. Use it on sites without handle/route blocks, or edit the Caddyfile directly.';
    } else if (it.type === 'redir') {
      return 'Caddy runs redirects before this rule, so blocked clients would still be redirected. Edit the Caddyfile directly.';
    } else if (it.type === 'respond' && !ipAllowSafe(it, own)) {
      return 'The site has a fixed response with a matcher, which Caddy may run before this rule. Edit the Caddyfile directly.';
    } else if (!ipAllowSafe(it, own)) {
      const w = it.type === 'other' ? topDirectives((it.lines || []).join('\n'))[0]?.name : it.type;
      return `The site has a custom directive${w ? ` ("${w}")` : ''} that Caddy may run before this rule. Edit the Caddyfile directly.`;
    }
  }
  return null;
}

// Returns the allowed CIDR list, or null when no allowlist exists.
export function getIpAllow(model) {
  const p = ipAllowParts(model);
  return p ? p.m.def.slice(2) : null;
}

export function setIpAllow(model, cidrs, snippetBodies = {}) {
  const p = ipAllowParts(model);
  if (!cidrs || cidrs.length === 0) {
    if (p) {
      removeWhere(model, (it) => it === p.r);
      if (!matcherReferenced(model, p.m.name, p.m, snippetBodies)) removeWhere(model, (it) => it === p.m);
    }
    return model;
  }
  if (p) {
    p.m.def = ['not', 'remote_ip', ...cidrs];
    touch(p.m);
    return model;
  }
  const at = firstRouteIndex(model);
  const name = freeMatcherName(model, '@denied', snippetBodies);
  model.items.splice(at, 0,
    base('matcher', { name, def: ['not', 'remote_ip', ...cidrs] }),
    base('respond', { matcher: name, body: null, status: 403, extra: [] }));
  return model;
}

// No matcher and `*` both apply to every request.
export const unconditional = (it) => !it.matcher || it.matcher === '*';

const secHeaderItems = (model) => model.items.filter((it) => it.type === 'header' && unconditional(it));
const PRESET = new Map(SECURITY_HEADERS.map(([n, v]) => [lc(n), unquote(v)]));

// A `set` entry whose name is a preset header (any value).
const presetNamed = (e) => e.op === 'set' && PRESET.has(lc(e.name));
// A `set` entry exactly matching the preset (name and value).
export const isPresetEntry = (e) => presetNamed(e) && unquote(e.value) === PRESET.get(lc(e.name));

export function getSecurityHeaders(model) {
  const have = new Set();
  for (const h of secHeaderItems(model)) for (const e of h.entries) if (isPresetEntry(e)) have.add(lc(e.name));
  return have.size === PRESET.size;
}

// On: every preset header is set to the preset value (existing entries with another value
// are updated in place; missing ones are added). Off: removes only entries that exactly
// match the preset, so headers with custom values stay.
export function setSecurityHeaders(model, on) {
  const items = secHeaderItems(model);
  if (on) {
    const have = new Set();
    for (const h of items) {
      for (const e of h.entries) {
        if (!presetNamed(e)) continue;
        have.add(lc(e.name));
        if (!isPresetEntry(e)) {
          e.value = SECURITY_HEADERS.find(([n]) => lc(n) === lc(e.name))[1];
          touch(h);
        }
      }
    }
    const missing = SECURITY_HEADERS.filter(([n]) => !have.has(lc(n)))
      .map(([name, value]) => ({ op: 'set', name, value }));
    if (!missing.length) return model;
    if (items.length) {
      items[0].entries.push(...missing);
      touch(items[0]);
    } else {
      insertAt(model, base('header', { entries: missing }), 'options');
    }
    return model;
  }
  for (const h of items) {
    const kept = h.entries.filter((e) => !isPresetEntry(e));
    if (kept.length !== h.entries.length) {
      h.entries = kept;
      touch(h);
    }
  }
  removeWhere(model, (it) => it.type === 'header' && unconditional(it) && it.entries.length === 0);
  return model;
}

// Change a header entry's operation, initializing the fields the new one needs.
export function setHeaderOp(e, op) {
  e.op = op;
  if (op === 'defer') { e.name = null; e.value = null; return e; }
  e.name = e.name ?? '';
  e.value = op === 'del' ? null : (e.value ?? '');
  return e;
}

const topOf = (model, type) => model.items.find((it) => it.type === type && unconditional(it));

export function getEncode(model) {
  const e = topOf(model, 'encode');
  return e ? e.args : null;
}

export function setEncode(model, on) {
  const e = topOf(model, 'encode');
  if (on && !e) insertAt(model, base('encode', { args: ['zstd', 'gzip'] }), 'options');
  else if (!on && e) removeWhere(model, (it) => it === e);
  return model;
}

export function getBasicAuth(model) {
  const b = topOf(model, 'basic_auth');
  return b ? b.users : null;
}

export function setBasicAuth(model, users) {
  const b = topOf(model, 'basic_auth');
  if (!users || users.length === 0) {
    if (b) removeWhere(model, (it) => it === b);
    return model;
  }
  if (b) {
    b.users = users.map((u) => ({ name: u.name, hash: u.hash }));
    touch(b);
  } else {
    insertAt(model, base('basic_auth', {
      directive: 'basic_auth', realm: null, users: users.map((u) => ({ name: u.name, hash: u.hash })),
    }), 'options');
  }
  return model;
}

export function getLog(model) {
  return !!topOf(model, 'log');
}

export function setLog(model, on) {
  const l = topOf(model, 'log');
  if (on && !l) insertAt(model, base('log', { args: [], body: [] }), 'options');
  else if (!on && l) removeWhere(model, (it) => it === l);
  return model;
}

// ---- HTTPS ----

// A custom (`other`) item with a tls directive among any of its top-level directives.
export const customTlsText = (it) => it.type === 'other' && topDirectives((it.lines || []).join('\n')).some((d) => d.name === 'tls');
const isTls = (it) => it.type === 'tls' || customTlsText(it);
const isInternalTls = (it) => it.type === 'tls' && it.args.length === 1 && it.args[0] === 'internal' && !it.body.length;

// An address Caddy serves without TLS: http://, or an explicit port 80.
const plainHttp = (a) => a.startsWith('http://') || (!/^https:\/\//i.test(a) && /^[^/]*:80(\/|$)/.test(a.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')));

// "auto" | "internal" | "off" | "custom"; null for nested sites.
export function httpsMode(model) {
  if (model.kind === 'nested' || !model.header) return null;
  const tls = model.items.find(isTls);
  if (tls && !isInternalTls(tls)) return 'custom';
  if (model.header.addresses.some(plainHttp)) return 'off';
  return tls ? 'internal' : 'auto';
}

// Custom TLS is edited as text in Advanced; the radios don't apply to it.
export function setHttpsMode(model, mode) {
  if (model.kind === 'nested' || !model.header || httpsMode(model) === 'custom') return model;
  const addrs = model.header.addresses;
  if (mode === 'off') {
    model.header.addresses = addrs.map((a) => (a.startsWith('http://') ? a : 'http://' + a.replace(/^https:\/\//, '')));
  } else {
    // Port 80 also turns TLS off, so drop it with the scheme.
    model.header.addresses = addrs.map((a) => (plainHttp(a) ? a.replace(/^http:\/\//, '').replace(/^([^/]*):80(?=\/|$)/, '$1') : a));
  }
  touchHeader(model);
  if (mode === 'auto' || mode === 'off') {
    removeWhere(model, isInternalTls);
  } else if (mode === 'internal' && !model.items.some(isTls)) {
    insertAt(model, base('tls', { args: ['internal'], body: [] }), 'options');
  }
  syncWwwScheme(model);
  return model;
}

// ---- hosts ----

function normalizeHost(addr) {
  let h = addr.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '').replace(/\/.*$/, '');
  if (!h.startsWith('[')) h = h.replace(/:\d+$/, '');
  return h.toLowerCase();
}

export function hostsOf(model) {
  const src = model.kind === 'nested' ? (model.matcher ? model.matcher.hosts : []) : model.header.addresses;
  return src.map(normalizeHost);
}

export function setHosts(model, hosts) {
  const uniq = [...new Set(hosts.map((h) => h.trim()).filter(Boolean))];
  if (model.kind === 'nested') {
    if (model.matcher) model.matcher.hosts = uniq;
  } else {
    const old = model.header.addresses;
    const allHttp = old.length > 0 && old.every(plainHttp); // same classification as httpsMode
    model.header.addresses = [...new Set(uniq.map((h) => {
      if (old.includes(h) || /^[a-z][a-z0-9+.-]*:\/\//i.test(h)) return h; // as written / explicit scheme
      // Inherit the old address's scheme/port/path only when the input is a bare host.
      const keep = normalizeHost(h) === h.toLowerCase() && old.find((a) => normalizeHost(a) === normalizeHost(h));
      return keep || (allHttp ? 'http://' + h : h);
    }))];
  }
  return touchHeader(model);
}

// ---- advanced ----

export function otherItems(model) {
  const out = [];
  model.items.forEach((item, index) => {
    if (item.type === 'other') out.push({ index, item, reason: isTls(item) ? 'custom tls' : 'other' });
    else if (item.type === 'tls' && !isInternalTls(item)) out.push({ index, item, reason: 'custom tls' });
    else if (item.type === 'log' && item.body.length) out.push({ index, item, reason: 'log body' });
    else if (item.type === 'matcher' && item.def.length === 0) out.push({ index, item, reason: 'block matcher' });
  });
  return out;
}

// Full directive text of a structured tls item (its raw lines, or a synthesis).
export function tlsText(item) {
  if (item.raw != null) return item.raw;
  const head = ['tls', ...item.args].join(' ');
  return item.body.length ? [`${head} {`, ...item.body, '}'].join('\n') : head;
}

// Set the first upstream from the picker input. An empty input keeps an empty first slot
// (Save is blocked until it is filled) so typing never overwrites the other upstreams.
export function setFirstUpstream(upstreams, dial, https) {
  const rest = upstreams.slice(1);
  if (!dial && !rest.length) return [];
  return [dial ? (https ? 'https://' : '') + dial : '', ...rest];
}

// A proxy with no upstream, or an empty upstream slot.
export const proxyBlockUpstream = (p) => p.extra.some((l) => /^\s*(to|dynamic)\s/.test(l));
export const proxyMissingUpstream = (p) => (!p.upstreams.length && !proxyBlockUpstream(p)) || p.upstreams.some((u) => !u.trim());

// An upstream without its http(s):// scheme (any case, as pasted).
export const bareUpstream = (u) => (u || '').replace(/^https?:\/\//i, '');

// Proxies whose `transport` is kept verbatim in `extra`: the Skip TLS verification toggle
// would add a second transport, so it can't be used there.
export function proxyHasTransport(proxy) {
  return proxy.extra.some((l) => /^\s*transport(\s|$)/.test(l));
}

// Whether the proxy talks HTTPS to its upstreams: an https:// upstream, the structured
// Skip-verification transport (which enables TLS), or a custom transport with tls settings.
export function proxyUsesHttps(p) {
  return p.upstreams.some((u) => /^https:\/\//i.test(u)) || !!p.tls_insecure ||
    (proxyHasTransport(p) && p.extra.some((l) => /(^|\s)tls(_\w+)?(\s|$)/.test(l)));
}

// Turn upstream HTTPS on/off for every upstream (Caddy needs one scheme for all); off also
// drops Skip TLS verification, which would keep TLS on. Custom transports are left alone
// (the UI disables the control).
export function setProxyHttps(p, on) {
  if (proxyHasTransport(p) || !bareUpstream(p.upstreams[0])) return p;
  p.upstreams = p.upstreams.map((u) => (u.trim() ? (on ? 'https://' : '') + bareUpstream(u) : u));
  if (!on) p.tls_insecure = false;
  return p;
}

// Set the first upstream from typed/pasted input. A pasted scheme sets the protocol for the
// whole proxy through setProxyHttps (all upstreams, and skip-verify cleared when off).
export function pasteUpstream(p, v, currentHttps) {
  const s = (v || '').trim().match(/^(https?):\/\//i);
  const https = s ? s[1].toLowerCase() === 'https' : currentHttps;
  p.upstreams = setFirstUpstream(p.upstreams, bareUpstream((v || '').trim()), https);
  if (s) setProxyHttps(p, https);
  return p;
}

// A file_server whose own block sets `root`, which overrides the companion root directive.
export const fileServerOwnRoot = (fs) => (fs?.extra || []).some((l) => /^\s*root(\s|$)/.test(l));

// Generation guard for async loads: next(fn) wraps fn so it only runs while no newer next()
// or cancel() has happened, so an older response can't overwrite a newer one.
export function latestOnly() {
  let gen = 0;
  return {
    next(fn) { const g = ++gen; return (...a) => (g === gen ? fn(...a) : undefined); },
    cancel() { gen++; },
  };
}
