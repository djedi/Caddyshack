<script>
  import { api, fmtAgo, fmtDate } from './lib/api.js';
  import RemoveDialog from './lib/RemoveDialog.svelte';
  import SiteEditor from './SiteEditor.svelte';
  import {
    RefreshCw, CircleX, TriangleAlert, Info, CircleCheck, CircleAlert,
    X, LoaderCircle, ShieldCheck, BellOff, Bell, Clock, ChevronDown, ChevronRight,
  } from '@lucide/svelte';

  const ICONS = { error: CircleX, warn: TriangleAlert, info: Info };
  const KIND_LABELS = {
    container_missing: 'Container missing',
    container_stopped: 'Container stopped',
    container_wrong_network: 'Wrong network',
    stale_netns: 'Stale network namespace',
    upstream_down: 'Upstream down',
    dns_mismatch: 'DNS mismatch',
    dns_unresolvable: 'DNS unresolvable',
    cert_missing: 'Cert missing',
    cert_expiring: 'Cert expiring',
    cert_hostname_mismatch: 'Cert mismatch',
    acme_failure: 'ACME failure',
    orphan_container: 'Orphan container',
  };

  let { onchanged, onloaded, healthVersion = 0 } = $props();

  const SEVERITIES = [
    ['error', 'Errors', 'bad'],
    ['warn', 'Warnings', 'warn'],
    ['info', 'Info', ''],
  ];

  let data = $state(null);
  let error = $state('');
  let notice = $state(null); // { text, err }
  let refreshing = $state(false);
  let removing = $state(null);
  let editing = $state(null);
  let confirmDns = $state(null); // { id, host, ip, label }
  let dnsBusy = $state(false);
  let muteBusy = $state('');
  let restartBusy = $state('');
  let showMuted = $state(false);

  async function load() {
    try {
      data = await api('/problems');
      error = '';
      onloaded?.(data.problems);
    } catch (e) {
      error = e.message;
    }
  }

  $effect(() => {
    healthVersion;
    load();
  });

  async function refresh() {
    refreshing = true;
    try {
      await api('/health/refresh', { method: 'POST' });
      await load();
    } catch (e) {
      error = e.message;
    } finally {
      refreshing = false;
    }
  }

  async function muteSite(host, durationHours = null) {
    muteBusy = host;
    try {
      await api('/problems/mute', { method: 'POST', body: { host, duration_hours: durationHours } });
      notice = { text: durationHours ? `Snoozed ${host} for ${durationHours}h.` : `Muted ${host}.`, err: false };
      await load();
    } catch (e) {
      notice = { text: e.message, err: true };
    } finally {
      muteBusy = '';
    }
  }

  async function unmuteSite(host) {
    muteBusy = host;
    try {
      await api(`/problems/mute/${encodeURIComponent(host)}`, { method: 'DELETE' });
      notice = { text: `Unmuted ${host}.`, err: false };
      await load();
    } catch (e) {
      notice = { text: e.message, err: true };
    } finally {
      muteBusy = '';
    }
  }

  // Group a list of problems by host (or subject when host is null), deduplicating site-level fixes.
  function groupBySite(items) {
    const map = new Map();
    for (const p of items) {
      const key = p.host || p.subject || p.id;
      let g = map.get(key);
      if (!g) {
        g = { key, host: p.host, subject: p.subject, problems: [], fixes: [] };
        map.set(key, g);
      }
      g.problems.push(p);
      for (const f of p.fixes ?? []) {
        const fkey = `${f.action}:${JSON.stringify(f.params)}`;
        if (!g.fixes.some((x) => `${x.action}:${JSON.stringify(x.params)}` === fkey)) {
          g.fixes.push({ ...f, _problem: p });
        }
      }
    }
    return [...map.values()];
  }

  const activeProblems = $derived((data?.problems ?? []).filter((p) => !p.muted));
  const mutedProblems = $derived((data?.problems ?? []).filter((p) => p.muted));
  const mutedList = $derived(data?.muted ?? []);

  const groups = $derived(
    SEVERITIES.map(([key, label, cls]) => {
      const items = activeProblems.filter((p) => p.severity === key);
      return { key, label, cls, items, siteGroups: groupBySite(items) };
    }).filter((g) => g.items.length || g.key !== 'info'),
  );

  async function restartContainer(name) {
    if (!confirm(`Restart Docker container "${name}"?`)) return;
    restartBusy = name;
    notice = null;
    try {
      await api(`/docker/containers/${encodeURIComponent(name)}/restart`, { method: 'POST' });
      notice = { text: `Restarted container ${name}. Re-checking shortly…`, err: false };
      onchanged?.(4000);
    } catch (e) {
      notice = { text: e.message, err: true };
    } finally {
      restartBusy = '';
    }
  }

  function fix(p, f) {
    notice = null;
    if (f.action === 'remove_site') removing = { hosts: [f.params.host] };
    else if (f.action === 'edit_site') editing = { hosts: [f.params.host] };
    else if (f.action === 'set_dns') confirmDns = { id: p.id, host: f.params.host, ip: f.params.ip, provider: f.params.provider, label: f.label };
    else if (f.action === 'restart_container') restartContainer(f.params.container);
  }

  function changed(text, closing) {
    if (closing === 'edit') editing = null;
    else if (closing && removing === closing) removing = null;
    notice = { text, err: false };
    onchanged?.(3000);
  }

  async function runDns() {
    const c = confirmDns;
    dnsBusy = true;
    try {
      const r = await api('/dns/fix', { method: 'POST', body: { host: c.host, ...(c.ip ? { ip: c.ip } : {}) } });
      notice = { text: `Set A record for ${c.host} via ${r.provider}. Re-checking in 5 seconds…`, err: false };
      confirmDns = null;
      onchanged?.(5000);
    } catch (e) {
      notice = { text: e.message, err: true };
      confirmDns = null;
    } finally {
      dnsBusy = false;
    }
  }
</script>

<div class="head">
  <div class="muted small">{data?.checked_at ? `Last checked ${fmtDate(data.checked_at)}` : 'Not checked yet'}</div>
  <button class="ghost" disabled={refreshing} onclick={refresh}><RefreshCw size={14} class={refreshing ? 'spin' : ''} /> {refreshing ? 'Checking…' : 'Check now'}</button>
</div>

{#if notice}
  <div class="notice" class:err={notice.err}>
    {#if notice.err}<CircleAlert size={16} />{:else}<CircleCheck size={16} />{/if}
    <span>{notice.text}</span>
    <button class="ghost icon-btn" aria-label="Dismiss" onclick={() => (notice = null)}><X size={14} /></button>
  </div>
{/if}

{#if error}
  <div class="notice err"><CircleAlert size={16} /><span>{error}</span> <button class="ghost small-btn" onclick={load}>Retry</button></div>
{:else if !data}
  <div class="panel empty"><LoaderCircle size={22} class="spin" />Loading…</div>
{:else}
  {#if data.poll_error}
    <div class="banner warn"><TriangleAlert size={16} /><span>
      Health check failed: {data.poll_error}.
      {data.checked_at ? `Showing results from ${fmtDate(data.checked_at)}.` : 'No results yet.'}
    </span></div>
  {:else if !data.checked_at}
    <div class="banner warn"><TriangleAlert size={16} /><span>The first health check hasn't completed yet.</span></div>
  {/if}
  {#if data.network_warning}
    <div class="banner warn"><TriangleAlert size={16} /><span>{data.network_warning}</span></div>
  {/if}
  {#if data.log_error}
    <div class="banner warn"><TriangleAlert size={16} /><span>ACME/certificate failures were not checked: {data.log_error}</span></div>
  {/if}
  {#if data.docker_error}
    <div class="banner muted"><Info size={16} /><span>Docker unavailable: {data.docker_error}</span></div>
  {/if}

  <section class="stats">
    {#each groups as g}
      {@const Icon = ICONS[g.key]}
      <div class="panel stat">
        <div class="top">{g.label}<span class="ico {g.items.length ? g.cls || 'accent' : ''}"><Icon size={15} /></span></div>
        <div class="n {g.items.length ? g.cls : ''}">{g.items.length}</div>
      </div>
    {/each}
    {#if mutedList.length > 0}
      <button class="panel stat" onclick={() => (showMuted = !showMuted)} title="Toggle muted sites">
        <div class="top">Muted<span class="ico"><BellOff size={15} /></span></div>
        <div class="n muted">{mutedList.length}</div>
      </button>
    {/if}
  </section>

  {#if activeProblems.length === 0 && data.checked_at && !data.poll_error}
    <div class="panel empty">
      <ShieldCheck size={30} />
      <b>All clear</b>
      {mutedProblems.length ? `${mutedProblems.length} muted problem(s) hidden below.` : data.log_error ? 'No problems found in the checks that ran.' : 'No problems found.'}
    </div>
  {:else if activeProblems.length === 0}
    <div class="panel empty">No problems to show until a health check succeeds.</div>
  {:else}
    {#each groups as g}
      {#if g.siteGroups.length}
        <h3 class="eyebrow">
          {g.label}
          <span class="count">{g.items.length}</span>
          {#if g.siteGroups.length !== g.items.length}
            <span class="muted small" style="text-transform:none;letter-spacing:0">across {g.siteGroups.length} sites</span>
          {/if}
        </h3>
        <div class="panel list">
          {#each g.siteGroups as sg (sg.key)}
            <div class="item {g.cls}">
              <div class="info">
                <div class="site-head">
                  <b class="mono">{sg.host ?? sg.subject}</b>
                  {#if sg.problems.length > 1}<span class="count">{sg.problems.length} issues</span>{/if}
                </div>
                <div class="sub-list">
                  {#each sg.problems as p (p.id)}
                    <div class="sub-row">
                      <span class="pill {g.cls}">{KIND_LABELS[p.kind] ?? p.kind}</span>
                      {#if p.subject && p.subject !== (sg.host ?? sg.subject)}
                        <span class="muted mono small">{p.subject}</span>
                      {/if}
                      <span class="detail">{p.detail}</span>
                      {#if p.since}<span class="muted small">({fmtAgo(p.since)})</span>{/if}
                    </div>
                    {#if confirmDns?.id === p.id}
                      <div class="confirm">
                        Set A record for {confirmDns.host}{confirmDns.ip ? ` to ${confirmDns.ip}` : ''} via {confirmDns.provider ?? 'the configured DNS provider'}?
                        <button class="small-btn" disabled={dnsBusy} onclick={runDns}>{dnsBusy ? 'Setting…' : 'Confirm'}</button>
                        <button class="ghost small-btn" disabled={dnsBusy} onclick={() => (confirmDns = null)}>Cancel</button>
                      </div>
                    {/if}
                  {/each}
                </div>
              </div>
              <div class="fixes">
                {#if sg.host}
                  <button class="ghost small-btn" disabled={muteBusy === sg.host} title="Snooze alerts for this site for 24 hours" onclick={() => muteSite(sg.host, 24)}><Clock size={12} /> 24h</button>
                  <button class="ghost small-btn" disabled={muteBusy === sg.host} title="Mute alerts for this site until unmuted" onclick={() => muteSite(sg.host, null)}><BellOff size={12} /> Mute</button>
                {/if}
                {#each sg.fixes as f}
                  <button
                    class="small-btn"
                    class:danger={f.action === 'remove_site'}
                    class:ghost={f.action !== 'remove_site'}
                    disabled={f.action === 'restart_container' && restartBusy === f.params?.container}
                    onclick={() => fix(f._problem, f)}
                  >{f.action === 'restart_container' && restartBusy === f.params?.container ? 'Restarting…' : f.label}</button>
                {/each}
              </div>
            </div>
          {/each}
        </div>
      {/if}
    {/each}
  {/if}

  {#if mutedList.length > 0}
    <div class="muted-sec">
      <button class="ghost small-btn muted-toggle" onclick={() => (showMuted = !showMuted)}>
        {#if showMuted}<ChevronDown size={14} />{:else}<ChevronRight size={14} />{/if}
        <BellOff size={13} />
        Muted sites <span class="count">{mutedList.length}</span>
      </button>
      {#if showMuted}
        <div class="panel list" style="margin-top:8px">
          {#each mutedList as m (m.host)}
            {@const mProbs = mutedProblems.filter((p) => p.host?.toLowerCase() === m.host.toLowerCase())}
            <div class="item muted-item">
              <div class="info">
                <div class="site-head">
                  <b class="mono">{m.host}</b>
                  <span class="pill">{m.until ? `Snoozed until ${fmtDate(m.until)}` : 'Muted indefinitely'}</span>
                  {#if mProbs.length}<span class="muted small">{mProbs.length} hidden issue(s)</span>{/if}
                </div>
                {#each mProbs as p (p.id)}
                  <div class="sub-row muted small">
                    <span class="pill">{KIND_LABELS[p.kind] ?? p.kind}</span>
                    <span>{p.detail}</span>
                  </div>
                {/each}
              </div>
              <div class="fixes">
                <button class="ghost small-btn" disabled={muteBusy === m.host} onclick={() => unmuteSite(m.host)}><Bell size={12} /> Unmute</button>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
{/if}

{#if removing}
  <RemoveDialog
    site={removing}
    onclose={() => (removing = null)}
    onconfirm={() => (removing = null)}
    onremoved={(hosts, s) => changed(`Removed ${hosts.join(', ')}. Re-checking shortly…`, s)}
    onerror={(msg) => (notice = { text: msg, err: true })}
  />
{/if}
{#if editing}
  <SiteEditor
    site={editing}
    onclose={() => (editing = null)}
    onsaved={(hosts) => changed(`Saved ${hosts.join(', ')}. Re-checking shortly…`, 'edit')}
  />
{/if}

<style>
  .head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 14px; }
  .eyebrow { margin-top: 22px; display: flex; align-items: center; gap: 6px; }
  .count { background: var(--panel3); color: var(--text); border-radius: 999px; padding: 0 7px; font-size: 11px; letter-spacing: 0; font-weight: 600; }
  .list { padding: 0; overflow: hidden; }
  .item { display: flex; justify-content: space-between; gap: 12px; padding: 14px 16px; border-bottom: 1px solid var(--border); border-left: 3px solid var(--border-strong); }
  .item.bad { border-left-color: var(--bad); }
  .item.warn { border-left-color: var(--warn); }
  .item.muted-item { border-left-color: var(--border-strong); opacity: .88; }
  .item:last-child { border-bottom: 0; }
  .info { display: flex; flex-direction: column; gap: 6px; min-width: 0; word-break: break-word; flex: 1; }
  .site-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .sub-list { display: flex; flex-direction: column; gap: 5px; }
  .sub-row { display: flex; align-items: baseline; gap: 7px; flex-wrap: wrap; font-size: 13px; }
  .detail { color: var(--text); }
  .fixes { display: flex; gap: 6px; flex-wrap: wrap; align-items: flex-start; justify-content: flex-end; flex-shrink: 0; }
  .confirm { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; margin-top: 6px; padding: 8px 10px; border-radius: 8px; background: var(--panel2); border: 1px solid var(--border); }
  .muted-sec { margin-top: 22px; }
  .muted-toggle { gap: 6px; }
  .empty b { color: var(--text); font-size: 15px; }
  .empty :global(svg) { color: var(--good); }
  @media (max-width: 760px) { .item { flex-direction: column; } .fixes { justify-content: flex-start; } }
</style>
