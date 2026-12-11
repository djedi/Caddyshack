import test from 'node:test';
import assert from 'node:assert/strict';
import * as S from './sites.js';

const site = (o = {}) => ({ hosts: ['a.example.com'], handlers: [], upstreams: [], paths: [], ...o });

test('baseDomain picks the dominant domain, needs at least 3', () => {
  const sites = [site({ hosts: ['a.davis.im'] }), site({ hosts: ['b.davis.im', 'www.b.com'] }), site({ hosts: ['c.davis.im'] }), site({ hosts: ['(any host)'] })];
  assert.equal(S.baseDomain(sites), 'davis.im');
  assert.equal(S.baseDomain(sites.slice(0, 2)), '');
  const uk = [site({ hosts: ['a.first.co.uk'] }), site({ hosts: ['b.second.co.uk'] }), site({ hosts: ['c.third.co.uk'] })];
  assert.equal(S.baseDomain(uk), '');
  const uk2 = [site({ hosts: ['a.x.co.uk'] }), site({ hosts: ['b.x.co.uk'] }), site({ hosts: ['c.x.co.uk'] })];
  assert.equal(S.baseDomain(uk2), 'x.co.uk');
});

test('splitHost mutes the base domain only', () => {
  assert.deepEqual(S.splitHost('bazarr.davis.im', 'davis.im'), ['bazarr', '.davis.im']);
  assert.deepEqual(S.splitHost('davis.im', 'davis.im'), ['davis.im', '']);
  assert.deepEqual(S.splitHost('peps.top', 'davis.im'), ['peps.top', '']);
  assert.deepEqual(S.splitHost('x.davis.im', ''), ['x.davis.im', '']);
});

test('isCatchAll', () => {
  assert.ok(S.isCatchAll(site({ hosts: ['(any host)'] })));
  assert.ok(S.isCatchAll(site({ hosts: ['*.davis.im'] })));
  assert.ok(!S.isCatchAll(site()));
});

test('siteTarget: proxy, static, redirect, response', () => {
  const p = S.siteTarget(site({
    upstreams: [{ dial: '10.0.0.1:80' }, { dial: '10.0.0.2:80' }],
    handlers: [{ kind: 'headers', detail: '1 header rule(s)' }, { kind: 'reverse_proxy', detail: '10.0.0.1:80' }, { kind: 'file_server', detail: '' }],
  }));
  assert.equal(p.kind, 'proxy');
  assert.equal(p.text, '10.0.0.1:80');
  assert.equal(p.more, 1);
  assert.deepEqual(p.also, ['files']);

  const f = S.siteTarget(site({ handlers: [{ kind: 'root', detail: '/srv/www' }, { kind: 'file_server', detail: '' }] }));
  assert.deepEqual([f.kind, f.text], ['files', '/srv/www']);
  const fo = S.siteTarget(site({ handlers: [{ kind: 'root', detail: '/srv/default' }, { kind: 'file_server', detail: 'root /srv/actual' }] }));
  assert.equal(fo.text, '/srv/actual');
  assert.equal(fo.more, 1);

  const ordered = S.siteTarget(site({
    upstreams: [{ dial: 'a-backup:80' }, { dial: 'z-primary:80' }],
    handlers: [{ kind: 'reverse_proxy', detail: 'z-primary:80, a-backup:80' }],
  }));
  assert.equal(ordered.text, 'z-primary:80');
  assert.equal(ordered.upstream.dial, 'z-primary:80');
  const dynNamed = S.siteTarget(site({
    upstreams: [{ dial: 'a-backup:80' }, { dial: 'dynamic-primary:80' }],
    handlers: [{ kind: 'reverse_proxy', detail: 'dynamic-primary:80, a-backup:80' }],
  }));
  assert.equal(dynNamed.text, 'dynamic-primary:80');
  const mixed = S.siteTarget(site({
    upstreams: [{ dial: 'backup:80' }],
    handlers: [{ kind: 'reverse_proxy', detail: 'dynamic (srv)' }, { kind: 'reverse_proxy', detail: 'backup:80' }],
  }));
  assert.deepEqual([mixed.text, mixed.more, mixed.others], ['backup:80', 1, ['dynamic (srv)']]);

  const r = S.siteTarget(site({ handlers: [{ kind: 'static_response', detail: 'redirect 301 → https://x.com{uri}' }] }));
  assert.deepEqual([r.kind, r.text, r.code], ['redirect', 'https://x.com{uri}', '301']);

  const s = S.siteTarget(site({ handlers: [{ kind: 'static_response', detail: '403 Forbidden' }] }));
  assert.deepEqual([s.kind, s.text], ['response', '403 Forbidden']);

  assert.equal(S.siteTarget(site()).kind, 'none');
});

test('siteHealth levels and reasons', () => {
  const traffic = { 'a.example.com': { requests: 20, errors_4xx: 0, errors_5xx: 15 } };
  assert.equal(S.siteHealth(site({ upstreams: [{ dial: 'x', reachable: false }] })).level, 'bad');
  assert.equal(S.siteHealth(site({ cert: { days_left: 3 } })).level, 'bad');
  assert.equal(S.siteHealth(site({ cert: { days_left: 10 } })).level, 'warn');
  assert.equal(S.siteHealth(site({ cert: { days_left: 50 } })).level, 'ok');
  assert.equal(S.siteHealth(site(), { traffic }).level, 'bad');
  assert.equal(S.siteHealth(site(), { traffic: { 'a.example.com': { requests: 20, errors_4xx: 0, errors_5xx: 2 } } }).level, 'warn');
  assert.equal(S.siteHealth(site({ upstreams: [{ dial: 'x', reachable: null }] }), { checking: new Set(['x']) }).level, 'pending');
  assert.equal(S.siteHealth(site({ upstreams: [{ dial: 'x', reachable: null }] }), { checking: new Set() }).level, 'unknown');
  assert.equal(S.siteHealth(site({ upstreams: [{ dial: 'x', reachable: true }] })).level, 'ok');
  assert.equal(S.siteHealth(site({ handlers: [{ kind: 'reverse_proxy', detail: 'dynamic (srv)' }] })).level, 'unknown');
  assert.equal(S.siteHealth(site({ upstreams: [{ dial: 'x', reachable: true }], handlers: [{ kind: 'reverse_proxy', detail: 'x' }, { kind: 'reverse_proxy', detail: 'dynamic (srv)' }] })).level, 'unknown');
  assert.equal(S.siteHealth(site({ cert_host: 'a.example.com' }), { certChecking: new Set(['a.example.com']) }).level, 'pending');
  assert.equal(S.siteHealth(site({ cert_host: 'a.example.com' }), { certChecking: new Set() }).level, 'ok');
  assert.equal(S.siteHealth(site({ cert_host: 'a.example.com' }), { certChecking: new Set(), certProbe: true }).level, 'unknown');
});

test('siteTraffic: wildcard collects unclaimed single-label subdomains', () => {
  const traffic = {
    'foo.d.im': { requests: 10, errors_4xx: 0, errors_5xx: 10 },
    'bar.d.im': { requests: 5, errors_4xx: 1, errors_5xx: 0 },
    'a.b.d.im': { requests: 7, errors_4xx: 0, errors_5xx: 0 },
    'd.im': { requests: 3, errors_4xx: 0, errors_5xx: 0 },
  };
  const wild = site({ hosts: ['*.d.im'] });
  assert.deepEqual(S.siteTraffic(wild, traffic, new Set(['bar.d.im'])), { requests: 10, errors_4xx: 0, errors_5xx: 10 });
  assert.deepEqual(S.siteTraffic(site({ hosts: ['Bar.d.im'] }), traffic), { requests: 5, errors_4xx: 1, errors_5xx: 0 });
  assert.equal(S.siteTraffic(site({ hosts: ['(any host)'] }), traffic), null);
});

test('siteTraffic merges port-bearing log hosts', () => {
  const traffic = { 'foo.d.im:8443': { requests: 4, errors_4xx: 0, errors_5xx: 4 }, 'foo.d.im': { requests: 1, errors_4xx: 0, errors_5xx: 0 } };
  assert.deepEqual(S.siteTraffic(site({ hosts: ['foo.d.im'] }), traffic), { requests: 5, errors_4xx: 0, errors_5xx: 4 });
  assert.deepEqual(S.siteTraffic(site({ hosts: ['*.d.im'] }), traffic), { requests: 5, errors_4xx: 0, errors_5xx: 4 });
  assert.equal(S.stripPort('[::1]:443'), '[::1]');
  assert.equal(S.stripPort('::1'), '::1');
  assert.equal(S.stripPort('Foo.com'), 'foo.com');
  const proto = { constructor: { requests: 10, errors_4xx: 0, errors_5xx: 8 } };
  assert.deepEqual(S.siteTraffic(site({ hosts: ['constructor'] }), proto), { requests: 10, errors_4xx: 0, errors_5xx: 8 });
});

test('siteUptime picks the worst upstream with samples', () => {
  const history = { a: { samples: 10, uptime_pct: 100 }, b: { samples: 10, uptime_pct: 80 }, c: { samples: 0, uptime_pct: 0 } };
  assert.equal(S.siteUptime(site({ upstreams: [{ dial: 'a' }, { dial: 'b' }, { dial: 'c' }] }), history).dial, 'b');
  assert.equal(S.siteUptime(site({ upstreams: [{ dial: 'c' }] }), history), null);
});

test('sortRows: nulls last in both directions, ties by name', () => {
  const rows = [{ name: 'b', v: 2 }, { name: 'a', v: null }, { name: 'c', v: 1 }, { name: 'd', v: 2 }];
  const value = (r, k) => (k === 'name' ? r.name : r.v);
  assert.deepEqual(S.sortRows(rows, 'v', 'asc', value).map((r) => r.name), ['c', 'b', 'd', 'a']);
  assert.deepEqual(S.sortRows(rows, 'v', 'desc', value).map((r) => r.name), ['b', 'd', 'c', 'a']);
});

test('compactNum', () => {
  assert.equal(S.compactNum(999), '999');
  assert.equal(S.compactNum(1234), '1.2k');
  assert.equal(S.compactNum(1000), '1k');
  assert.equal(S.compactNum(25300), '25k');
  assert.equal(S.compactNum(1_500_000), '1.5M');
});
