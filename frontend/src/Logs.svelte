<script>
  import { api } from './lib/api.js';
  import { RefreshCw, Search, CircleAlert, LoaderCircle, Play, Pause, X, ScrollText } from '@lucide/svelte';

  let { initialHost = '' } = $props();

  let data = $state(null);
  let error = $state('');
  let loading = $state(false);
  let host = $state('');
  let level = $state('');
  let status = $state('');
  let q = $state('');
  let tail = $state(300);
  let live = $state(false);
  let expanded = $state(null);

  $effect(() => {
    if (initialHost) {
      host = initialHost;
      load();
    }
  });

  async function load({ quiet = false } = {}) {
    if (!quiet) loading = true;
    error = '';
    try {
      const p = new URLSearchParams();
      p.set('tail', String(tail));
      if (host) p.set('host', host);
      if (level) p.set('level', level);
      if (status) p.set('status', status);
      if (q) p.set('q', q);
      data = await api(`/caddy/logs?${p.toString()}`);
      if (data.error) error = data.error;
    } catch (e) {
      error = e.message;
    } finally {
      loading = false;
    }
  }
  load();

  $effect(() => {
    if (!live) return;
    const id = setInterval(() => load({ quiet: true }), 3000);
    return () => clearInterval(id);
  });

  function fmtTs(ts) {
    if (!ts) return '—';
    return new Date(ts * 1000).toLocaleTimeString([], { hour12: false, hour: '2-digit', minute: '2-digit', second: '2-digit' });
  }

  function levelCls(l) {
    if (l === 'error' || l === 'fatal') return 'bad';
    if (l === 'warn') return 'warn';
    return '';
  }

  function statusCls(code) {
    if (!code) return '';
    if (code >= 500) return 'bad';
    if (code >= 400) return 'warn';
    if (code >= 200 && code < 300) return 'good';
    return '';
  }

  function clearFilters() {
    host = '';
    level = '';
    status = '';
    q = '';
    load();
  }
</script>

<div class="toolbar">
  <div class="search">
    <Search size={15} />
    <input placeholder="Search logs…" bind:value={q} onkeydown={(e) => e.key === 'Enter' && load()} />
  </div>
  <select bind:value={host} onchange={() => load()} aria-label="Filter by host">
    <option value="">All hosts</option>
    {#each data?.hosts ?? [] as h}
      <option value={h}>{h}</option>
    {/each}
    {#if host && !(data?.hosts ?? []).includes(host)}
      <option value={host}>{host}</option>
    {/if}
  </select>
  <select bind:value={level} onchange={() => load()} aria-label="Filter by level">
    <option value="">All levels</option>
    <option value="error">Error</option>
    <option value="warn">Warn</option>
    <option value="info">Info</option>
  </select>
  <select bind:value={status} onchange={() => load()} aria-label="Filter by HTTP status">
    <option value="">All statuses</option>
    <option value="errors">4xx + 5xx</option>
    <option value="5xx">5xx</option>
    <option value="4xx">4xx</option>
    <option value="3xx">3xx</option>
    <option value="2xx">2xx</option>
  </select>
  <select bind:value={tail} onchange={() => load()} aria-label="Lines to load">
    <option value={200}>Last 200</option>
    <option value={500}>Last 500</option>
    <option value={1000}>Last 1000</option>
  </select>
  {#if host || level || status || q}
    <button class="ghost" onclick={clearFilters}><X size={14} /> Clear</button>
  {/if}
  <button class={live ? '' : 'ghost'} onclick={() => (live = !live)} title="Auto-refresh every 3 seconds">
    {#if live}<Pause size={14} /> Live{:else}<Play size={14} /> Live{/if}
  </button>
  <button class="ghost" onclick={() => load()} disabled={loading}>
    <RefreshCw size={14} class={loading ? 'spin' : ''} /> Refresh
  </button>
</div>

{#if error}
  <div class="notice err"><CircleAlert size={16} /><span>{error}</span></div>
{/if}

{#if !data && loading}
  <div class="panel empty"><LoaderCircle size={22} class="spin" />Loading Caddy logs…</div>
{:else if data}
  <div class="meta-bar muted small">
    <span>Container <b class="mono">{data.container}</b> · showing {data.entries.length} log entries (newest first)</span>
    {#if live}<span class="live-dot">● streaming every 3s</span>{/if}
  </div>

  <div class="panel log-list">
    {#each data.entries as e, i (i + ':' + e.ts + ':' + e.msg)}
      <div class="log-row" class:bad={e.level === 'error' || (e.status && e.status >= 500)} class:warn={e.level === 'warn' || (e.status && e.status >= 400 && e.status < 500)}>
        <button class="log-btn" onclick={() => (expanded = expanded === i ? null : i)}>
          <span class="ts mono muted">{fmtTs(e.ts)}</span>
          <span class="pill {levelCls(e.level)}">{e.level}</span>
          {#if e.status}<span class="pill {statusCls(e.status)} mono">{e.status}</span>{/if}
          {#if e.host}<span class="host mono">{e.host}</span>{/if}
          {#if e.method && e.uri}
            <span class="req mono">{e.method} {e.uri}</span>
          {:else}
            <span class="msg">{e.msg}{#if e.error} — <span class="err-txt">{e.error}</span>{/if}</span>
          {/if}
          {#if e.duration_ms != null}<span class="muted mono small">{e.duration_ms}ms</span>{/if}
          {#if e.logger}<span class="muted mono small logger">{e.logger}</span>{/if}
        </button>
        {#if expanded === i}
          <pre class="raw mono">{e.raw}</pre>
        {/if}
      </div>
    {:else}
      <div class="empty"><ScrollText size={22} />No matching log entries.</div>
    {/each}
  </div>
{/if}

<style>
  .toolbar { display: flex; gap: 8px; margin-bottom: 12px; flex-wrap: wrap; align-items: center; }
  .search { flex: 1; min-width: 180px; position: relative; display: flex; align-items: center; }
  .search :global(svg) { position: absolute; left: 11px; color: var(--faint); pointer-events: none; }
  .search input { padding-left: 34px; }
  select { width: auto; min-width: 115px; }
  .meta-bar { display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; }
  .live-dot { color: var(--good); font-weight: 600; }
  .log-list { padding: 0; overflow: hidden; }
  .log-row { border-bottom: 1px solid var(--border); border-left: 3px solid transparent; }
  .log-row.bad { border-left-color: var(--bad); }
  .log-row.warn { border-left-color: var(--warn); }
  .log-row:last-child { border-bottom: 0; }
  .log-btn { width: 100%; display: flex; align-items: baseline; gap: 8px; padding: 8px 12px; background: transparent; border: 0; box-shadow: none; text-align: left; font-size: 12.5px; color: var(--text); flex-wrap: wrap; }
  .log-btn:hover { background: var(--panel2); }
  .ts { flex-shrink: 0; font-size: 11.5px; }
  .host { font-weight: 600; color: var(--accent); }
  .req, .msg { flex: 1; min-width: 180px; word-break: break-word; }
  .err-txt { color: var(--bad); }
  .logger { margin-left: auto; }
  .raw { margin: 0 12px 10px; padding: 10px; border-radius: 8px; background: var(--panel2); border: 1px solid var(--border); font-size: 11.5px; overflow-x: auto; white-space: pre-wrap; word-break: break-all; color: var(--muted); }
</style>
