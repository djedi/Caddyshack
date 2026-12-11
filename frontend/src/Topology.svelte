<script>
  import { api } from './lib/api.js';
  import SiteEditor from './SiteEditor.svelte';
  import {
    RefreshCw, Search, Shield, KeyRound, FolderOpen, CornerUpRight,
    Server, Box, Globe, Pencil, ScrollText, ExternalLink, LoaderCircle,
    CircleAlert, ArrowRight, Network, Activity,
  } from '@lucide/svelte';

  let { onchanged, onopenlogs } = $props();

  let data = $state(null);
  let error = $state('');
  let loading = $state(false);
  let q = $state('');
  let groupFilter = $state('all');
  let selectedTarget = $state(null);
  let editing = $state(null);

  async function load() {
    loading = true;
    error = '';
    try {
      data = await api('/caddy/overview');
    } catch (e) {
      error = e.message;
    } finally {
      loading = false;
    }
  }
  load();

  function dialHost(dial) {
    const d = dial.includes('://') ? dial.split('://')[1] : dial;
    if (d.startsWith('[')) return d.slice(1, d.indexOf(']'));
    return d.split(':')[0];
  }

  function isIp(h) {
    return /^(\d{1,3}\.){3}\d{1,3}$/.test(h) || h.includes(':');
  }

  function matchContainer(host, containers) {
    return containers.find((c) => c.name === host || (c.aliases ?? []).includes(host) || c.ip === host);
  }

  // Classify each site into target nodes and network/category groups.
  const topology = $derived.by(() => {
    const sites = data?.sites ?? [];
    const containers = data?.containers ?? [];
    const history = data?.history ?? {};

    const groups = new Map(); // groupId -> { id, label, kind, targets: Map<targetId, target> }
    const ensureGroup = (id, label, kind) => {
      if (!groups.has(id)) groups.set(id, { id, label, kind, targets: new Map() });
      return groups.get(id);
    };

    const siteEntries = sites.map((s) => {
      const host = s.hosts[0];
      const badges = s.badges ?? [];
      const targetRefs = [];

      if (s.upstreams.length > 0) {
        for (const u of s.upstreams) {
          const dh = dialHost(u.dial);
          const container = matchContainer(dh, containers);
          const hist = history[u.dial];
          const isDown = u.down_since != null;
          let gId, gLabel, gKind, tId, tLabel, tSub;
          if (container) {
            const net = (container.networks ?? [])[0] || 'docker';
            gId = `net:${net}`;
            gLabel = net;
            gKind = 'network';
            tId = `ctr:${container.name}`;
            tLabel = container.name;
            tSub = container.image;
          } else if (isIp(dh)) {
            gId = 'lan';
            gLabel = 'Host / LAN IPs';
            gKind = 'lan';
            tId = `ip:${dh}`;
            tLabel = dh;
            tSub = 'Host / LAN upstream';
          } else {
            gId = 'external';
            gLabel = 'External / Other';
            gKind = 'external';
            tId = `ext:${dh}`;
            tLabel = dh;
            tSub = 'Remote upstream';
          }
          const grp = ensureGroup(gId, gLabel, gKind);
          if (!grp.targets.has(tId)) {
            grp.targets.set(tId, { id: tId, label: tLabel, sub: tSub, groupId: gId, sites: [], dials: new Set(), down: false });
          }
          const tgt = grp.targets.get(tId);
          tgt.dials.add(u.dial);
          if (isDown) tgt.down = true;
          if (!tgt.sites.includes(host)) tgt.sites.push(host);
          targetRefs.push({ groupId: gId, targetId: tId, dial: u.dial, down: isDown, uptime: hist?.uptime_pct });
        }
      } else {
        const isStatic = badges.includes('static');
        const isRedir = badges.includes('redirect');
        const gId = 'builtin';
        const grp = ensureGroup(gId, 'Static & Built-in', 'builtin');
        const rootH = s.handlers.find((h) => h.kind === 'root' || h.kind === 'file_server');
        const redirH = s.handlers.find((h) => h.kind === 'static_response');
        const tId = isStatic ? `static:${rootH?.detail || host}` : isRedir ? `redir:${host}` : `builtin:${host}`;
        const tLabel = isStatic ? (rootH?.detail || 'file_server') : isRedir ? (redirH?.detail || 'redirect') : (s.handlers[0]?.kind || 'handler');
        const tSub = isStatic ? 'Static files' : isRedir ? 'HTTP redirect' : 'Built-in response';
        if (!grp.targets.has(tId)) {
          grp.targets.set(tId, { id: tId, label: tLabel, sub: tSub, groupId: gId, sites: [], dials: new Set(), down: false });
        }
        grp.targets.get(tId).sites.push(host);
        targetRefs.push({ groupId: gId, targetId: tId, dial: tLabel, down: false });
      }

      const anyDown = s.upstreams.some((u) => u.down_since != null);
      return { site: s, host, badges, targetRefs, anyDown };
    });

    const groupList = [...groups.values()]
      .map((g) => ({
        ...g,
        targets: [...g.targets.values()].sort((a, b) => a.label.localeCompare(b.label)),
      }))
      .sort((a, b) => {
        const order = { network: 0, lan: 1, external: 2, builtin: 3 };
        return (order[a.kind] ?? 9) - (order[b.kind] ?? 9) || a.label.localeCompare(b.label);
      });

    return { siteEntries, groupList };
  });

  const filteredSites = $derived(
    topology.siteEntries.filter((e) => {
      if (selectedTarget && !e.targetRefs.some((r) => r.targetId === selectedTarget)) return false;
      if (groupFilter === 'lan_only' && !e.badges.includes('lan_only')) return false;
      else if (groupFilter === 'auth' && !e.badges.includes('auth')) return false;
      else if (groupFilter !== 'all' && groupFilter !== 'lan_only' && groupFilter !== 'auth') {
        if (!e.targetRefs.some((r) => r.groupId === groupFilter)) return false;
      }
      if (!q) return true;
      const needle = q.toLowerCase();
      return (
        e.site.hosts.some((h) => h.toLowerCase().includes(needle)) ||
        e.targetRefs.some((r) => r.dial.toLowerCase().includes(needle) || r.targetId.toLowerCase().includes(needle))
      );
    }),
  );

  const visibleTargetIds = $derived(new Set(filteredSites.flatMap((e) => e.targetRefs.map((r) => r.targetId))));
  const filteredGroups = $derived(
    topology.groupList
      .map((g) => ({ ...g, targets: g.targets.filter((t) => visibleTargetIds.has(t.id)) }))
      .filter((g) => g.targets.length > 0),
  );

  const linkable = (h) => h.includes('.') && !h.includes('*') && !h.includes('{') && !h.startsWith('(');
</script>

{#if error}
  <div class="notice err"><CircleAlert size={16} /><span>{error}</span> <button class="ghost small-btn" onclick={load}>Retry</button></div>
{:else if !data}
  <div class="panel empty"><LoaderCircle size={22} class="spin" />Building topology…</div>
{:else}
  <div class="toolbar">
    <div class="search"><Search size={15} /><input placeholder="Filter domains, containers, IPs…" bind:value={q} /></div>
    <div class="chips">
      <button class="chip" class:on={groupFilter === 'all'} onclick={() => { groupFilter = 'all'; selectedTarget = null; }}>All ({topology.siteEntries.length})</button>
      {#each topology.groupList as g}
        <button class="chip" class:on={groupFilter === g.id} onclick={() => { groupFilter = g.id; selectedTarget = null; }}>
          {g.label}
        </button>
      {/each}
      <button class="chip" class:on={groupFilter === 'lan_only'} onclick={() => { groupFilter = 'lan_only'; selectedTarget = null; }}><Shield size={11} /> LAN only</button>
      <button class="chip" class:on={groupFilter === 'auth'} onclick={() => { groupFilter = 'auth'; selectedTarget = null; }}><KeyRound size={11} /> Auth</button>
    </div>
    <button class="ghost" onclick={load} disabled={loading}><RefreshCw size={14} class={loading ? 'spin' : ''} /> Refresh</button>
  </div>

  {#if selectedTarget}
    <div class="sel-bar">
      <span>Filtering by target <b class="mono">{selectedTarget.replace(/^[a-z]+:/, '')}</b> ({filteredSites.length} site{filteredSites.length === 1 ? '' : 's'})</span>
      <button class="ghost small-btn" onclick={() => (selectedTarget = null)}>Show all</button>
    </div>
  {/if}

  <div class="map">
    <section class="col">
      <div class="col-head">
        <Globe size={14} /> <span>Domains</span> <span class="count">{filteredSites.length}</span>
      </div>
      <div class="nodes">
        {#each filteredSites as e (e.site.server + '|' + e.site.hosts.join(','))}
          <div class="node site-node" class:down={e.anyDown}>
            <div class="node-top">
              <span class="dot" class:up={!e.anyDown} class:down={e.anyDown}></span>
              <span class="mono name" title={e.site.hosts.join(', ')}>{e.host}</span>
              <div class="node-acts">
                {#if linkable(e.host)}
                  <a class="icon-link" href="https://{e.host}" target="_blank" rel="noreferrer" title="Open site"><ExternalLink size={12} /></a>
                {/if}
                {#if onopenlogs && linkable(e.host)}
                  <button class="ghost icon-btn" title="View logs" onclick={() => onopenlogs(e.host)}><ScrollText size={12} /></button>
                {/if}
                {#if !e.site.remove_blocked}
                  <button class="ghost icon-btn" title="Edit site" onclick={() => (editing = e.site)}><Pencil size={12} /></button>
                {/if}
              </div>
            </div>
            <div class="node-meta">
              {#if e.badges.includes('lan_only')}<span class="pill b-lan"><Shield size={10} /> LAN</span>{/if}
              {#if e.badges.includes('auth')}<span class="pill b-auth"><KeyRound size={10} /> Auth</span>{/if}
              {#if e.badges.includes('static')}<span class="pill"><FolderOpen size={10} /> Static</span>{/if}
              {#if e.badges.includes('redirect')}<span class="pill"><CornerUpRight size={10} /> Redirect</span>{/if}
              {#if data.traffic?.[e.host.toLowerCase()]}
                {@const tr = data.traffic[e.host.toLowerCase()]}
                <span class="pill mono"><Activity size={10} /> {tr.requests}</span>
                {#if tr.errors_5xx > 0}<span class="pill bad mono">{tr.errors_5xx} 5xx</span>{/if}
              {/if}
              {#each e.targetRefs as r}
                <button
                  class="dial-tag mono"
                  class:down={r.down}
                  onclick={() => (selectedTarget = selectedTarget === r.targetId ? null : r.targetId)}
                  title="Click to highlight this target"
                >
                  <ArrowRight size={10} /> {r.dial}
                </button>
              {/each}
            </div>
          </div>
        {:else}
          <div class="panel empty small">No matching domains.</div>
        {/each}
      </div>
    </section>

    <section class="hub">
      <div class="panel hub-card">
        <div class="hub-icon"><Server size={22} /></div>
        <div class="hub-title">Caddy Proxy</div>
        <div class="muted small">{data.servers.length} server{data.servers.length === 1 ? '' : 's'} · {topology.siteEntries.length} sites</div>
        <div class="hub-stats">
          {#each data.servers as srv}
            <div class="hub-row mono small"><span>{srv.name}</span><span class="muted">{srv.listen.join(', ')}</span></div>
          {/each}
        </div>
        <div class="hub-nets">
          <div class="eyebrow" style="margin-bottom:6px"><Network size={11} /> Networks</div>
          {#each topology.groupList.filter((g) => g.kind === 'network') as g}
            <button class="chip small-chip" class:on={groupFilter === g.id} onclick={() => (groupFilter = groupFilter === g.id ? 'all' : g.id)}>
              {g.label} ({g.targets.length})
            </button>
          {/each}
        </div>
      </div>
    </section>

    <section class="col">
      <div class="col-head">
        <Box size={14} /> <span>Upstreams &amp; Targets</span> <span class="count">{visibleTargetIds.size}</span>
      </div>
      <div class="groups">
        {#each filteredGroups as g (g.id)}
          <div class="panel grp-box">
            <div class="grp-head">
              <b>{g.label}</b>
              <span class="count">{g.targets.length}</span>
            </div>
            <div class="tgt-list">
              {#each g.targets as t (t.id)}
                <button
                  class="node tgt-node"
                  class:selected={selectedTarget === t.id}
                  class:down={t.down}
                  onclick={() => (selectedTarget = selectedTarget === t.id ? null : t.id)}
                >
                  <div class="node-top">
                    <span class="dot" class:up={!t.down} class:down={t.down}></span>
                    <span class="mono name">{t.label}</span>
                    <span class="count">{t.sites.length}</span>
                  </div>
                  <div class="muted small mono truncate">{t.sub}</div>
                  {#if t.dials.size > 0 && g.kind !== 'builtin'}
                    <div class="tgt-dials">
                      {#each [...t.dials].slice(0, 6) as d}
                        <span class="pill mono">{d.includes(':') ? ':' + d.split(':').pop() : d}</span>
                      {/each}
                      {#if t.dials.size > 6}<span class="muted small">+{t.dials.size - 6}</span>{/if}
                    </div>
                  {/if}
                </button>
              {/each}
            </div>
          </div>
        {:else}
          <div class="panel empty small">No matching targets.</div>
        {/each}
      </div>
    </section>
  </div>
{/if}

{#if editing}
  <SiteEditor
    site={editing}
    onclose={() => (editing = null)}
    onsaved={() => { editing = null; onchanged?.(); load(); }}
  />
{/if}

<style>
  .toolbar { display: flex; gap: 8px; margin-bottom: 14px; flex-wrap: wrap; align-items: center; }
  .search { flex: 1; min-width: 200px; position: relative; display: flex; align-items: center; }
  .search :global(svg) { position: absolute; left: 11px; color: var(--faint); pointer-events: none; }
  .search input { padding-left: 34px; }
  .chips { display: flex; gap: 5px; flex-wrap: wrap; }
  .chip { display: inline-flex; align-items: center; gap: 4px; padding: 5px 10px; font-size: 12px; font-weight: 500; border-radius: 999px; background: var(--panel); border: 1px solid var(--border); color: var(--muted); box-shadow: none; }
  .chip:hover { color: var(--text); border-color: var(--border-strong); }
  .chip.on { background: var(--accent-soft); color: var(--accent); border-color: var(--accent); font-weight: 600; }
  .sel-bar { display: flex; justify-content: space-between; align-items: center; padding: 8px 12px; margin-bottom: 12px; border-radius: 8px; background: var(--accent-soft); border: 1px solid var(--accent); font-size: 13px; }
  .map { display: grid; grid-template-columns: minmax(0, 1.35fr) 210px minmax(0, 1.15fr); gap: 16px; align-items: start; }
  .col-head { display: flex; align-items: center; gap: 7px; font-weight: 600; font-size: 13px; color: var(--muted); margin-bottom: 10px; text-transform: uppercase; letter-spacing: .04em; }
  .count { background: var(--panel3); color: var(--text); border-radius: 999px; padding: 0 7px; font-size: 11px; font-weight: 600; }
  .nodes { display: flex; flex-direction: column; gap: 8px; }
  .node { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 10px 12px; text-align: left; width: 100%; box-shadow: none; transition: border-color .12s, background .12s; }
  .node.down { border-color: var(--bad); background: var(--bad-bg); }
  .node-top { display: flex; align-items: center; gap: 7px; }
  .name { font-weight: 600; font-size: 13px; color: var(--text); flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .node-acts { display: flex; align-items: center; gap: 2px; opacity: .7; }
  .site-node:hover .node-acts { opacity: 1; }
  .icon-link { display: inline-flex; padding: 4px; color: var(--muted); border-radius: 6px; }
  .icon-link:hover { color: var(--text); background: var(--panel2); }
  .node-meta { display: flex; flex-wrap: wrap; gap: 5px; margin-top: 6px; align-items: center; }
  .dial-tag { display: inline-flex; align-items: center; gap: 3px; padding: 2px 7px; border-radius: 6px; font-size: 11.5px; background: var(--panel2); border: 1px solid var(--border); color: var(--muted); box-shadow: none; }
  .dial-tag:hover { color: var(--text); border-color: var(--accent); }
  .dial-tag.down { color: var(--bad); border-color: var(--bad); }
  .hub { position: sticky; top: 20px; }
  .hub-card { text-align: center; display: flex; flex-direction: column; align-items: center; gap: 6px; border: 1.5px solid var(--accent); }
  .hub-icon { width: 42px; height: 42px; border-radius: 12px; display: grid; place-items: center; background: var(--accent-soft); color: var(--accent); }
  .hub-title { font-weight: 700; font-size: 15px; }
  .hub-stats { width: 100%; margin-top: 8px; padding-top: 8px; border-top: 1px solid var(--border); display: flex; flex-direction: column; gap: 4px; }
  .hub-row { display: flex; justify-content: space-between; gap: 6px; }
  .hub-nets { width: 100%; margin-top: 8px; padding-top: 8px; border-top: 1px solid var(--border); display: flex; flex-direction: column; gap: 5px; align-items: stretch; }
  .small-chip { justify-content: center; }
  .groups { display: flex; flex-direction: column; gap: 12px; }
  .grp-box { padding: 12px; }
  .grp-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; font-size: 13px; }
  .tgt-list { display: flex; flex-direction: column; gap: 7px; }
  .tgt-node { cursor: pointer; background: var(--panel2); }
  .tgt-node:hover { border-color: var(--accent); }
  .tgt-node.selected { border-color: var(--accent); background: var(--accent-soft); }
  .tgt-dials { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 6px; }
  .truncate { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--faint); flex-shrink: 0; }
  .dot.up { background: var(--good); box-shadow: 0 0 0 3px var(--good-bg); }
  .dot.down { background: var(--bad); box-shadow: 0 0 0 3px var(--bad-bg); }
  .b-lan { background: rgba(14, 165, 233, .13); color: #0284c7; }
  :global([data-theme='dark']) .b-lan { color: #38bdf8; }
  .b-auth { background: rgba(139, 92, 246, .13); color: #7c3aed; }
  :global([data-theme='dark']) .b-auth { color: #a78bfa; }
  @media (max-width: 980px) {
    .map { grid-template-columns: 1fr; }
    .hub { position: static; order: -1; }
  }
</style>
