<script>
  import { cubicOut } from 'svelte/easing';
  import { SvelteSet } from 'svelte/reactivity';
  import { api, sleep, fmtAgo } from './lib/api.js';
  import RemoveDialog from './lib/RemoveDialog.svelte';
  import SiteEditor from './SiteEditor.svelte';
  import {
    Layers, Globe, CircleCheck, CircleX, ShieldAlert, Server, Lock, Search,
    RefreshCw, Plus, Pencil, Trash2, X, ExternalLink, CircleAlert, LoaderCircle,
    Shield, KeyRound, FolderOpen, CornerUpRight, Sparkles, BellOff, ScrollText,
    PauseCircle, PlayCircle, Activity,
  } from '@lucide/svelte';

  // onchanged(): called after a site is added, edited or removed.
  // onopenlogs(host): jumps to Logs tab filtered to host.
  let { onchanged, onopenlogs } = $props();

  let data = $state(null);
  let error = $state('');
  let loading = $state(false);
  let q = $state('');
  let filter = $state('all');

  // Upstream probes and certificate fetches run after the table renders, in parallel, and fill
  // rows in as they return. Results from the previous load are shown until fresh ones arrive.
  const checking = new SvelteSet(); // dials whose probe is in flight
  const lastProbe = new Map(); // dial -> { reachable, latency_ms }
  let gen = 0;

  async function load({ quiet = false } = {}) {
    if (!quiet) loading = true;
    error = '';
    try {
      const d = await api('/caddy/overview');
      for (const s of d.sites) for (const u of s.upstreams) Object.assign(u, lastProbe.get(u.dial));
      data = d;
      checkAll();
    } catch (e) {
      error = e.message;
    } finally {
      loading = false;
    }
  }
  load();

  // Runs `fn` over `items` with at most `limit` in flight.
  async function pool(items, limit, fn) {
    let next = 0;
    const worker = async () => { while (next < items.length) await fn(items[next++]); };
    await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
  }

  function checkAll() {
    const g = ++gen;
    const dials = [...new Set(data.sites.flatMap((s) => s.upstreams.map((u) => u.dial)))];
    checking.clear();
    for (const d of dials) checking.add(d);
    pool(dials, 12, async (dial) => {
      let res = { reachable: null, latency_ms: null };
      try {
        res = await api('/caddy/probe', { method: 'POST', body: { dial } });
      } catch {
        // Leave it unknown.
      }
      if (g !== gen) return;
      lastProbe.set(dial, res);
      for (const s of data.sites) for (const u of s.upstreams) if (u.dial === dial) Object.assign(u, res);
      checking.delete(dial);
    });
    const hosts = [...new Set(data.sites.filter((s) => s.cert_host && !s.cert).map((s) => s.cert_host))];
    pool(hosts, 6, async (host) => {
      try {
        const { cert } = await api(`/caddy/cert?host=${encodeURIComponent(host)}`);
        if (g !== gen || !cert) return;
        for (const s of data.sites) if (s.cert_host === host) s.cert = cert;
      } catch {
        // No certificate to show.
      }
    });
  }

  const upDown = (s) => s.upstreams.some((u) => u.reachable === false);
  const certWarn = (s) => s.cert && s.cert.days_left < 14;
  const mutedSet = $derived(new Set((data?.muted ?? []).map((m) => m.host.toLowerCase())));
  const isMuted = (s) => s.hosts.some((h) => mutedSet.has(h.toLowerCase()));
  const hasBadge = (s, b) => (s.badges ?? []).includes(b);
  const siteTraffic = (s) => {
    const tr = data?.traffic;
    if (!tr) return null;
    let requests = 0, errors_4xx = 0, errors_5xx = 0;
    for (const h of s.hosts) {
      const t = tr[h.toLowerCase()];
      if (t) { requests += t.requests; errors_4xx += t.errors_4xx; errors_5xx += t.errors_5xx; }
    }
    return requests > 0 ? { requests, errors_4xx, errors_5xx } : null;
  };
  let toggling = $state('');

  async function disableSite(s) {
    const host = s.hosts[0];
    if (!confirm(`Disable ${s.hosts.join(', ')}? Its block will be commented out in the Caddyfile and can be re-enabled anytime.`)) return;
    toggling = host;
    try {
      await api('/caddy/sites/disable', { method: 'POST', body: { host } });
      notice = { ok: true, text: `Disabled ${s.hosts.join(', ')}. Caddy is reloading…` };
      onchanged?.();
      sleep(3000).then(() => load({ quiet: true }));
    } catch (e) {
      notice = { ok: false, text: e.message };
    } finally {
      toggling = '';
    }
  }

  async function enableSite(d) {
    const host = d.hosts[0];
    toggling = host;
    try {
      await api('/caddy/sites/enable', { method: 'POST', body: { host } });
      notice = { ok: true, text: `Re-enabled ${d.hosts.join(', ')}. Caddy is reloading…` };
      onchanged?.();
      sleep(3000).then(() => load({ quiet: true }));
    } catch (e) {
      notice = { ok: false, text: e.message };
    } finally {
      toggling = '';
    }
  }

  function sparkPoints(buckets) {
    const vals = buckets.map((b) => b.avg_ms).filter((v) => v != null);
    if (vals.length < 2) return '';
    const max = Math.max(...vals, 1);
    const min = Math.min(...vals, 0);
    const span = Math.max(max - min, 1);
    const w = 52;
    const h = 14;
    const pts = [];
    const n = buckets.length - 1 || 1;
    buckets.forEach((b, i) => {
      if (b.avg_ms == null) return;
      const x = ((i / n) * w).toFixed(1);
      const y = (h - ((b.avg_ms - min) / span) * (h - 2) - 1).toFixed(1);
      pts.push(`${x},${y}`);
    });
    return pts.join(' ');
  }

  let sites = $derived(
    (data?.sites ?? []).filter((s) => {
      if (filter === 'down' && !upDown(s)) return false;
      if (filter === 'cert' && !certWarn(s)) return false;
      if (filter === 'lan' && !hasBadge(s, 'lan_only')) return false;
      if (filter === 'auth' && !hasBadge(s, 'auth')) return false;
      if (filter === 'public' && (hasBadge(s, 'lan_only') || hasBadge(s, 'auth'))) return false;
      if (!q) return true;
      const hay = [...s.hosts, ...(s.badges ?? []), ...s.handlers.map((h) => h.kind + ' ' + h.detail), ...s.upstreams.map((u) => u.dial)].join(' ').toLowerCase();
      return hay.includes(q.toLowerCase());
    }),
  );
  let stats = $derived.by(() => {
    const all = data?.sites ?? [];
    const ups = all.flatMap((s) => s.upstreams);
    return {
      sites: all.length,
      hosts: all.reduce((n, s) => n + s.hosts.length, 0),
      up: ups.filter((u) => u.reachable === true).length,
      down: ups.filter((u) => u.reachable === false).length,
      certWarn: all.filter(certWarn).length,
    };
  });

  let notice = $state(null); // { ok, text }
  let removing = $state(null); // the site row whose RemoveDialog is open
  let editing = $state(null); // the site row whose SiteEditor is open
  let adding = $state(false);

  function onAdded(hosts) {
    adding = false;
    notice = { ok: true, text: `Added ${hosts.join(', ')}.` };
    onchanged?.();
    sleep(3000).then(() => load({ quiet: true }));
  }

  function onSaved(hosts) {
    editing = null;
    notice = { ok: true, text: `Saved ${hosts.join(', ')}.` };
    onchanged?.();
    sleep(3000).then(() => load({ quiet: true }));
  }

  const downFor = (ts) => fmtAgo(ts).replace(/^(\d+) (day|hour|minute)s?$/, (_, n, u) => `${n}${u[0] === 'm' ? 'm' : u[0]}`);

  const siteKey = (s) => `${s.server}|${s.hosts.join(',')}`;
  const pending = new SvelteSet();

  // Optimistic: close the dialog and dissolve the row straight away, drop it once the
  // server confirms, and quietly re-sync after Caddy's background reload.
  function onRemoveConfirm(site) {
    removing = null;
    notice = null;
    pending.add(siteKey(site));
  }

  function onRemoved(hosts, site) {
    const key = siteKey(site);
    data.sites = data.sites.filter((x) => siteKey(x) !== key);
    notice = { ok: true, text: `Removed ${hosts.join(', ')}.` };
    onchanged?.();
    sleep(3000).then(() => load({ quiet: true }));
    pending.delete(key);
  }

  function onRemoveError(message, site) {
    notice = { ok: false, text: `Couldn't remove ${site.hosts[0]}: ${message}` };
    pending.delete(siteKey(site));
  }

  function dissolve(node, { duration = 900 } = {}) {
    return {
      duration,
      easing: cubicOut,
      css: (t) => `opacity: ${t}; filter: blur(${(1 - t) * 6}px) grayscale(${1 - t});`,
    };
  }

  const certClass = (d) => (d < 7 ? 'bad' : d < 21 ? 'warn' : 'good');
  const linkable = (h) => h.includes('.') && !h.includes('*') && !h.includes('{') && !h.startsWith('(');
</script>

{#if error}
  <div class="notice err"><CircleAlert size={16} /><span>{error}</span> <button class="ghost small-btn" onclick={load}>Retry</button></div>
{:else if !data}
  <div class="panel empty"><LoaderCircle size={22} class="spin" />Loading sites…</div>
{:else}
  <section class="stats">
    <div class="panel stat"><div class="top">Site blocks<span class="ico accent"><Layers size={15} /></span></div><div class="n">{stats.sites}</div></div>
    <div class="panel stat"><div class="top">Hostnames<span class="ico accent"><Globe size={15} /></span></div><div class="n">{stats.hosts}</div></div>
    <div class="panel stat"><div class="top">Upstreams reachable<span class="ico good">{#if checking.size}<LoaderCircle size={15} class="spin" />{:else}<CircleCheck size={15} />{/if}</span></div><div class="n good">{stats.up}{#if checking.size}<span class="checking-n">{checking.size} checking</span>{/if}</div></div>
    <button class="panel stat" onclick={() => (filter = filter === 'down' ? 'all' : 'down')} class:sel={filter === 'down'} title="Show only sites with a down upstream">
      <div class="top">Upstreams down<span class="ico" class:bad={stats.down}><CircleX size={15} /></span></div><div class="n" class:bad={stats.down}>{stats.down}</div>
    </button>
    <button class="panel stat" onclick={() => (filter = filter === 'cert' ? 'all' : 'cert')} class:sel={filter === 'cert'} title="Show only certificates expiring within 14 days">
      <div class="top">Certs &lt; 14 days<span class="ico" class:warn={stats.certWarn}><ShieldAlert size={15} /></span></div><div class="n" class:warn={stats.certWarn}>{stats.certWarn}</div>
    </button>
  </section>

  <section class="meta">
    <div class="panel">
      <h3 class="eyebrow"><Server size={13} /> Servers</h3>
      {#each data.servers as s}
        <div class="row"><b>{s.name}</b> <span class="mono muted">{s.listen.join(', ')}</span> <span class="pill">{s.routes} routes</span>
          {#if s.logs}<span class="pill info">logging</span>{/if}</div>
      {/each}
      <h3 class="eyebrow">Admin API</h3>
      <div class="row mono">{data.admin.url} <span class="muted">(listen {data.admin.listen ?? 'default'})</span></div>
      <div class="row muted small">Apps loaded: {data.apps.join(', ')}</div>
    </div>
    <div class="panel">
      <h3 class="eyebrow"><Lock size={13} /> TLS automation</h3>
      {#each data.tls_policies as p}
        <div class="row">
          {#each p.issuers as i}<span class="pill">{i}</span> {/each}
          {#if p.on_demand}<span class="pill warn">on-demand</span>{/if}
          <span class="muted small">{p.subjects.length ? `${p.subjects.length} subject(s)` : 'all other hosts'}</span>
        </div>
      {:else}
        <div class="muted">Default policy (automatic HTTPS)</div>
      {/each}
    </div>
  </section>

  {#if data.last_reload && !data.last_reload.ok}
    <div class="notice err"><CircleAlert size={16} /><span>The last Caddy reload failed ({fmtAgo(data.last_reload.at)} ago) and the previous Caddyfile was restored: <span class="mono">{data.last_reload.message}</span></span></div>
  {/if}
  {#if notice}
    <div class="notice" class:err={!notice.ok}>
      {#if notice.ok}<CircleCheck size={16} />{:else}<CircleAlert size={16} />{/if}<span>{notice.text}</span>
      <button class="ghost icon-btn" aria-label="Dismiss" onclick={() => (notice = null)}><X size={14} /></button>
    </div>
  {/if}
  <div class="toolbar">
    <div class="search"><Search size={15} /><input placeholder="Filter by host, upstream, handler…" bind:value={q} /></div>
    <div class="seg">
      {#each [['all', 'All'], ['public', 'Public'], ['lan', 'LAN only'], ['auth', 'Auth'], ['down', 'Down']] as [id, lbl]}
        <button class="seg-btn" class:on={filter === id} onclick={() => (filter = id)}>{lbl}</button>
      {/each}
    </div>
    <button class="ghost" onclick={load} disabled={loading}><RefreshCw size={14} class={loading ? 'spin' : ''} /> {loading ? 'Refreshing…' : 'Refresh'}</button>
    <button disabled={!data.caddyfile_available} title={data.caddyfile_available ? 'Add a site block' : 'Caddyfile not available'} onclick={() => (adding = true)}><Plus size={15} /> Add site</button>
  </div>

  <div class="panel table">
    <table class="sites-tbl">
      <colgroup>
        <col class="c-site" />
        <col class="c-handlers" />
        <col class="c-upstreams" />
        <col class="c-cert" />
        <col class="c-actions" />
      </colgroup>
      <thead><tr><th>Site</th><th class="col-handlers">Handlers</th><th>Upstreams</th><th>Certificate</th><th></th></tr></thead>
      <tbody>
        {#each sites as s (siteKey(s))}
          <tr class:removing={pending.has(siteKey(s))} out:dissolve>
            <td class="hosts">
              {#each s.hosts as h}
                <div class="host-line">{#if linkable(h)}<a class="host" href="https://{h}" target="_blank" rel="noreferrer"><span class="truncate">{h}</span><ExternalLink size={12} /></a>{:else}<span class="mono truncate">{h}</span>{/if}</div>
              {/each}
              {#if s.paths.length}<div class="muted mono small truncate" title={s.paths.join(' ')}>{s.paths.join(' ')}</div>{/if}
              <div class="badges">
                {#if hasBadge(s, 'lan_only')}<span class="pill b-lan" title="Restricted to private LAN IPs"><Shield size={10} /> LAN only</span>{/if}
                {#if hasBadge(s, 'auth')}<span class="pill b-auth" title="Protected with authentication"><KeyRound size={10} /> Auth</span>{/if}
                {#if hasBadge(s, 'on_demand')}<span class="pill warn" title="On-demand TLS certificate issuance"><Sparkles size={10} /> On-demand</span>{/if}
                {#if hasBadge(s, 'static')}<span class="pill" title="Static file server"><FolderOpen size={10} /> Static</span>{/if}
                {#if hasBadge(s, 'redirect')}<span class="pill" title="HTTP redirect"><CornerUpRight size={10} /> Redirect</span>{/if}
                {#if isMuted(s)}<span class="pill" title="Alerts muted for this site"><BellOff size={10} /> Muted</span>{/if}
                {#if siteTraffic(s)}
                  {@const tr = siteTraffic(s)}
                  <span class="pill mono" title={`${tr.requests} requests (${tr.errors_4xx} 4xx, ${tr.errors_5xx} 5xx) in recent logs`}><Activity size={10} /> {tr.requests}</span>
                  {#if tr.errors_5xx > 0}<span class="pill bad mono">{tr.errors_5xx} 5xx</span>{/if}
                {/if}
              </div>
            </td>
            <td class="col-handlers">
              <div class="h-wrap">
                {#each s.handlers as h}
                  {@const showDetail = h.detail && h.kind !== 'reverse_proxy'}
                  <span class="h-item" title={h.detail ? `${h.kind}: ${h.detail}` : h.kind}>
                    <span class="pill">{h.kind === 'reverse_proxy' ? 'proxy' : h.kind === 'static_response' ? 'response' : h.kind}</span>
                    {#if showDetail}<span class="mono muted small h-det">{h.detail}</span>{/if}
                  </span>
                {/each}
              </div>
            </td>
            <td class="col-upstreams">
              {#each s.upstreams as u}
                {@const hist = data.history?.[u.dial]}
                {@const pts = hist ? sparkPoints(hist.buckets) : ''}
                <div class="up-row">
                  <div class="mono up-line">
                    <span class="dot" class:up={u.reachable === true} class:down={u.reachable === false} class:checking={checking.has(u.dial)} title={checking.has(u.dial) ? 'Checking…' : ''}></span>
                    <span class="truncate" title={u.dial}>{u.dial}</span>
                    {#if u.latency_ms != null}<span class="muted small">{u.latency_ms}ms</span>{/if}
                    {#if u.fails}<span class="pill bad">{u.fails} fails</span>{/if}
                    {#if u.reachable === false && u.down_since}<span class="muted small">down {downFor(u.down_since)}</span>{/if}
                  </div>
                  {#if hist && hist.samples > 0}
                    <div class="hist" title={`${hist.uptime_pct}% uptime over 24h (${hist.samples} probes)${hist.avg_latency_ms != null ? ` · avg ${hist.avg_latency_ms}ms` : ''}`}>
                      <span class="bars">
                        {#each hist.buckets as b}
                          {@const st = b.up + b.down === 0 ? 'empty' : b.down === 0 ? 'up' : b.up === 0 ? 'down' : 'part'}
                          <span class="bar {st}"></span>
                        {/each}
                      </span>
                      <span class="muted small mono">{hist.uptime_pct}%</span>
                      {#if pts}
                        <svg class="spark" width="44" height="14" viewBox="0 0 52 14" aria-hidden="true">
                          <polyline fill="none" stroke="var(--accent)" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" points={pts} />
                        </svg>
                      {/if}
                    </div>
                  {/if}
                </div>
              {:else}<span class="muted">—</span>{/each}
            </td>
            <td class="col-cert">
              {#if s.cert}
                <span class="pill {certClass(s.cert.days_left)}"><Lock size={11} /> {s.cert.days_left}d</span>
                <div class="muted small truncate" title={`${s.cert.issuer} (${s.cert.sans.join(', ')})`}>{s.cert.issuer}</div>
              {:else}<span class="muted">—</span>{/if}
            </td>
            <td class="actions">
              <div class="acts">
                {#if onopenlogs && linkable(s.hosts[0])}
                  <button class="ghost small-btn icon-only" title={`View Caddy logs for ${s.hosts[0]}`} aria-label="Logs" onclick={() => onopenlogs(s.hosts[0])}><ScrollText size={13} /></button>
                {/if}
                <button class="ghost small-btn" disabled={!!s.remove_blocked || pending.has(siteKey(s))} title={s.remove_blocked ?? 'Edit the site block'} onclick={() => (editing = s)}><Pencil size={13} /> Edit</button>
                <button class="ghost small-btn icon-only" disabled={!!s.remove_blocked || pending.has(siteKey(s)) || toggling === s.hosts[0]} title={s.remove_blocked ?? 'Pause (comment out) site'} aria-label="Pause" onclick={() => disableSite(s)}><PauseCircle size={13} /></button>
                <button class="danger small-btn icon-only" disabled={!!s.remove_blocked || pending.has(siteKey(s))} title={s.remove_blocked ?? 'Remove from the Caddyfile'} aria-label="Remove" onclick={() => (removing = s)}><Trash2 size={13} /></button>
              </div>
            </td>
          </tr>
        {:else}
          <tr><td colspan="5"><div class="empty"><Search size={22} />No sites match.</div></td></tr>
        {/each}
      </tbody>
    </table>
  </div>

  {#if (data.disabled_sites ?? []).length > 0}
    <h3 class="eyebrow" style="margin-top:22px"><PauseCircle size={13} /> Disabled sites ({data.disabled_sites.length})</h3>
    <div class="panel disabled-list">
      {#each data.disabled_sites as d (d.hosts.join(','))}
        <div class="dis-row">
          <div>
            <b class="mono">{d.hosts.join(', ')}</b>
            <span class="pill">Disabled</span>
          </div>
          <button class="ghost small-btn" disabled={toggling === d.hosts[0]} onclick={() => enableSite(d)}>
            <PlayCircle size={13} /> {toggling === d.hosts[0] ? 'Enabling…' : 'Enable'}
          </button>
        </div>
      {/each}
    </div>
  {/if}
{/if}

{#if removing}
  <RemoveDialog
    site={removing}
    onclose={() => (removing = null)}
    onconfirm={onRemoveConfirm}
    onremoved={onRemoved}
    onerror={onRemoveError}
  />
{/if}

{#if adding}
  <SiteEditor onclose={() => (adding = false)} onadded={onAdded} />
{/if}

{#if editing}
  <SiteEditor site={editing} onclose={() => (editing = null)} onsaved={onSaved} />
{/if}

<style>
  tr.removing { animation: dissolving 1.6s ease-in-out infinite; pointer-events: none; }
  @keyframes dissolving {
    0%, 100% { opacity: .55; filter: blur(0) grayscale(.6); }
    50% { opacity: .3; filter: blur(1.5px) grayscale(1); }
  }
  .actions { text-align: right; }
  .acts { display: flex; gap: 4px; justify-content: flex-end; flex-wrap: nowrap; }
  .icon-only { padding: 4px 6px; }
  .sites-tbl { table-layout: fixed; width: 100%; }
  .c-site { width: 26%; }
  .c-handlers { width: 20%; }
  .c-upstreams { width: 26%; }
  .c-cert { width: 12%; }
  .c-actions { width: 156px; }
  .truncate { display: inline-block; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; vertical-align: bottom; }
  .host-line { max-width: 100%; overflow: hidden; }
  .h-wrap { display: flex; flex-wrap: wrap; gap: 4px; align-items: center; }
  .h-item { display: inline-flex; align-items: center; gap: 4px; max-width: 100%; min-width: 0; }
  .h-det { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 130px; }
  .up-line { display: flex; align-items: center; gap: 4px; min-width: 0; flex-wrap: wrap; }
  .col-cert { overflow: hidden; }
  @media (max-width: 1120px) {
    .c-handlers, .col-handlers { display: none; }
    .c-site { width: 34%; }
    .c-upstreams { width: 34%; }
    .c-cert { width: 14%; }
  }
  .meta { display: grid; grid-template-columns: 2fr 1fr; gap: 12px; margin-bottom: 18px; }
  @media (max-width: 900px) { .meta { grid-template-columns: 1fr; } }
  .eyebrow:not(:first-child) { margin-top: 18px; }
  .row { margin: 6px 0; display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
  .toolbar { display: flex; gap: 8px; margin-bottom: 12px; flex-wrap: wrap; }
  .search { flex: 1; min-width: 220px; position: relative; display: flex; align-items: center; }
  .search :global(svg) { position: absolute; left: 11px; color: var(--faint); pointer-events: none; }
  .search input { padding-left: 34px; }
  .table { padding: 0; overflow-x: auto; }
  .hosts { min-width: 0; }
  .host { display: inline-flex; align-items: center; gap: 5px; font-weight: 500; color: var(--text); max-width: 100%; }
  .host :global(svg) { color: var(--faint); opacity: 0; transition: opacity .12s; }
  .host:hover :global(svg) { opacity: 1; }
  td > div { margin: 2px 0; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--faint); margin-right: 4px; }
  .dot.up { background: var(--good); box-shadow: 0 0 0 3px var(--good-bg); }
  .dot.down { background: var(--bad); box-shadow: 0 0 0 3px var(--bad-bg); }
  .dot.checking { animation: pulse 1s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: .3; } }
  .checking-n { margin-left: 8px; font-size: 12px; font-weight: 500; color: var(--muted); letter-spacing: 0; }
  .seg { display: inline-flex; background: var(--panel); border: 1px solid var(--border); border-radius: 8px; padding: 2px; gap: 2px; }
  .seg-btn { border: 0; background: transparent; color: var(--muted); padding: 4px 10px; font-size: 12.5px; font-weight: 500; border-radius: 6px; box-shadow: none; }
  .seg-btn:hover { color: var(--text); background: var(--panel2); }
  .seg-btn.on { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .badges { display: flex; flex-wrap: wrap; gap: 4px; align-items: center; margin-top: 4px; }
  .b-lan { background: rgba(14, 165, 233, .13); color: #0284c7; }
  :global([data-theme='dark']) .b-lan { color: #38bdf8; }
  .b-auth { background: rgba(139, 92, 246, .13); color: #7c3aed; }
  :global([data-theme='dark']) .b-auth { color: #a78bfa; }
  .up-row { display: flex; flex-direction: column; gap: 3px; margin: 3px 0; }
  .hist { display: flex; align-items: center; gap: 6px; padding-left: 14px; }
  .bars { display: inline-flex; gap: 1.5px; align-items: center; height: 10px; }
  .bar { width: 3px; height: 10px; border-radius: 1px; background: var(--border-strong); opacity: .4; }
  .bar.up { background: var(--good); opacity: .9; }
  .bar.part { background: var(--warn); opacity: .95; }
  .bar.down { background: var(--bad); opacity: .95; }
  .spark { display: block; opacity: .85; }
  .disabled-list { padding: 0; overflow: hidden; }
  .dis-row { display: flex; justify-content: space-between; align-items: center; gap: 12px; padding: 12px 16px; border-bottom: 1px solid var(--border); opacity: .85; }
  .dis-row:last-child { border-bottom: 0; }
  .dis-row > div { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
</style>
