<script>
  import { tick } from 'svelte';
  import { cubicOut } from 'svelte/easing';
  import { SvelteSet } from 'svelte/reactivity';
  import { api, sleep, fmtAgo } from './lib/api.js';
  import {
    isCatchAll, baseDomain, splitHost, siteTraffic, siteTarget, handlerChain, siteHealth, siteUptime,
    sortRows, healthRank, compactNum, SORT_DEFAULT_DIR, CERT_WARN_DAYS, CERT_BAD_DAYS,
  } from './lib/sites.js';
  import RemoveDialog from './lib/RemoveDialog.svelte';
  import SiteEditor from './SiteEditor.svelte';
  import {
    Server, Lock, Search, RefreshCw, Plus, Pencil, Trash2, X, ExternalLink, CircleAlert, CircleCheck,
    LoaderCircle, Shield, KeyRound, FolderOpen, CornerUpRight, Sparkles, BellOff, ScrollText, PauseCircle,
    PlayCircle, Ellipsis, ArrowRight, MessageSquareText, ChevronUp, ChevronDown, ChevronRight,
  } from '@lucide/svelte';

  // onchanged(): called after a site is added, edited or removed.
  // onopenlogs(host): jumps to Logs tab filtered to host.
  let { onchanged, onopenlogs } = $props();

  let data = $state(null);
  let error = $state('');
  let loading = $state(false);
  let q = $state('');
  let filter = $state('all');
  let sort = $state({ key: 'status', dir: 'asc' });
  let sortMsg = $state('');

  // Upstream probes and certificate fetches run after the table renders, in parallel, and fill
  // rows in as they return. Results from the previous load are shown until fresh ones arrive.
  const checking = new SvelteSet(); // dials whose probe is in flight
  const certChecking = new SvelteSet(); // cert hosts whose fetch is in flight
  const lastProbe = new Map(); // dial -> { reachable, latency_ms }
  let gen = 0;

  // Shared row-actions popover (declared before the first load() call, which closes it).
  let actPop = $state();
  // The open actions refer to a site object that a load replaces (or, on error, hides).
  const closeActions = () => { if (actPop?.matches(':popover-open')) actPop.hidePopover(); };

  async function load({ quiet = false } = {}) {
    if (!quiet) loading = true;
    error = '';
    closeActions();
    try {
      const d = await api('/caddy/overview');
      for (const s of d.sites) for (const u of s.upstreams) Object.assign(u, lastProbe.get(u.dial));
      closeActions();
      data = d;
      checkAll();
    } catch (e) {
      closeActions();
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
    // Without CADDY_TLS_ADDR the server can't read certificates, so there is nothing to check.
    const hosts = data.cert_probe ? [...new Set(data.sites.filter((s) => s.cert_host && !s.cert).map((s) => s.cert_host))] : [];
    certChecking.clear();
    for (const h of hosts) certChecking.add(h);
    pool(hosts, 6, async (host) => {
      try {
        const { cert } = await api(`/caddy/cert?host=${encodeURIComponent(host)}`);
        if (g !== gen || !cert) return;
        for (const s of data.sites) if (s.cert_host === host) s.cert = cert;
      } catch {
        // No certificate to show.
      } finally {
        if (g === gen) certChecking.delete(host);
      }
    });
  }

  const mutedSet = $derived(new Set((data?.muted ?? []).map((m) => m.host.toLowerCase())));
  const isMuted = (s) => s.hosts.some((h) => mutedSet.has(h.toLowerCase()));
  const hasBadge = (s, b) => (s.badges ?? []).includes(b);
  const base = $derived(baseDomain(data?.sites ?? []));

  // Exact hostnames in the config, so wildcard sites only collect traffic nothing else claims.
  const exactHosts = $derived(new Set((data?.sites ?? []).flatMap((s) => s.hosts.map((h) => h.toLowerCase())).filter((h) => !h.startsWith('*'))));

  // One view-model per site, recomputed when probes, certs or traffic change.
  let rows = $derived(
    (data?.sites ?? []).map((s) => {
      const traffic = siteTraffic(s, data.traffic, exactHosts);
      return {
        s,
        key: siteKey(s),
        name: s.hosts[0] ?? '',
        health: siteHealth(s, { traffic: data.traffic, exactHosts, checking, certChecking, certProbe: !!data.cert_probe }),
        target: siteTarget(s),
        uptime: siteUptime(s, data.history),
        traffic,
        catchAll: isCatchAll(s),
      };
    }),
  );

  const isIssue = (r) => r.health.level === 'bad' || r.health.level === 'warn';
  const FILTERS = {
    all: () => true,
    issues: isIssue,
    public: (r) => !hasBadge(r.s, 'lan_only') && !hasBadge(r.s, 'auth'),
    lan: (r) => hasBadge(r.s, 'lan_only'),
    auth: (r) => hasBadge(r.s, 'auth'),
    down: (r) => r.s.upstreams.some((u) => u.reachable === false),
    errors: (r) => (r.traffic?.errors_5xx ?? 0) > 0,
    cert: (r) => r.s.cert != null && r.s.cert.days_left < CERT_WARN_DAYS,
    disabled: () => false,
    unknown: (r) => r.health.level === 'unknown',
  };
  const CHIPS = [['all', 'All'], ['issues', 'Issues'], ['public', 'Public'], ['lan', 'LAN only'], ['auth', 'Auth'], ['disabled', 'Disabled']];
  let counts = $derived(Object.fromEntries(Object.entries(FILTERS).map(([k, f]) => [k, rows.filter(f).length])));

  const matchesQ = (hay) => !q || hay.join(' ').toLowerCase().includes(q.trim().toLowerCase());
  const sortValue = (r, key) => {
    if (key === 'name') return r.name;
    if (key === 'status') return healthRank(r.health.level);
    if (key === 'uptime') return r.uptime?.uptime_pct ?? null;
    if (key === 'traffic') return r.traffic?.requests ?? null;
    if (key === 'cert') return r.s.cert?.days_left ?? null;
    return null;
  };

  let visible = $derived.by(() => {
    const f = FILTERS[filter] ?? FILTERS.all;
    const list = rows.filter((r) => f(r) && matchesQ([
      ...r.s.hosts, ...(r.s.badges ?? []), r.target.text, ...r.s.upstreams.map((u) => u.dial),
      ...r.s.handlers.map((h) => `${h.kind} ${h.detail}`),
    ]));
    const sorted = sortRows(list, sort.key, sort.dir, sortValue);
    return { pinned: sorted.filter((r) => r.catchAll), rest: sorted.filter((r) => !r.catchAll) };
  });
  let disabledRows = $derived(
    filter === 'all' || filter === 'disabled' ? (data?.disabled_sites ?? []).filter((d) => matchesQ(d.hosts)) : [],
  );

  let summary = $derived.by(() => {
    const ups = (data?.sites ?? []).flatMap((s) => s.upstreams);
    return {
      sites: data?.sites.length ?? 0,
      hosts: (data?.sites ?? []).reduce((n, s) => n + s.hosts.length, 0),
      upTotal: ups.length,
      up: ups.filter((u) => u.reachable === true).length,
    };
  });

  const SORT_LABELS = { status: 'health', name: 'site', uptime: 'uptime', traffic: 'traffic', cert: 'certificate' };
  function sortBy(key) {
    const dir = sort.key === key ? (sort.dir === 'asc' ? 'desc' : 'asc') : SORT_DEFAULT_DIR[key];
    sort = { key, dir };
    sortMsg = `Sorted by ${SORT_LABELS[key]}, ${dir === 'asc' ? 'ascending' : 'descending'}`;
  }
  // Columns collapse at the breakpoints in the <style> block; don't keep sorting by a hidden one.
  $effect(() => {
    const hidden = { traffic: matchMedia('(max-width: 1240px)'), uptime: matchMedia('(max-width: 1080px)') };
    const check = () => { if (hidden[sort.key]?.matches) sort = { key: 'status', dir: 'asc' }; };
    check();
    for (const m of Object.values(hidden)) m.addEventListener('change', check);
    return () => { for (const m of Object.values(hidden)) m.removeEventListener('change', check); };
  });
  const ariaSort = (key) => (sort.key === key ? (sort.dir === 'asc' ? 'ascending' : 'descending') : undefined);
  const toggleFilter = (f) => (filter = filter === f ? 'all' : f);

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

  function siteKey(s) { return `${s.server}|${s.hosts.join(',')}`; }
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
    removedKeys.add(key);
    sleep(2000).then(() => removedKeys.delete(key));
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

  // Rows play the dissolve only when their site was just removed, not when a filter hides them.
  const removedKeys = new Set();
  function dissolve(node, { key, duration = 900 } = {}) {
    if (!removedKeys.has(key)) return { duration: 0 };
    return {
      duration,
      easing: cubicOut,
      css: (t) => `opacity: ${t}; filter: blur(${(1 - t) * 6}px) grayscale(${1 - t});`,
    };
  }

  const certClass = (d) => (d < CERT_BAD_DAYS ? 'bad' : d < CERT_WARN_DAYS ? 'warn' : 'ok');
  const linkable = (h) => h.includes('.') && !h.includes('*') && !h.includes('{') && !h.startsWith('(');
  const editable = (s) => !s.remove_blocked && !pending.has(siteKey(s));
  const LEVEL_LABEL = { bad: 'Problem', warn: 'Warning', unknown: 'Unknown', pending: 'Checking', ok: 'Healthy' };

  // Clicking anywhere on a row opens its editor, except on links, buttons or while selecting text.
  function rowClick(e, s) {
    if (e.target.closest('a, button, input') || getSelection()?.toString() || !editable(s)) return;
    closeActions();
    editing = s;
  }

  // One shared actions popover (actPop, above), anchored to whichever row's ⋯ button opened it.
  let actSite = $state(null);
  let actOpen = $state(false);
  let actTrigger = null;
  let pressWasOpen = false; // was this row's popover open when the pointer went down on its trigger?
  const anchorSupported = typeof CSS !== 'undefined' && CSS.supports('position-area: block-end');

  async function openActions(e, s) {
    const btn = e.currentTarget;
    const keyboard = e.detail === 0;
    // A pointer press on the open popover's own trigger means "close" (light dismiss may already
    // have closed it on pointerdown, before this click).
    if (!keyboard && pressWasOpen) {
      pressWasOpen = false;
      if (actPop.matches(':popover-open')) actPop.hidePopover();
      return;
    }
    if (actPop.matches(':popover-open')) {
      const same = actSite === s;
      actPop.hidePopover();
      if (same) return;
    }
    actTrigger?.style.removeProperty('anchor-name');
    actTrigger = btn;
    btn.style.setProperty('anchor-name', '--site-actions');
    actSite = s;
    await tick(); // render this site's buttons before opening, measuring and focusing
    actPop.showPopover({ source: btn });
    placeFallback();
    if (keyboard) actPop.querySelector('button:not(:disabled)')?.focus();
  }

  // Without CSS anchor positioning, place the popover under its trigger from script.
  function placeFallback() {
    if (anchorSupported || !actTrigger?.isConnected || !actPop?.matches(':popover-open')) return;
    const r = actTrigger.getBoundingClientRect();
    const w = actPop.offsetWidth;
    const h = actPop.offsetHeight;
    const top = r.bottom + 4 + h > innerHeight ? r.top - 4 - h : r.bottom + 4;
    actPop.style.left = `${Math.max(8, r.right - w)}px`;
    actPop.style.top = `${Math.max(8, top)}px`;
  }
  // Rows can re-sort and notices can shift the layout under an open popover; follow the trigger
  // every frame while it is open (one element, fallback browsers only).
  $effect(() => {
    if (!actOpen || anchorSupported) return;
    let raf = requestAnimationFrame(function follow() {
      placeFallback();
      raf = requestAnimationFrame(follow);
    });
    return () => cancelAnimationFrame(raf);
  });

  // Without anchor positioning the popover is placed once, so close it if anything scrolls.
  // An effect, so the listeners also go away if the page unmounts while it is open.
  $effect(() => {
    if (!actOpen || anchorSupported) return;
    const close = () => actPop?.hidePopover();
    addEventListener('scroll', close, true);
    addEventListener('resize', close);
    return () => {
      removeEventListener('scroll', close, true);
      removeEventListener('resize', close);
    };
  });

  // Close the popover if a filter, search or refresh hides the row it belongs to.
  $effect(() => {
    if (!actOpen || !actSite) return;
    const key = siteKey(actSite);
    if (!visible.pinned.some((r) => r.key === key) && !visible.rest.some((r) => r.key === key)) closeActions();
  });

  function onActToggle(e) {
    actOpen = e.newState === 'open';
    if (actOpen) return;
    if (actPop.contains(document.activeElement) && actTrigger?.isConnected) actTrigger.focus();
  }

  function act(fn) {
    const s = actSite;
    actPop.hidePopover();
    fn(s);
  }
</script>

{#snippet siteRow(r)}
  {@const s = r.s}
  {@const [pre, suf] = splitHost(r.name, base)}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
  <tr class="site" class:removing={pending.has(r.key)} class:clickable={editable(s)} out:dissolve|global={{ key: r.key }} onclick={(e) => rowClick(e, s)}>
    <td class="c-st">
      <span class="st {r.health.level}" role="img" aria-label={`${LEVEL_LABEL[r.health.level]}: ${r.health.reasons.join('; ')}`} title={r.health.reasons.join('\n')}></span>
    </td>
    <td class="c-site">
      <div class="site-line">
        {#if linkable(r.name)}
          <a class="host" href="https://{r.name}" target="_blank" rel="noreferrer" title={`Open https://${r.name}`}>
            <span class="truncate"><span class="sub">{pre}</span><span class="dom">{suf}</span></span><ExternalLink size={12} />
          </a>
        {:else}
          <span class="host mono truncate">{r.name}</span>
        {/if}
        {#if s.hosts.length > 1}<span class="more" title={s.hosts.slice(1).join('\n')}>+{s.hosts.length - 1}</span>{/if}
        {#if hasBadge(s, 'lan_only')}<span class="tag b-lan" title="Restricted to private LAN IPs"><Shield size={10} />LAN</span>{/if}
        {#if hasBadge(s, 'auth')}<span class="tag b-auth" title="Protected with authentication"><KeyRound size={10} />Auth</span>{/if}
        {#if hasBadge(s, 'on_demand')}<span class="tag b-warn" title="On-demand TLS certificate issuance"><Sparkles size={10} />On-demand</span>{/if}
        {#if isMuted(s)}<span class="tag" title="Alerts muted for this site"><BellOff size={10} /></span>{/if}
      </div>
    </td>
    <td class="c-route" title={handlerChain(s)}>
      <div class="route-line">
        {#if r.target.kind === 'proxy'}
          {@const u = r.target.upstream}
          <ArrowRight size={13} class="r-ico" />
          <span class="mono truncate">{r.target.text}</span>
          {#if r.target.more}<span class="more" title={r.target.others.join('\n')}>+{r.target.more}</span>{/if}
          {#if u?.reachable === false}
            <span class="bad-t small">down{u.down_since ? ` ${downFor(u.down_since)}` : ''}</span>
          {:else if u?.latency_ms != null}
            <span class="faint small">{u.latency_ms}ms</span>
          {/if}
        {:else if r.target.kind === 'files'}
          <FolderOpen size={13} class="r-ico" /><span class="mono truncate">{r.target.text}</span>
          {#if r.target.more}<span class="more" title={r.target.roots.slice(1).join('\n')}>+{r.target.more}</span>{/if}
        {:else if r.target.kind === 'redirect'}
          <CornerUpRight size={13} class="r-ico" /><span class="mono truncate">{r.target.text}</span>{#if r.target.code}<span class="faint small">{r.target.code}</span>{/if}
        {:else if r.target.kind === 'response'}
          <MessageSquareText size={13} class="r-ico" /><span class="mono truncate">{r.target.text}</span>
        {:else}
          <span class="faint">—</span>
        {/if}
        {#each r.target.also as k}<span class="also">+{k}</span>{/each}
      </div>
    </td>
    <td class="c-up">
      {#if r.uptime}
        <div class="hist" title={`${r.uptime.uptime_pct}% uptime over 24h (${r.uptime.samples} probes)${r.uptime.avg_latency_ms != null ? ` · avg ${r.uptime.avg_latency_ms}ms` : ''}${s.upstreams.length > 1 ? ` · worst of ${s.upstreams.length}: ${r.uptime.dial}` : ''}`}>
          <span class="bars">
            {#each r.uptime.buckets as b}
              <span class="bar {b.up + b.down === 0 ? 'nodata' : b.down === 0 ? 'up' : b.up === 0 ? 'down' : 'part'}"></span>
            {/each}
          </span>
          <span class="pct" class:warn-t={r.uptime.uptime_pct < 99.5 && r.uptime.uptime_pct >= 95} class:bad-t={r.uptime.uptime_pct < 95}>{r.uptime.uptime_pct}%</span>
        </div>
      {:else}<span class="faint">—</span>{/if}
    </td>
    <td class="c-tr num">
      {#if r.traffic}
        <span title={`${r.traffic.requests} requests (${r.traffic.errors_4xx} 4xx, ${r.traffic.errors_5xx} 5xx) in recent logs`}>
          <span class="req">{compactNum(r.traffic.requests)}</span>
          {#if r.traffic.errors_5xx}<span class="err5">{compactNum(r.traffic.errors_5xx)} 5xx</span>{/if}
        </span>
      {:else}<span class="faint">—</span>{/if}
    </td>
    <td class="c-cert num">
      {#if s.cert}
        <span class="cert {certClass(s.cert.days_left)}" title={`${s.cert.issuer}\nExpires ${s.cert.not_after}\n${s.cert.sans.join(', ')}`}>{s.cert.days_left}d</span>
      {:else}<span class="faint">—</span>{/if}
    </td>
    <td class="c-act">
      <div class="acts">
        <button class="ghost icon-only" disabled={!editable(s)} title={s.remove_blocked ?? 'Edit'} aria-label={`Edit ${r.name}`} onclick={() => { closeActions(); editing = s; }}><Pencil size={13} /></button>
        <button class="ghost icon-only" title="More actions" aria-label={`More actions for ${r.name}`} aria-expanded={actOpen && actSite === s} onpointerdown={() => (pressWasOpen = actOpen && actSite === s)} onclick={(e) => openActions(e, s)}><Ellipsis size={14} /></button>
      </div>
    </td>
  </tr>
{/snippet}

{#if error}
  <div class="notice err"><CircleAlert size={16} /><span>{error}</span> <button class="ghost small-btn" onclick={load}>Retry</button></div>
{:else if !data}
  <div class="panel empty"><LoaderCircle size={22} class="spin" />Loading sites…</div>
{:else}
  <div class="summary">
    <span><b>{summary.sites}</b> sites <span class="faint">· {summary.hosts} hostnames</span></span>
    <span class="sep"></span>
    {#if counts.down}
      <button class="sum-btn bad" class:sel={filter === 'down'} onclick={() => toggleFilter('down')}><span class="st bad"></span><b>{counts.down}</b> with upstreams down</button>
    {:else}
      <span class="sum-ok"><span class="st {summary.up === summary.upTotal ? 'ok' : checking.size ? 'pending' : 'unknown'}"></span><b>{summary.up}/{summary.upTotal}</b> upstreams up</span>
    {/if}
    {#if checking.size}<span class="faint small"><LoaderCircle size={12} class="spin" /> checking {checking.size}</span>{/if}
    <span class="sep"></span>
    <button class="sum-btn" class:warn={counts.errors} class:sel={filter === 'errors'} disabled={!counts.errors} onclick={() => toggleFilter('errors')}><b>{counts.errors}</b> with 5xx errors</button>
    <span class="sep"></span>
    <button class="sum-btn" class:warn={counts.cert} class:sel={filter === 'cert'} disabled={!counts.cert} onclick={() => toggleFilter('cert')}><b>{counts.cert}</b> certs expiring &lt; {CERT_WARN_DAYS}d</button>
  </div>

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
    <div class="search"><Search size={15} /><input placeholder="Filter by host, upstream, handler…" aria-label="Filter sites" bind:value={q} /></div>
    <div class="seg" role="group" aria-label="Show">
      {#each CHIPS as [id, lbl]}
        {@const nDis = (data.disabled_sites ?? []).length}
        {@const n = id === 'disabled' ? nDis : id === 'all' ? counts.all + nDis : counts[id]}
        <button class="seg-btn" class:on={filter === id} class:hot={id === 'issues' && n > 0} aria-pressed={filter === id} onclick={() => (filter = id)}>
          {lbl}<span class="cnt">{n}</span>
        </button>
      {/each}
      {#if ['down', 'errors', 'cert'].includes(filter)}
        <button class="seg-btn on" onclick={() => (filter = 'all')} title="Clear filter">
          {filter === 'down' ? 'Upstream down' : filter === 'errors' ? '5xx errors' : 'Cert expiring'}<X size={12} />
        </button>
      {/if}
    </div>
    <button class="ghost" onclick={load} disabled={loading}><RefreshCw size={14} class={loading ? 'spin' : ''} /> {loading ? 'Refreshing…' : 'Refresh'}</button>
    <button disabled={!data.caddyfile_available} title={data.caddyfile_available ? 'Add a site block' : 'Caddyfile not available'} onclick={() => (adding = true)}><Plus size={15} /> Add site</button>
  </div>

  <!-- svelte-ignore a11y_no_noninteractive_tabindex (scrollable region must be keyboard-reachable) -->
  <div class="panel table" role="region" aria-label="Sites" tabindex="0">
    <table class="sites-tbl">
      <colgroup>
        <col class="w-st" /><col class="w-site" /><col class="w-route" /><col class="w-up" /><col class="w-tr" /><col class="w-cert" /><col class="w-act" />
      </colgroup>
      <thead>
        <tr>
          {#snippet sortTh(key, label, cls = '')}
            <th scope="col" class={cls} aria-sort={ariaSort(key)}>
              <button type="button" class="sort" {...{ 'aria-description': 'Sortable' }} onclick={() => sortBy(key)}>
                {#if label}{label}{:else}<span class="sr">Health</span><span class="st ok hdr-dot" aria-hidden="true"></span>{/if}
                <span class="sort-ico" aria-hidden="true">{#if sort.key === key && sort.dir === 'desc'}<ChevronDown size={12} />{:else}<ChevronUp size={12} />{/if}</span>
              </button>
            </th>
          {/snippet}
          {@render sortTh('status', '', 'c-st')}
          {@render sortTh('name', 'Site', 'c-site')}
          <th scope="col" class="c-route">Routes to</th>
          {@render sortTh('uptime', 'Uptime 24h', 'c-up')}
          {@render sortTh('traffic', 'Traffic', 'c-tr num')}
          {@render sortTh('cert', 'Cert', 'c-cert num')}
          <th scope="col" class="c-act"><span class="sr">Actions</span></th>
        </tr>
      </thead>
      {#if visible.pinned.length}
        <tbody class="pinned">
          <tr class="group"><th scope="rowgroup" colspan="7">Catch-all &amp; wildcards</th></tr>
          {#each visible.pinned as r (r.key)}{@render siteRow(r)}{/each}
        </tbody>
      {/if}
      <tbody>
        {#if visible.pinned.length && (visible.rest.length || disabledRows.length)}
          <tr class="group"><th scope="rowgroup" colspan="7">Sites</th></tr>
        {/if}
        {#each visible.rest as r (r.key)}{@render siteRow(r)}{/each}
        {#each disabledRows as d (d.hosts.join(','))}
          {@const [pre, suf] = splitHost(d.hosts[0], base)}
          <tr class="disabled-row">
            <td class="c-st"><span class="st off" role="img" aria-label="Disabled" title="Disabled"></span></td>
            <td class="c-site">
              <div class="site-line">
                <span class="host truncate"><span class="sub">{pre}</span><span class="dom">{suf}</span></span>
                {#if d.hosts.length > 1}<span class="more" title={d.hosts.slice(1).join('\n')}>+{d.hosts.length - 1}</span>{/if}
                <span class="tag"><PauseCircle size={10} />Disabled</span>
              </div>
            </td>
            <td class="c-route faint small">Commented out in the Caddyfile</td>
            <td class="c-up"></td><td class="c-tr"></td><td class="c-cert"></td>
            <td class="c-act">
              <div class="acts">
                <button class="ghost small-btn" disabled={toggling === d.hosts[0]} onclick={() => enableSite(d)}>
                  <PlayCircle size={13} /> {toggling === d.hosts[0] ? 'Enabling…' : 'Enable'}
                </button>
              </div>
            </td>
          </tr>
        {/each}
        {#if !visible.pinned.length && !visible.rest.length && !disabledRows.length}
          <tr><td colspan="7"><div class="empty"><Search size={22} />{#if filter === 'issues' && !q}{#if checking.size || certChecking.size}No issues found yet. Still checking {checking.size + certChecking.size}…{:else if counts.unknown}No issues found, but {counts.unknown} {counts.unknown === 1 ? 'site' : 'sites'} could not be checked.{:else}No issues. Everything looks healthy.{/if}{:else}No sites match.{/if}</div></td></tr>
        {/if}
      </tbody>
    </table>
  </div>
  <div class="sr" role="status">{sortMsg}</div>

  <details class="srv">
    <summary><ChevronRight size={14} class="chev" /><Server size={13} /> Server info</summary>
    <div class="srv-grid">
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
    </div>
  </details>
{/if}

<div class="act-pop" popover="auto" role="group" bind:this={actPop} ontoggle={onActToggle} aria-label={actSite ? `Actions for ${actSite.hosts[0]}` : 'Site actions'}>
  {#if actSite}
    {@const s = actSite}
    <button type="button" disabled={!editable(s)} title={s.remove_blocked ?? ''} onclick={() => act((x) => (editing = x))}><Pencil size={14} /> Edit</button>
    {#if onopenlogs && linkable(s.hosts[0])}
      <button type="button" onclick={() => act((x) => onopenlogs(x.hosts[0]))}><ScrollText size={14} /> View logs</button>
    {/if}
    <button type="button" disabled={!editable(s) || toggling === s.hosts[0]} title={s.remove_blocked ?? 'Comment out the block; re-enable anytime'} onclick={() => act(disableSite)}><PauseCircle size={14} /> Pause site</button>
    <hr aria-hidden="true" />
    <button type="button" class="danger-item" disabled={!editable(s)} title={s.remove_blocked ?? ''} onclick={() => act((x) => (removing = x))}><Trash2 size={14} /> Remove…</button>
  {/if}
</div>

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
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .faint { color: var(--faint); }
  .bad-t { color: var(--bad); }
  .warn-t { color: var(--warn); }

  /* Summary line */
  .summary { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 14px; margin-bottom: 14px; color: var(--muted); font-size: 13.5px; }
  .summary b { color: var(--text); font-variant-numeric: tabular-nums; font-weight: 600; }
  .summary .sep { width: 1px; height: 14px; background: var(--border-strong); }
  .sum-ok { display: inline-flex; align-items: center; gap: 7px; }
  .sum-btn { background: transparent; border: 1px solid transparent; box-shadow: none; color: var(--muted); font-weight: 400; font-size: 13.5px; padding: 2px 8px; margin: -3px -8px; gap: 6px; }
  .sum-btn:hover:not(:disabled) { background: var(--panel2); }
  .sum-btn:disabled { opacity: 1; cursor: default; }
  .sum-btn:disabled:hover { background: transparent; }
  .sum-btn.warn, .sum-btn.warn b { color: var(--warn); }
  .sum-btn.bad, .sum-btn.bad b { color: var(--bad); }
  .sum-btn.sel { border-color: var(--border-strong); background: var(--panel2); }

  /* Toolbar */
  .toolbar { display: flex; gap: 8px; margin-bottom: 12px; flex-wrap: wrap; align-items: center; }
  .search { flex: 1; min-width: 220px; position: relative; display: flex; align-items: center; }
  .search :global(svg) { position: absolute; left: 11px; color: var(--faint); pointer-events: none; }
  .search input { padding-left: 34px; }
  .seg { display: inline-flex; flex-wrap: wrap; background: var(--panel); border: 1px solid var(--border); border-radius: 8px; padding: 2px; gap: 2px; }
  .seg-btn { border: 0; background: transparent; color: var(--muted); padding: 4px 9px; font-size: 12.5px; font-weight: 500; border-radius: 6px; box-shadow: none; gap: 6px; }
  .seg-btn:hover { color: var(--text); background: var(--panel2); }
  .seg-btn.on { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .cnt { font-size: 11px; font-variant-numeric: tabular-nums; color: var(--faint); font-weight: 500; }
  .seg-btn.on .cnt { color: inherit; opacity: .75; }
  .seg-btn.hot .cnt { color: var(--warn); font-weight: 700; }

  /* Table */
  .table { padding: 0; overflow-x: auto; }
  .sites-tbl { table-layout: fixed; width: 100%; min-width: 640px; }
  .w-st { width: 38px; }
  .w-site { width: 30%; }
  .w-route { width: 32%; }
  .w-up { width: 172px; }
  .w-tr { width: 104px; }
  .w-cert { width: 62px; }
  .w-act { width: 104px; }
  .sites-tbl th, .sites-tbl td { padding: 0 10px; height: 42px; vertical-align: middle; white-space: nowrap; overflow: hidden; }
  .sites-tbl thead th { height: 36px; }
  .sites-tbl th:has(> .sort) { padding: 0; }
  .sites-tbl .num { text-align: right; }
  .c-st { padding-right: 0 !important; text-align: center; }
  .sort {
    width: 100%; height: 100%; min-height: 36px; justify-content: flex-start; padding: 0 10px; gap: 4px; background: transparent; border: 0; box-shadow: none; border-radius: 0;
    color: inherit; font: inherit; letter-spacing: inherit; text-transform: inherit;
  }
  .num .sort { justify-content: flex-end; }
  .c-st .sort { justify-content: center; padding: 0; }
  .sort:hover { background: var(--panel3); color: var(--text); }
  .sort:focus-visible { outline-offset: -2px; }
  .sort-ico { display: inline-flex; opacity: 0; }
  .sort:hover .sort-ico { opacity: .5; }
  th[aria-sort] .sort { color: var(--text); }
  th[aria-sort] .sort-ico { opacity: 1; color: var(--accent); }
  .c-st .sort-ico { display: none; }
  .hdr-dot { opacity: .6; background: var(--faint); }
  th[aria-sort] .hdr-dot { opacity: 1; box-shadow: 0 0 0 3px var(--accent-soft); background: var(--accent); }

  tr.group th { height: 28px; background: var(--panel); color: var(--faint); font-size: 10.5px; padding: 0 14px; border-bottom: 1px solid var(--border); position: static; }
  tbody.pinned tr:last-child td { border-bottom: 1px solid var(--border-strong); }
  tr.site.clickable { cursor: pointer; }
  tr.removing { animation: dissolving 1.6s ease-in-out infinite; pointer-events: none; }
  @keyframes dissolving {
    0%, 100% { opacity: .55; filter: blur(0) grayscale(.6); }
    50% { opacity: .3; filter: blur(1.5px) grayscale(1); }
  }

  /* Status dot */
  .st { display: inline-block; width: 9px; height: 9px; border-radius: 50%; background: var(--faint); vertical-align: middle; flex: none; }
  .st.ok { background: var(--good); }
  .st.warn { background: var(--warn); box-shadow: 0 0 0 3px var(--warn-bg); }
  .st.bad { background: var(--bad); box-shadow: 0 0 0 3px var(--bad-bg); }
  .st.unknown { background: transparent; border: 1.5px solid var(--faint); }
  .st.pending { animation: pulse 1s ease-in-out infinite; }
  .st.off { background: transparent; border: 1.5px dashed var(--faint); }
  @keyframes pulse { 50% { opacity: .3; } }

  /* Site cell */
  .site-line, .route-line { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .truncate { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .host { display: inline-flex; align-items: center; gap: 5px; min-width: 0; color: var(--text); font-size: 13.5px; }
  .site-line > .host { min-width: min(9ch, 100%); }
  .host .sub { font-weight: 600; }
  .host .dom { color: var(--faint); }
  .host :global(svg) { flex: none; color: var(--faint); opacity: 0; transition: opacity .12s; }
  .host:hover :global(svg), .host:focus-visible :global(svg) { opacity: 1; }
  .more { flex: none; font-size: 11px; color: var(--muted); background: var(--panel2); border: 1px solid var(--border); border-radius: 5px; padding: 0 5px; line-height: 16px; }
  .tag { flex: none; display: inline-flex; align-items: center; gap: 3px; font-size: 10.5px; font-weight: 600; line-height: 16px; padding: 0 5px; border-radius: 5px; color: var(--muted); background: var(--panel2); }
  .b-lan { background: rgba(14, 165, 233, .13); color: #0284c7; }
  :global([data-theme='dark']) .b-lan { color: #38bdf8; }
  .b-auth { background: rgba(139, 92, 246, .13); color: #7c3aed; }
  :global([data-theme='dark']) .b-auth { color: #a78bfa; }
  .b-warn { background: var(--warn-bg); color: var(--warn); }

  /* Routes-to cell */
  .route-line { color: var(--muted); }
  .route-line .mono { color: var(--text); opacity: .85; }
  .route-line :global(.r-ico) { flex: none; color: var(--faint); }
  .route-line .small { flex: none; }
  .also { flex: none; font-size: 11px; color: var(--faint); }

  /* Uptime cell */
  .hist { display: flex; align-items: center; gap: 7px; }
  .bars { display: inline-flex; gap: 1.5px; align-items: center; height: 12px; }
  .bar { width: 3px; height: 12px; border-radius: 1px; background: var(--border); }
  .bar.up { background: var(--good); opacity: .75; }
  .bar.part { background: var(--warn); }
  .bar.down { background: var(--bad); }
  .pct { font-size: 12px; font-variant-numeric: tabular-nums; color: var(--muted); }
  .pct.warn-t { color: var(--warn); }
  .pct.bad-t { color: var(--bad); }

  /* Traffic + cert */
  .req { font-variant-numeric: tabular-nums; color: var(--text); font-size: 13px; }
  .err5 { display: block; font-size: 11px; line-height: 1.1; color: var(--bad); font-variant-numeric: tabular-nums; }
  .cert { font-size: 12.5px; font-variant-numeric: tabular-nums; color: var(--faint); }
  .cert.warn { color: var(--warn); font-weight: 600; }
  .cert.bad { color: var(--bad); font-weight: 700; }

  /* Actions: revealed on row hover/focus where hover exists */
  .acts { display: flex; gap: 2px; justify-content: flex-end; }
  .icon-only { padding: 5px 7px; border-color: transparent; background: transparent; }
  .icon-only:hover:not(:disabled) { border-color: var(--border-strong); }
  @media (hover: hover) {
    tr.site .acts { opacity: 0; transition: opacity .1s; }
    tr.site:hover .acts, tr.site:focus-within .acts, tr.site .acts:has([aria-expanded='true']) { opacity: 1; }
  }
  tr.disabled-row td { opacity: .7; }
  tr.disabled-row td.c-act { opacity: 1; }

  /* Actions popover */
  .act-pop {
    margin: 0; padding: 4px; min-width: 168px; border: 1px solid var(--border-strong); border-radius: 9px;
    background: var(--panel); color: var(--text); box-shadow: var(--shadow-lg);
  }
  .act-pop:popover-open { display: flex; flex-direction: column; }
  @supports (position-area: block-end) {
    .act-pop { position-anchor: --site-actions; inset: auto; margin-top: 4px; position-area: block-end span-inline-start; position-try-fallbacks: flip-block, flip-inline, flip-block flip-inline; }
  }
  @supports not (position-area: block-end) {
    .act-pop { position: fixed; inset: auto; }
  }
  .act-pop button {
    justify-content: flex-start; gap: 9px; width: 100%; padding: 7px 10px; border: 0; border-radius: 6px; box-shadow: none;
    background: transparent; color: var(--text); font-weight: 500; font-size: 13px;
  }
  .act-pop button:hover:not(:disabled) { background: var(--panel2); }
  .act-pop button :global(svg) { color: var(--muted); }
  .act-pop .danger-item, .act-pop .danger-item :global(svg) { color: var(--bad); }
  .act-pop .danger-item:hover:not(:disabled) { background: var(--bad-bg); }
  .act-pop hr { border: 0; border-top: 1px solid var(--border); margin: 4px 2px; }

  /* Server info */
  .srv { margin-top: 18px; }
  .srv summary { display: inline-flex; align-items: center; gap: 6px; cursor: pointer; color: var(--muted); font-size: 12.5px; font-weight: 600; list-style: none; padding: 4px 2px; }
  .srv summary::-webkit-details-marker { display: none; }
  .srv summary:hover { color: var(--text); }
  .srv :global(.chev) { transition: transform .15s; }
  .srv[open] :global(.chev) { transform: rotate(90deg); }
  .srv-grid { display: grid; grid-template-columns: 2fr 1fr; gap: 12px; margin-top: 10px; }
  @media (max-width: 900px) { .srv-grid { grid-template-columns: 1fr; } }
  .eyebrow:not(:first-child) { margin-top: 18px; }
  .row { margin: 6px 0; display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }

  /* Narrow screens: drop the secondary columns first. Columns collapse to zero width rather than
     display:none, so the colspan'd group rows keep lining up with the remaining cells. */
  @media (max-width: 1240px) { .w-tr { width: 0; } .c-tr { padding: 0 !important; visibility: hidden; } }
  @media (max-width: 1080px) { .w-up { width: 0; } .c-up { padding: 0 !important; visibility: hidden; } .w-site { width: 40%; } }
  /* Below ~700px the table keeps Site, Routes to and Cert and scrolls horizontally (min-width). */
</style>
