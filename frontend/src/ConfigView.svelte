<script>
  import { api, sleep } from './lib/api.js';
  import { Braces, FileText, History, RotateCcw } from '@lucide/svelte';

  let { onchanged } = $props();

  let view = $state('json');
  let json = $state(null);
  let caddyfile = $state(null);
  let error = $state('');

  api('/caddy/config').then((c) => (json = JSON.stringify(c, null, 2))).catch((e) => (error = e.message));
  let history = $state([]);
  let histMsg = $state('');
  let histErr = $state('');

  const loadCaddyfile = () => api('/caddy/caddyfile').then((c) => (caddyfile = c)).catch(() => {});
  const loadHistory = () => api('/caddy/history').then((h) => (history = h)).catch(() => {});
  loadCaddyfile();
  loadHistory();

  async function restore(h) {
    histMsg = histErr = '';
    if (!confirm(`Replace the current Caddyfile with the version from before change #${h.id}? Any later edits will be lost.`)) return;
    try {
      await api(`/caddy/history/${h.id}/restore`, { method: 'POST' });
      histMsg = `Restored the Caddyfile from before change #${h.id}. Caddy is reloading…`;
      onchanged?.();
      await sleep(3000);
      histMsg = `Restored the Caddyfile from before change #${h.id}.`;
      loadHistory();
      loadCaddyfile();
    } catch (e) {
      histErr = e.message;
    }
  }
</script>

<div class="toolbar">
  <div class="seg">
    <button class:active={view === 'json'} onclick={() => (view = 'json')}><Braces size={14} /> Running config</button>
    {#if caddyfile}<button class:active={view === 'caddyfile'} onclick={() => (view = 'caddyfile')}><FileText size={14} /> Caddyfile</button>{/if}
    <button class:active={view === 'history'} onclick={() => (view = 'history')}><History size={14} /> History</button>
  </div>
</div>
{#if error}<div class="panel error">{error}</div>{/if}
{#if view === 'json' && json}
  <pre class="panel">{json}</pre>
{:else if view === 'caddyfile' && caddyfile}
  <p class="muted mono small path">{caddyfile.path}</p>
  <pre class="panel">{caddyfile.content}</pre>
{:else if view === 'history'}
  <div class="panel">
    <p class="muted">Changes made through Caddyshack. Restore puts the Caddyfile back exactly as it was before that change.</p>
    {#each history as h}
      <div class="hist">
        <div>
          <span class="pill">#{h.id}</span> <b>{h.action}</b> {h.summary}
          <div class="muted small">{new Date(h.created_at * 1000).toLocaleString()} · {h.user}</div>
        </div>
        <button class="ghost" onclick={() => restore(h)}><RotateCcw size={14} /> Restore</button>
      </div>
    {:else}
      <p class="muted">No changes yet.</p>
    {/each}
    {#if histMsg}<div class="ok">{histMsg}</div>{/if}
    {#if histErr}<div class="error">{histErr}</div>{/if}
  </div>
{/if}

<style>
  .toolbar { display: flex; gap: 6px; margin-bottom: 14px; }
  .path { margin: 0 0 8px; }
  .hist { display: flex; justify-content: space-between; align-items: center; gap: 12px; padding: 12px 0; border-top: 1px solid var(--border); }
  pre { overflow: auto; max-height: calc(100vh - 240px); margin: 0; line-height: 1.55; }
</style>
