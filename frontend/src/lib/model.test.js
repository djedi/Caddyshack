import test from 'node:test';
import assert from 'node:assert/strict';
import * as M from './model.js';

const mk = (items = [], addresses = ['x.com']) => ({
  kind: 'site', leading: [], header: { raw: 'x.com {', addresses, comment: null },
  matcher: null, style: { indent: '  ', base: '' }, items,
});
const imp = (name) => ({ type: 'import', raw: `  import ${name}`, comment: null, matcher: null, name, args: [] });
const blank = () => ({ type: 'blank', raw: '', comment: null, matcher: null });

test('effectiveOrder: rank, path length, file order', () => {
  const m = mk([
    M.newProxyRoute(null, 'a:1'),
    M.newRedirectRoute('/old', '/new', 301),
    M.newProxyRoute('/api/v1/*', 'b:1'),
    M.newProxyRoute('/api/*', 'c:1'),
  ]);
  assert.deepEqual(M.effectiveOrder(m).map((r) => r.index), [1, 2, 3, 0]);
  assert.deepEqual(M.routes(m).map((r) => r.index), [0, 1, 2, 3]);
});

test('shadowed: catch-all not last', () => {
  const m = mk([M.newFilesRoute(null, '/srv'), M.newProxyRoute(null, 'a:1')]);
  // route(handle) ranks before proxy, so the catch-all handle shadows the proxy
  assert.deepEqual(M.shadowed(m), [0]);
  const ok = mk([M.newProxyRoute('/x/*', 'a:1'), M.newProxyRoute(null, 'b:1')]);
  assert.deepEqual(M.shadowed(ok), []);
});

test('insertAt slots', () => {
  const m = mk([blank(), imp('a'), imp('b'), M.newProxyRoute('/x', 'p:1'), M.newProxyRoute(null, 'q:1')]);
  m.items[4] = { ...M.newProxyRoute(null, 'q:1') };
  const catchAll = { type: 'route', form: 'handle', matcher: null, items: [], raw: null, comment: null };
  m.items.push(catchAll);
  assert.equal(M.insertAt(m, imp('c'), 'imports'), 3);
  assert.equal(M.insertAt(m, M.newRedirectRoute('/r', '/s'), 'routes'), m.items.length - 2);
  assert.equal(m.items.at(-1), catchAll);
  const e = mk([]);
  assert.equal(M.insertAt(e, imp('z'), 'imports'), 0);
  assert.equal(M.insertAt(e, { type: 'encode', args: [], matcher: null }, 'options'), 1);
  M.insertAt(e, blank(), 'end');
  assert.equal(e.items.at(-1).type, 'blank');
});

test('route builders and routeAction', () => {
  const f = M.newFilesRoute('/s/*', '/srv');
  assert.equal(f.raw, null);
  const a = M.routeAction(f);
  assert.equal(a.kind, 'file_server');
  assert.deepEqual(a.companions.map((c) => c.type), ['root']);
  assert.equal(M.routeAction(M.newProxyRoute(null, 'a:1')).kind, 'proxy');
  assert.equal(M.routeAction(M.newProxyRoute('/x', 'a:1')).kind, 'proxy');
});

test('www redirect round trip', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  assert.equal(M.getWwwRedirect(m), null);
  M.setWwwRedirect(m, true, 'x.com');
  assert.equal(M.getWwwRedirect(m), 'x.com');
  assert.deepEqual(m.items[0].def, ['host', 'www.x.com']);
  assert.equal(m.items[1].to, 'https://x.com{uri}');
  assert.equal(m.items[1].code, '308');
  M.setWwwRedirect(m, false);
  assert.equal(M.getWwwRedirect(m), null);
  assert.equal(m.items.length, 1);
});

test('ip allow round trip', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  M.setIpAllow(m, ['10.0.0.0/8', '192.168.0.0/16']);
  assert.deepEqual(M.getIpAllow(m), ['10.0.0.0/8', '192.168.0.0/16']);
  M.setIpAllow(m, ['1.2.3.4']);
  assert.deepEqual(M.getIpAllow(m), ['1.2.3.4']);
  assert.equal(m.items.length, 3);
  M.setIpAllow(m, null);
  assert.equal(M.getIpAllow(m), null);
  assert.equal(m.items.length, 1);
});

test('security headers round trip, existing header preserved', () => {
  const m = mk([imp('a'), M.newProxyRoute(null, 'a:1')]);
  assert.equal(M.getSecurityHeaders(m), false);
  M.setSecurityHeaders(m, true);
  assert.equal(M.getSecurityHeaders(m), true);
  assert.equal(m.items[1].type, 'header');
  M.setSecurityHeaders(m, false);
  assert.equal(m.items.length, 2);
  const m2 = mk([{ type: 'header', raw: 'x', comment: null, matcher: null,
    entries: [{ op: 'del', name: 'Server', value: null }] }]);
  M.setSecurityHeaders(m2, true);
  assert.equal(m2.items.length, 1);
  assert.equal(m2.items[0].raw, null);
  M.setSecurityHeaders(m2, false);
  assert.deepEqual(m2.items[0].entries, [{ op: 'del', name: 'Server', value: null }]);
});

test('encode, basic auth, log round trip', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  M.setEncode(m, true);
  assert.deepEqual(M.getEncode(m), ['zstd', 'gzip']);
  M.setEncode(m, false);
  assert.equal(M.getEncode(m), null);
  M.setBasicAuth(m, [{ name: 'u', hash: '$2a$14$x' }]);
  assert.deepEqual(M.getBasicAuth(m), [{ name: 'u', hash: '$2a$14$x' }]);
  M.setBasicAuth(m, null);
  assert.equal(M.getBasicAuth(m), null);
  M.setLog(m, true);
  assert.equal(M.getLog(m), true);
  M.setLog(m, false);
  assert.equal(M.getLog(m), false);
});

test('https mode', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')], ['x.com', 'https://y.com:443']);
  assert.equal(M.httpsMode(m), 'auto');
  M.setHttpsMode(m, 'off');
  assert.equal(M.httpsMode(m), 'off');
  assert.deepEqual(m.header.addresses, ['http://x.com', 'http://y.com:443']);
  assert.equal(m.header.raw, null);
  M.setHttpsMode(m, 'internal');
  assert.equal(M.httpsMode(m), 'internal');
  assert.deepEqual(m.header.addresses, ['x.com', 'y.com:443']);
  M.setHttpsMode(m, 'auto');
  assert.equal(M.httpsMode(m), 'auto');
  assert.equal(m.items.some((i) => i.type === 'tls'), false);
  m.items.push({ type: 'tls', args: ['x.pem'], body: [], raw: null });
  assert.equal(M.httpsMode(m), 'custom');
  assert.equal(M.otherItems(m).length, 1);
});

test('hosts', () => {
  const m = mk([], ['https://bar.ex.com:443', 'www.x.com']);
  assert.deepEqual(M.hostsOf(m), ['bar.ex.com', 'www.x.com']);
  M.setHosts(m, ['bar.ex.com', 'new.com']);
  assert.deepEqual(m.header.addresses, ['https://bar.ex.com:443', 'new.com']);
  const n = { ...mk([]), kind: 'nested', header: null,
    matcher: { raw: '@a host a.x.com', name: '@a', hosts: ['a.x.com'], comment: null } };
  M.setHosts(n, ['b.x.com']);
  assert.deepEqual(M.hostsOf(n), ['b.x.com']);
  assert.equal(n.matcher.raw, null);
});

test('touchHeader leaves the empty nested header alone', async () => {
  const { touchHeader } = await import('./model.js');
  const m = { kind: 'nested', header: { raw: 'x', addresses: [] }, matcher: { raw: 'y', hosts: [] }, items: [] };
  touchHeader(m);
  assert.equal(m.header.raw, 'x');
  assert.equal(m.matcher.raw, null);
});

// ---- review round 1 ----

const hnd = (matcher, form = 'handle') => ({
  type: 'route', form, matcher, raw: null, comment: null, items: [M.newRespondRoute(null, 'x', 200)],
});
const mat = (name, ...def) => ({ type: 'matcher', raw: null, comment: null, matcher: null, name, def });

test('effectiveOrder follows Caddy sorting (verified with caddy adapt, v2.11)', () => {
  // Same block as the caddy:2 adapt run: reverse_proxy, handle, handle @api(path), handle @hosty,
  // handle_path /p/*, handle /foo*, handle /foo, handle /foo/*, route /r, respond @denied, redir.
  const m = mk([
    M.newProxyRoute(null, 'app:1'), // 0
    hnd(null), // 1
    mat('@api', 'path', '/api/*'), // 2
    hnd('@api'), // 3
    mat('@hosty', 'host', 'x.com'), // 4
    hnd('@hosty'), // 5
    hnd('/p/*', 'handle_path'), // 6
    hnd('/foo*'), // 7
    hnd('/foo'), // 8
    hnd('/foo/*'), // 9
    hnd('/r', 'route'), // 10
    M.newRespondRoute('@denied', null, 403), // 11
    M.newRedirectRoute('/old', '/new', 308), // 12
  ]);
  assert.deepEqual(M.effectiveOrder(m).map((r) => r.index), [12, 3, 5, 9, 8, 7, 6, 1, 10, 11, 0]);
});

test('catch-all handle sorts after a named handle and is not shadowed', () => {
  const m = mk([hnd(null), mat('@api', 'host', 'api.x.com'), hnd('@api')]);
  assert.deepEqual(M.effectiveOrder(m).map((r) => r.index), [2, 0]);
  assert.deepEqual(M.shadowed(m), []);
  // trailing wildcard: /foo is more specific than /foo*, /foo/* more than /foo*
  const w = mk([hnd('/foo*'), hnd('/foo'), hnd('/foo/*'), hnd('/foobar')]);
  assert.deepEqual(M.effectiveOrder(w).map((r) => r.item.matcher), ['/foobar', '/foo/*', '/foo', '/foo*']);
});

test('ipAllowBlocked: handle/route blocks run before respond', () => {
  assert.equal(M.ipAllowBlocked(mk([M.newProxyRoute(null, 'a:1')])), null);
  assert.match(M.ipAllowBlocked(mk([M.newRedirectRoute('/a', '/b'), M.newProxyRoute(null, 'a:1')])), /redirect/);
  assert.match(M.ipAllowBlocked(mk([M.newProxyRoute('/api/*', 'a:1')])), /handle/);
  const other = { type: 'other', raw: null, comment: null, matcher: null, lines: ['', '  route {', '  }'] };
  assert.ok(M.ipAllowBlocked(mk([other])));
});

test('replaceAction keeps wrapper and companions', () => {
  const auth = { type: 'basic_auth', raw: '  basic_auth {', comment: null, matcher: null, directive: 'basic_auth', realm: null, users: [] };
  const imp1 = imp('hdrs');
  const r = { type: 'route', form: 'handle_path', matcher: '/app/*', raw: '  handle_path /app/* {', comment: '# c', close: '  }',
    items: [auth, imp1, M.newProxyRoute(null, 'a:1')] };
  const n = M.replaceAction(r, 'file_server');
  assert.equal(n, r);
  assert.equal(r.form, 'handle_path');
  assert.equal(r.raw, '  handle_path /app/* {');
  assert.deepEqual(r.items.map((i) => i.type), ['basic_auth', 'import', 'root', 'file_server']);
  assert.equal(r.items[0], auth);
  // Any auth in the site refuses redir/respond (Caddy sorts redir before basic_auth).
  const site = mk([r]);
  assert.match(M.actionBlocked(site, 'redir'), /authentication/);
  assert.match(M.actionBlocked(site, 'respond'), /authentication/);
  assert.equal(M.actionBlocked(site, 'proxy'), null);
  assert.throws(() => M.replaceAction(r, 'redir', {}, site), /authentication/);
  r.items.shift();
  assert.match(M.actionBlocked(site, 'redir'), /hdrs/); // unknown import: may add auth
  M.replaceAction(r, 'redir', { hdrs: 'header X 1' }, site);
  assert.deepEqual(r.items.map((i) => i.type), ['import', 'redir']);
  assert.equal(M.routeAction(r).kind, 'redir');
  const fa = { type: 'other', raw: null, comment: null, matcher: null, lines: ['# c', 'forward_auth a:1 {', '}'] };
  assert.ok(M.actionBlocked(mk([{ ...M.newProxyRoute('/x/*', 'a:1'), items: [fa, M.newProxyRoute(null, 'a:1')] }]), 'respond'));
  const rt = { ...M.newProxyRoute('/x/*', 'a:1'), form: 'route' };
  rt.items = [auth, ...rt.items];
  assert.ok(M.actionBlocked(mk([rt]), 'redir'));
  // bare directives: matcher carried over; Files needs a handle
  const b = M.replaceAction(M.newProxyRoute(null, 'a:1'), 'respond');
  assert.equal(b.type, 'respond');
  const f = M.replaceAction(M.newRedirectRoute('/x', '/y'), 'file_server');
  assert.equal(f.type, 'route');
  assert.equal(f.matcher, '/x');
});

test('setHosts keeps explicit schemes without doubling them', () => {
  const m = mk([], ['http://a.com', 'http://b.com']);
  M.setHosts(m, ['http://b.com']);
  assert.deepEqual(m.header.addresses, ['http://b.com']);
  M.setHosts(m, ['http://b.com', 'c.com']);
  assert.deepEqual(m.header.addresses, ['http://b.com', 'http://c.com']);
  M.setHosts(m, ['B.com']); // bare host matches an existing address
  assert.deepEqual(m.header.addresses, ['http://b.com']);
});

test('custom tls disables HTTPS choices and is edited as directive text', () => {
  const tls = { type: 'tls', raw: '  tls cert.pem key.pem', comment: null, matcher: null, args: ['cert.pem', 'key.pem'], body: [] };
  const m = mk([tls]);
  assert.equal(M.httpsMode(m), 'custom');
  M.setHttpsMode(m, 'internal');
  M.setHttpsMode(m, 'off');
  assert.deepEqual(m.items, [tls]);
  assert.deepEqual(m.header.addresses, ['x.com']);
  assert.equal(M.tlsText(tls), '  tls cert.pem key.pem');
  assert.equal(M.tlsText({ ...tls, raw: null, body: ['\t\tprotocols tls1.3'] }), 'tls cert.pem key.pem {\n\t\tprotocols tls1.3\n}');
  // once edited it is kept verbatim as `other`, and still counts as custom tls
  m.items[0] = { type: 'other', raw: null, comment: null, matcher: null, lines: ['  tls a.pem b.pem'] };
  assert.equal(M.httpsMode(m), 'custom');
  assert.equal(M.otherItems(m)[0].reason, 'custom tls');
  // tls internal with a body is not the plain Local CA preset
  assert.equal(M.httpsMode(mk([{ ...tls, args: ['internal'], body: ['x'] }])), 'custom');
});

test('security headers compare values, not just names', () => {
  const h = { type: 'header', raw: 'x', comment: null, matcher: null,
    entries: [{ op: 'set', name: 'Strict-Transport-Security', value: '"max-age=0"' }] };
  const m = mk([h]);
  assert.equal(M.getSecurityHeaders(m), false);
  assert.equal(M.isPresetEntry(h.entries[0]), false);
  M.setSecurityHeaders(m, true);
  assert.equal(M.getSecurityHeaders(m), true);
  assert.equal(h.entries[0].value, '"max-age=31536000; includeSubDomains"');
  assert.equal(h.entries.length, 4);
  // off keeps a header whose value differs from the preset
  h.entries[1].value = '"custom"';
  M.setSecurityHeaders(m, false);
  assert.deepEqual(m.items[0].entries.map((e) => e.name), ['X-Content-Type-Options']);
});

test('setHeaderOp initializes fields', () => {
  const e = { op: 'defer', name: null, value: null };
  M.setHeaderOp(e, 'set');
  assert.deepEqual(e, { op: 'set', name: '', value: '' });
  M.setHeaderOp(e, 'del');
  assert.equal(e.value, null);
  M.setHeaderOp(e, 'defer');
  assert.deepEqual(e, { op: 'defer', name: null, value: null });
});

test('proxyHasTransport and the default route path', () => {
  const p = M.newProxyRoute(null, 'a:1');
  assert.equal(M.proxyHasTransport(p), false);
  p.extra = ['\t\ttransport http {', '\t\t\tversions 2', '\t\t}'];
  assert.equal(M.proxyHasTransport(p), true);
  assert.equal(M.DEFAULT_ROUTE_PATH, '/*');
  assert.equal(M.newProxyRoute(M.DEFAULT_ROUTE_PATH, '').matcher, '/*');
});

test('ipAllowBlocked: imports whose snippet has handle/route, or is unknown', () => {
  const imp = (name) => ({ type: 'import', raw: null, comment: null, matcher: null, name, args: [] });
  const m = mk([imp('serving'), M.newProxyRoute(null, 'a:1')]);
  assert.match(M.ipAllowBlocked(m, { serving: 'handle {\n\treverse_proxy x:1\n}' }), /serving/);
  assert.match(M.ipAllowBlocked(m, { serving: 'route {\n}' }), /serving/);
  assert.match(M.ipAllowBlocked(m, {}), /serving/);
  assert.equal(M.ipAllowBlocked(m, { serving: 'encode gzip\nheader X 1' }), null);
});

test('replaceAction keeps the inner action matcher', () => {
  const r = M.newProxyRoute('/app/*', 'b:80');
  r.items[0].matcher = '/app/private/*';
  M.replaceAction(r, 'file_server');
  assert.equal(r.items.find((i) => i.type === 'file_server').matcher, '/app/private/*');
  M.replaceAction(r, 'respond');
  assert.equal(r.items.find((i) => i.type === 'respond').matcher, '/app/private/*');
});

test('explicit * matcher counts as a global option', () => {
  const ba = { type: 'basic_auth', raw: 'x', comment: null, matcher: '*', directive: 'basic_auth', realm: 'private', users: [{ name: 'a', hash: 'h' }] };
  const enc = { type: 'encode', raw: 'x', comment: null, matcher: '*', args: ['gzip'] };
  const hdr = { type: 'header', raw: 'x', comment: null, matcher: '*', entries: [] };
  const m = mk([ba, enc, hdr]);
  assert.deepEqual(M.getBasicAuth(m), ba.users);
  M.setBasicAuth(m, [{ name: 'b', hash: 'h2' }]);
  assert.equal(m.items.filter((i) => i.type === 'basic_auth').length, 1);
  assert.deepEqual(M.getEncode(m), ['gzip']);
  M.setSecurityHeaders(m, true);
  assert.equal(m.items.filter((i) => i.type === 'header').length, 1);
  assert.equal(hdr.entries.length, 4);
});

test('generated matcher names avoid existing ones', () => {
  const m = mk([{ type: 'matcher', raw: 'x', comment: null, matcher: null, name: '@www', def: ['path', '/special'] }, M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(m, true, 'ex.com');
  assert.equal(M.getWwwRedirect(m), 'ex.com');
  assert.equal(m.items.filter((i) => i.type === 'matcher' && i.name === '@www').length, 1);
  assert.ok(m.items.some((i) => i.type === 'matcher' && i.name === '@www2'));
  M.setIpAllow(m, ['10.0.0.0/8'], { s: '@denied path /x' });
  assert.ok(m.items.some((i) => i.type === 'matcher' && i.name === '@denied2'));
  M.setIpAllow(m, ['10.0.0.0/8', '192.168.0.0/16']);
  assert.deepEqual(M.getIpAllow(m), ['10.0.0.0/8', '192.168.0.0/16']);
  M.setWwwRedirect(m, false);
  assert.ok(!m.items.some((i) => i.name === '@www2' || i.matcher === '@www2'));
  assert.ok(m.items.some((i) => i.name === '@www'));
});

test('bareUpstream strips schemes in any case', () => {
  assert.equal(M.bareUpstream('HTTPS://example.com:443'), 'example.com:443');
  assert.equal(M.bareUpstream('Http://a:1'), 'a:1');
});

test('round 3: allowlist only with known-safe items and snippets', () => {
  const i = (name, args = []) => ({ type: 'import', raw: null, comment: null, matcher: null, name, args });
  const m = mk([i('outer'), M.newProxyRoute(null, 'a:1')]);
  // indirect import of a serving handle
  assert.match(M.ipAllowBlocked(m, { outer: 'import inner', inner: 'handle {\n\treverse_proxy x:1\n}' }), /inner/);
  assert.equal(M.ipAllowBlocked(m, { outer: '# hi\nimport inner\n@m host a\nencode gzip {\n\tminimum_length 1\n}', inner: 'header X 1' }), null);
  assert.match(M.ipAllowBlocked(m, { outer: 'import inner' }), /inner/);
  assert.match(M.ipAllowBlocked(m, { outer: 'import outer' }), /imports itself/);
  assert.match(M.ipAllowBlocked(m, { outer: 'import a\n', a: 'import b', b: 'import a' }), /imports itself/);
  assert.match(M.ipAllowBlocked(m, { outer: 'import {args[0]}' }), /placeholders/);
  assert.match(M.ipAllowBlocked(mk([i('outer', ['{env.X}'])]), { outer: 'encode gzip' }), /placeholders/);
  // custom directives anywhere
  const other = (lines) => ({ type: 'other', raw: null, comment: null, matcher: null, lines });
  assert.match(M.ipAllowBlocked(mk([other(['# routes', 'handle {', '}'])])), /handle/);
  assert.ok(M.ipAllowBlocked(mk([other(['php_fastcgi a:1'])])));
});

test('round 3: auto HTTPS drops port 80', () => {
  const m = mk([], ['http://a.com:80', 'b.com:80', 'c.com:8080']);
  assert.equal(M.httpsMode(m), 'off');
  assert.equal(M.httpsMode(mk([], ['a.com:80'])), 'off');
  assert.equal(M.httpsMode(mk([], ['a.com:8080'])), 'auto');
  M.setHttpsMode(m, 'auto');
  assert.deepEqual(m.header.addresses, ['a.com', 'b.com', 'c.com:8080']);
  assert.equal(M.httpsMode(m), 'auto');
});

test('round 3: setHosts keeps an explicitly supplied port', () => {
  const m = mk([], ['a.com:443']);
  M.setHosts(m, ['a.com:443', 'a.com:8443']);
  assert.deepEqual(m.header.addresses, ['a.com:443', 'a.com:8443']);
  const h = mk([], ['http://a.com']);
  M.setHosts(h, ['http://a.com', 'A.com']);
  assert.deepEqual(h.header.addresses, ['http://a.com']);
});

test('round 3: removing www redirect keeps unrelated redirects', () => {
  const legacyM = { type: 'matcher', raw: null, comment: null, matcher: null, name: '@legacy', def: ['host', 'www.x.com', 'old.x.com'] };
  const legacyR = { type: 'redir', raw: null, comment: null, matcher: '@legacy', to: 'https://new.x.com{uri}', code: '301' };
  const m = mk([legacyM, legacyR]);
  M.setWwwRedirect(m, true, 'x.com');
  M.setWwwRedirect(m, false);
  assert.deepEqual(m.items, [legacyM, legacyR]);
});

test('round 3: clearing the first upstream keeps the others', () => {
  let u = M.setFirstUpstream(['a:80', 'b:80'], '', false);
  assert.deepEqual(u, ['', 'b:80']);
  assert.ok(M.proxyMissingUpstream({ upstreams: u }));
  u = M.setFirstUpstream(u, 'c:80', true);
  assert.deepEqual(u, ['https://c:80', 'b:80']);
  assert.deepEqual(M.setFirstUpstream(['a:80'], '', false), []);
});

test('round 4: allowlist safe set excludes redir, matched respond, serving snippets', () => {
  const m = mk([imp('s'), M.newProxyRoute(null, 'a:1')]);
  assert.match(M.ipAllowBlocked(m, { s: 'respond /health secret 200' }), /"respond"/);
  assert.match(M.ipAllowBlocked(m, { s: 'redir /x /y' }), /"redir"/);
  assert.match(M.ipAllowBlocked(m, { s: 'reverse_proxy x:1' }), /"reverse_proxy"/);
  assert.match(M.ipAllowBlocked(m, { s: 'basic_auth {\n}' }), /"basic_auth"/);
  assert.equal(M.ipAllowBlocked(m, { s: '@a host a\nheader X 1\nencode gzip\nlog\ntls internal\nimport t', t: 'header Y 2' }), null);
  assert.match(M.ipAllowBlocked(mk([M.newRedirectRoute(null, '/b')])), /redirect/);
  assert.match(M.ipAllowBlocked(mk([M.newRespondRoute('/health', 'ok', 200)])), /fixed response/);
  assert.equal(M.ipAllowBlocked(mk([M.newRespondRoute(null, 'ok', 200)])), null);
  // its own respond stays allowed once added
  const own = mk([M.newProxyRoute(null, 'a:1')]);
  M.setIpAllow(own, ['10.0.0.0/8']);
  assert.equal(M.ipAllowBlocked(own), null);
});

test('round 4: importsResolve and indirect auth imports', () => {
  const pred = (d) => (d.name === 'basic_auth' ? 'auth' : null);
  const bodies = { auth: 'import inner', inner: 'basic_auth {\n\tu h\n}', plain: 'header X 1' };
  assert.equal(M.importsResolve(mk([imp('auth')]), bodies, pred), 'auth');
  assert.equal(M.importsResolve(mk([imp('plain')]), bodies, pred), null);
  assert.match(M.importsResolve(mk([imp('nope')]), bodies, pred), /known snippet/);
  const route = (name) => ({ ...M.newProxyRoute('/x/*', 'a:1'), items: [imp(name), M.newProxyRoute(null, 'a:1')] });
  assert.match(M.actionBlocked(mk([route('auth')]), 'redir', bodies), /routing or authentication/);
  assert.match(M.actionBlocked(mk([route('auth')]), 'respond', bodies), /routing or authentication/);
  assert.match(M.actionBlocked(mk([route('nope')]), 'redir', bodies), /known snippet/);
  assert.equal(M.actionBlocked(mk([route('plain')]), 'redir', bodies), null);
  assert.equal(M.actionBlocked(mk([route('auth')]), 'proxy', bodies), null);
  assert.ok(M.actionBlocked(mk([{ ...route('x'), items: [imp('fa'), M.newProxyRoute(null, 'a:1')] }]), 'redir', { fa: 'forward_auth a:1 {\n}' }));
});

test('round 4: removing composites keeps shared matchers', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(m, true, 'x.com');
  const name = M.getWwwRedirect(m) && m.items.find((x) => x.type === 'matcher').name;
  m.items.push({ ...M.newProxyRoute('/a/*', 'a:1'), items: [{ ...M.newProxyRoute(null, 'a:1'), matcher: name }] });
  M.setWwwRedirect(m, false);
  assert.ok(m.items.some((x) => x.type === 'matcher' && x.name === name));
  const c = mk([M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(c, true, 'x.com');
  c.items.push({ type: 'other', raw: null, comment: null, matcher: null, lines: ['respond @www 404'] });
  M.setWwwRedirect(c, false);
  assert.ok(c.items.some((x) => x.type === 'matcher'));
  const s = mk([M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(s, true, 'x.com');
  M.setWwwRedirect(s, false, null, { snip: 'redir @www /' });
  assert.ok(s.items.some((x) => x.type === 'matcher'));
  // unreferenced matchers are still removed, and @www2 doesn't count as @www
  const u = mk([M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(u, true, 'x.com');
  u.items.push({ type: 'other', raw: null, comment: null, matcher: null, lines: ['respond @www2 404'] });
  M.setWwwRedirect(u, false);
  assert.ok(!u.items.some((x) => x.type === 'matcher'));
  // allowlist
  const ip = mk([M.newProxyRoute(null, 'a:1')]);
  M.setIpAllow(ip, ['10.0.0.0/8']);
  const dn = ip.items.find((x) => x.type === 'matcher').name;
  ip.items.push({ ...M.newProxyRoute('/a/*', 'a:1'), items: [{ ...M.newRespondRoute(null, 'no', 403), matcher: dn }] });
  M.setIpAllow(ip, null);
  assert.equal(M.getIpAllow(ip), null);
  assert.ok(ip.items.some((x) => x.type === 'matcher' && x.name === dn));
  const ip2 = mk([M.newProxyRoute(null, 'a:1')]);
  M.setIpAllow(ip2, ['10.0.0.0/8']);
  M.setIpAllow(ip2, null);
  assert.ok(!ip2.items.some((x) => x.type === 'matcher'));
});

test('round 4: equal-length paths sort lexically', () => {
  const h = (p) => M.newProxyRoute(p, 'a:1');
  assert.deepEqual(M.effectiveOrder(mk([h('/b/*'), h('/a/*')])).map((r) => r.item.matcher), ['/a/*', '/b/*']);
  assert.deepEqual(M.effectiveOrder(mk([h('/bb'), h('/a/*'), h('/ab')])).map((r) => r.item.matcher), ['/a/*', '/ab', '/bb']); // trimmed /a/ < /ab
});

test('round 4: latestOnly drops stale results', () => {
  const g = M.latestOnly();
  const seen = [];
  const first = g.next((v) => seen.push(v));
  const second = g.next((v) => seen.push(v));
  second('new');
  first('old');
  assert.deepEqual(seen, ['new']);
  const third = g.next((v) => seen.push(v));
  g.cancel();
  third('late');
  assert.deepEqual(seen, ['new']);
});

test('round 5: action change blocked by risky imported snippets', () => {
  const item = { type: 'route', form: 'handle', matcher: null, items: [imp('s'), M.newProxyRoute(null, 'a:1')] };
  const ok = (body) => M.actionBlocked(mk([item]), 'redir', { s: body });
  assert.equal(ok('header X y\n@m path /a\nencode gzip'), null);
  assert.ok(ok('route {\n basic_auth {\n a b\n }\n}'));
  assert.ok(ok('{args[0]} {\n a b\n}'));
  assert.ok(ok('reverse_proxy a:1'));
  assert.ok(ok('handle /x {\n respond ok\n}'));
  assert.ok(M.actionBlocked(mk([item]), 'respond', {}));
  assert.equal(M.actionBlocked(mk([item]), 'proxy', { s: 'route {\n}' }), null);
});

test('round 5: block-defined upstreams are not missing', () => {
  const p = M.newProxyRoute(null, '');
  assert.equal(M.proxyMissingUpstream(p), true);
  p.extra = ['\t\tto app:80'];
  assert.equal(M.proxyMissingUpstream(p), false);
  p.extra = ['  dynamic srv _a._tcp.x'];
  assert.equal(M.proxyMissingUpstream(p), false);
  p.extra = ['lb_policy first'];
  assert.equal(M.proxyMissingUpstream(p), true);
});

test('round 5: www redirect matches only the generated form', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(m, true, 'x.com');
  const name = m.items[0].name;
  const custom = { type: 'redir', raw: '', comment: null, matcher: name, to: 'https://x.com/login', code: '302' };
  m.items.splice(2, 0, custom, { ...custom, to: 'https://x.com{uri}', code: '302' }, { ...custom, to: 'https://x.com:8443{uri}', code: '308' });
  assert.equal(M.getWwwRedirect(m), 'x.com');
  M.setWwwRedirect(m, false);
  assert.equal(M.getWwwRedirect(m), null);
  assert.equal(m.items.filter((i) => i.type === 'redir').length, 3);
  assert.ok(m.items.some((i) => i.type === 'matcher'));
});

test('round 6: action gate is site-wide (auth anywhere, any unchecked import)', () => {
  const auth = { type: 'basic_auth', raw: null, comment: null, matcher: null, directive: 'basic_auth', realm: null, users: [] };
  const bare = M.newProxyRoute(null, 'a:1');
  // sibling top-level basic_auth protecting a bare proxy
  let m = mk([auth, bare]);
  assert.match(M.actionBlocked(m, 'redir'), /authentication/);
  assert.throws(() => M.replaceAction(bare, 'redir', {}, m), /authentication/);
  // auth in a nested route inside a handle
  const nested = { ...M.newProxyRoute('/x/*', 'a:1'), form: 'route' };
  nested.items = [auth, ...nested.items];
  const h = { ...M.newProxyRoute('/app/*', 'a:1') };
  h.items = [nested, ...h.items];
  m = mk([h, M.newProxyRoute(null, 'b:1')]);
  assert.match(M.actionBlocked(m, 'respond'), /authentication/);
  // auth in Advanced text, any spelling
  const oth = (lines) => ({ type: 'other', raw: null, comment: null, matcher: null, lines });
  assert.ok(M.actionBlocked(mk([oth(['request_body {', '}', 'basicauth {', '}']), bare]), 'redir'));
  // imports at any depth must resolve to safe snippets
  const deep = { ...M.newProxyRoute('/y/*', 'a:1') };
  deep.items = [imp('s'), ...deep.items];
  m = mk([deep, bare]);
  assert.match(M.actionBlocked(m, 'redir', {}), /"s"/);
  assert.match(M.actionBlocked(m, 'redir', { s: 'forward_auth x:1 {\n}' }), /routing or authentication/);
  assert.match(M.actionBlocked(m, 'redir', { s: 'php_fastcgi x:1' }), /php_fastcgi/);
  assert.equal(M.actionBlocked(m, 'redir', { s: 'header X 1' }), null);
  assert.match(M.actionBlocked(mk([oth(['handle {', '  import s', '}'])]), 'redir', {}), /"s"/);
  // nothing risky: allowed
  assert.equal(M.actionBlocked(mk([bare]), 'redir'), null);
});

test('round 6: allowlist off when global order overrides exist', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  assert.equal(M.ipAllowBlocked(m, {}, false), null);
  assert.match(M.ipAllowBlocked(m, {}, true), /order/);
});

test('round 6: proxy HTTPS follows upstreams and transport', () => {
  const p = M.newProxyRoute(null, 'https://app:443');
  p.tls_insecure = true;
  assert.ok(M.proxyUsesHttps(p));
  M.setProxyHttps(p, false);
  assert.deepEqual(p.upstreams, ['app:443']);
  assert.equal(p.tls_insecure, false);
  assert.ok(!M.proxyUsesHttps(p));
  p.tls_insecure = true; // skip-verify alone still means TLS
  assert.ok(M.proxyUsesHttps(p));
  const c = M.newProxyRoute(null, 'app:443');
  c.extra = ['transport http {', '  tls', '}'];
  assert.ok(M.proxyUsesHttps(c));
  M.setProxyHttps(c, false); // custom transport: untouched
  assert.deepEqual(c.extra, ['transport http {', '  tls', '}']);
});

test('round 6: file_server own root and www scheme', () => {
  const fs = { type: 'file_server', raw: null, comment: null, matcher: null, browse: false, extra: ['root /srv/private'] };
  assert.ok(M.fileServerOwnRoot(fs));
  assert.ok(!M.fileServerOwnRoot({ ...fs, extra: ['hide .git'] }));
  const m = mk([M.newProxyRoute(null, 'a:1')], ['http://x.com']);
  M.setWwwRedirect(m, true, 'x.com');
  const r = () => m.items.find((i) => i.type === 'redir');
  assert.equal(r().to, 'http://x.com{uri}');
  assert.equal(M.getWwwRedirect(m), 'x.com');
  M.setHttpsMode(m, 'auto');
  assert.equal(r().to, 'https://x.com{uri}');
  M.setHttpsMode(m, 'off');
  assert.equal(r().to, 'http://x.com{uri}');
  M.setWwwRedirect(m, false);
  assert.equal(r(), undefined);
});

test('round 6: custom TLS found past comments and other directives', () => {
  const oth = (lines) => ({ type: 'other', raw: null, comment: null, matcher: null, lines });
  assert.equal(M.httpsMode(mk([oth(['# certificate', 'tls /a.pem /a.key'])])), 'custom');
  assert.equal(M.httpsMode(mk([oth(['request_body {', '  max_size 1MB', '}', 'tls {', '  protocols tls1.3', '}'])])), 'custom');
  assert.equal(M.httpsMode(mk([oth(['# tls is not used', 'request_body {', '  tls x', '}'])])), 'auto');
  const m = mk([oth(['# c', 'tls /a.pem /a.key'])]);
  M.setHttpsMode(m, 'internal');
  assert.ok(!m.items.some((i) => i.type === 'tls'));
  assert.equal(M.otherItems(m)[0].reason, 'custom tls');
});

test('round 7: inherited directives from imports', () => {
  const bodies = { auth: 'import inner', inner: 'basic_auth {\n  alice $2a$x\n}', tlsi: 'tls internal', misc: 'encode gzip\nlog\nheader X-A b' };
  const inh = M.inheritedDirectives(mk([imp('auth'), imp('tlsi'), imp('misc')]), bodies);
  assert.equal(inh.auth, 'inner');
  assert.equal(inh.tls, 'tlsi');
  assert.equal(inh.encode, 'misc');
  assert.equal(inh.log, 'misc');
  assert.equal(inh.header, 'misc');
  assert.equal(inh.unresolved, null);
  assert.match(M.authBlocked(mk([imp('auth')]), bodies), /Set by snippet "inner"/);
  assert.match(M.httpsBlocked(mk([imp('tlsi')]), bodies), /Set by snippet "tlsi"/);
  // Unresolved imports may inherit anything.
  assert.match(M.authBlocked(mk([imp('nope')]), bodies), /can't be verified/);
  assert.match(M.httpsBlocked(mk([imp('nope')]), bodies), /can't be verified/);
  assert.equal(M.authBlocked(mk([imp('misc')]), bodies), null);
  assert.equal(M.httpsBlocked(mk([imp('misc')]), bodies), null);
});

test('round 7: basic auth refused with redirects or fixed responses', () => {
  assert.match(M.authBlocked(mk([M.newRedirectRoute('/old', '/new', 308)])), /redirect or fixed response/);
  assert.match(M.authBlocked(mk([M.newRespondRoute('/hc', 'ok', 200)])), /redirect or fixed response/);
  const custom = { type: 'other', raw: null, comment: null, matcher: null, lines: ['route {', '  respond 200', '}'] };
  assert.match(M.authBlocked(mk([custom])), /redirect/);
  assert.match(M.authBlocked(mk([imp('r')]), { r: 'redir /a /b' }), /redirect/);
  assert.equal(M.authBlocked(mk([M.newProxyRoute(null, 'a:1')])), null);
  // The generated www redirect and the allowlist's deny response don't block.
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  M.setWwwRedirect(m, true, 'x.com');
  M.setIpAllow(m, ['10.0.0.0/8']);
  assert.equal(M.authBlocked(m), null);
});

test('round 7: pasted upstream scheme normalizes the proxy', () => {
  const p = M.newProxyRoute(null, 'app:80');
  const act = p.type === 'proxy' ? p : p.items.find((i) => i.type === 'proxy');
  act.upstreams = ['app:80', 'backup:80'];
  M.pasteUpstream(act, 'https://app:443', false);
  assert.deepEqual(act.upstreams, ['https://app:443', 'https://backup:80']);
  act.tls_insecure = true;
  M.pasteUpstream(act, 'http://app:80', true);
  assert.deepEqual(act.upstreams, ['app:80', 'backup:80']);
  assert.equal(act.tls_insecure, false);
  M.pasteUpstream(act, 'app2:80', false);
  assert.deepEqual(act.upstreams, ['app2:80', 'backup:80']);
});

test('round 7: new addresses on a port-80 site stay plain HTTP', () => {
  const m = mk([], ['x.com:80']);
  assert.equal(M.httpsMode(m), 'off');
  M.setHosts(m, ['x.com', 'y.com']);
  assert.deepEqual(m.header.addresses, ['x.com:80', 'http://y.com']);
  assert.equal(M.httpsMode(m), 'off');
  const h = mk([], ['http://a.com']);
  M.setHosts(h, ['a.com', 'b.com']);
  assert.deepEqual(h.header.addresses, ['http://a.com', 'http://b.com']);
});

test('round 8: global order gates enabling basic auth', () => {
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  assert.equal(M.authBlocked(m, {}, false), null);
  const g = M.authGate(m, {}, true);
  assert.match(g.why, /directive order/);
  assert.equal(g.locked, false); // blocks turning it on; existing users stay editable
  assert.match(M.ipAllowBlocked(m, {}, true), /directive order/);
});

test('round 8: auth in custom text locks the auth controls', () => {
  const oth = (lines) => ({ type: 'other', raw: null, comment: null, matcher: null, lines });
  const custom = oth(['basic_auth { # login', '  bob $2a$x', '}']);
  let g = M.authGate(mk([custom, M.newProxyRoute(null, 'a:1')]));
  assert.ok(g.locked);
  assert.match(g.why, /already has authentication/);
  // Deep in a route, and forward_auth.
  assert.ok(M.authGate(mk([oth(['handle /x {', '  route {', '    forward_auth a:1 {', '    }', '  }', '}'])])).locked);
  // Comments alone don't count.
  assert.equal(M.authBlocked(mk([oth(['# basic_auth was here', 'request_body {', '}']), { type: 'comment', raw: '# basic_auth', comment: null, matcher: null }])), null);
  // The editable top-level basic_auth itself doesn't lock.
  const m = mk([M.newProxyRoute(null, 'a:1')]);
  M.setBasicAuth(m, [{ name: 'a', hash: 'h' }]);
  assert.equal(M.authBlocked(m), null);
  // Auth through an import nested in a route.
  const r = { type: 'route', form: 'handle', matcher: '/x', raw: null, comment: null, items: [imp('fa'), M.newProxyRoute(null, 'a:1')] };
  assert.ok(M.authGate(mk([r]), { fa: 'forward_auth a:1 {\n}' }).locked);
  assert.ok(M.authGate(mk([r]), {}).locked); // unknown nested import
  assert.equal(M.authBlocked(mk([r]), { fa: 'header X 1' }), null);
  // actionBlocked shares the scan and also skips comments.
  assert.ok(M.actionBlocked(mk([custom]), 'redir'));
  assert.equal(M.actionBlocked(mk([oth(['# basic_auth', 'request_body {', '}'])]), 'redir'), null);
});

test('round 8: placeholder directive names in snippets are unresolved', () => {
  const bodies = { p: '{args[0]} {\n  alice $2a$x\n}', q: 'route {\n  {args[0]} x\n}', ok: 'header X-Host {host}' };
  const site = (n) => mk([{ ...imp(n), args: ['basic_auth'] }]);
  assert.ok(M.inheritedDirectives(site('p'), bodies).unresolved);
  assert.ok(M.inheritedDirectives(site('q'), bodies).unresolved);
  assert.equal(M.inheritedDirectives(site('ok'), bodies).unresolved, null);
  assert.ok(M.authGate(site('p'), bodies).locked);
  assert.match(M.httpsBlocked(site('p'), bodies), /can't be verified/);
  assert.match(M.ipAllowBlocked(site('p'), bodies), /placeholders/);
});
