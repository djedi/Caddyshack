<script>
  import { api, sleep } from './lib/api.js';
  import { Braces, FileText, History, RotateCcw, Sliders, Save, Plus, Trash2, CircleCheck, CircleAlert } from '@lucide/svelte';

  let { onchanged } = $props();

  let view = $state('json');
  let json = $state(null);
  let caddyfile = $state(null);
  let error = $state('');

  api('/caddy/config').then((c) => (json = JSON.stringify(c, null, 2))).catch((e) => (error = e.message));
  let history = $state([]);
  let histMsg = $state('');
  let histErr = $state('');

  let gs = $state(null); // { globals, snippets, file_hash }
  let globalsText = $state('');
  let newSnipName = $state('');
  let newSnipBody = $state('');
  let gsBusy = $state(false);
  let gsMsg = $state('');
  let gsErr = $state('');

  const loadCaddyfile = () => api('/caddy/caddyfile').then((c) => (caddyfile = c)).catch(() => {});
  const loadHistory = () => api('/caddy/history').then((h) => (history = h)).catch(() => {});
  async function loadGlobals() {
    try {
      const r = await api('/caddy/globals');
      gs = r;
      globalsText = r.globals;
    } catch {
      gs = null;
    }
  }
  loadCaddyfile();
  loadHistory();
  loadGlobals();

  async function saveGlobals() {
    gsBusy = true; gsMsg = ''; gsErr = '';
    try {
      await api('/caddy/globals', { method: 'POST', body: { body: globalsText, file_hash: gs.file_hash } });
      gsMsg = 'Saved global options. Caddy is reloading…';
      onchanged?.();
      await loadGlobals();
      loadCaddyfile();
      loadHistory();
    } catch (e) {
      gsErr = e.message;
    } finally {
      gsBusy = false;
    }
  }

  async function saveSnippet(name, body) {
    gsBusy = true; gsMsg = ''; gsErr = '';
    try {
      await api('/caddy/snippets', { method: 'POST', body: { name, body, file_hash: gs.file_hash } });
      gsMsg = `Saved snippet (${name}). Caddy is reloading…`;
      if (name === newSnipName.trim()) { newSnipName = ''; newSnipBody = ''; }
      onchanged?.();
      await loadGlobals();
      loadCaddyfile();
      loadHistory();
    } catch (e) {
      gsErr = e.message;
    } finally {
      gsBusy = false;
    }
  }

  async function removeSnippet(name) {
    if (!confirm(`Delete snippet (${name})? Make sure no site still imports it.`)) return;
    gsBusy = true; gsMsg = ''; gsErr = '';
    try {
      await api(`/caddy/snippets/${encodeURIComponent(name)}`, { method: 'DELETE' });
      gsMsg = `Deleted snippet (${name}). Caddy is reloading…`;
      onchanged?.();
      await loadGlobals();
      loadCaddyfile();
      loadHistory();
    } catch (e) {
      gsErr = e.message;
    } finally {
      gsBusy = false;
    }
  }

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
      loadGlobals();
    } catch (e) {
      histErr = e.message;
    }
  }
</script>

<div class="toolbar">
  <div class="seg">
    <button class:active={view === 'json'} onclick={() => (view = 'json')}><Braces size={14} /> Running config</button>
    {#if caddyfile}<button class:active={view === 'caddyfile'} onclick={() => (view = 'caddyfile')}><FileText size={14} /> Caddyfile</button>{/if}
    {#if gs}<button class:active={view === 'snippets'} onclick={() => { view = 'snippets'; loadGlobals(); }}><Sliders size={14} /> Snippets &amp; Globals</button>{/if}
    <button class:active={view === 'history'} onclick={() => (view = 'history')}><History size={14} /> History</button>
  </div>
</div>
{#if error}<div class="panel error">{error}</div>{/if}
{#if view === 'json' && json}
  <pre class="panel">{json}</pre>
{:else if view === 'caddyfile' && caddyfile}
  <p class="muted mono small path">{caddyfile.path}</p>
  <pre class="panel">{caddyfile.content}</pre>
{:else if view === 'snippets' && gs}
  <div class="stack">
    {#if gsMsg}<div class="notice"><CircleCheck size={16} /><span>{gsMsg}</span></div>{/if}
    {#if gsErr}<div class="notice err"><CircleAlert size={16} /><span class="mono">{gsErr}</span></div>{/if}

    <section class="panel">
      <h3>Global options <span class="muted mono small">{`{ ... }`}</span></h3>
      <p class="muted small">Directives inside the top-level global options block (admin API, grace_period, email, on_demand_tls).</p>
      <textarea class="mono code" rows="8" bind:value={globalsText} placeholder="admin 0.0.0.0:2019"></textarea>
      <div class="acts"><button disabled={gsBusy} onclick={saveGlobals}><Save size={14} /> Save global options</button></div>
    </section>

    <section class="panel">
      <h3>Reusable snippets <span class="muted mono small">(name)</span></h3>
      <p class="muted small">Snippets can be imported into any site block with <code>import name</code>.</p>
      {#each gs.snippets as sn (sn.name)}
        <div class="snip">
          <div class="snip-head">
            <b class="mono">({sn.name})</b>
            <div class="acts">
              <button class="ghost small-btn" disabled={gsBusy} onclick={() => saveSnippet(sn.name, sn.body)}><Save size={13} /> Save</button>
              <button class="danger small-btn" disabled={gsBusy} onclick={() => removeSnippet(sn.name)}><Trash2 size={13} /> Delete</button>
            </div>
          </div>
          <textarea class="mono code" rows="4" bind:value={sn.body}></textarea>
        </div>
      {:else}
        <p class="muted small">No snippets defined yet.</p>
      {/each}

      <div class="snip new-snip">
        <div class="snip-head"><b>Add new snippet</b></div>
        <input class="mono" placeholder="Snippet name (e.g. security_headers)" bind:value={newSnipName} />
        <textarea class="mono code" rows="4" placeholder={"header {\n  X-Content-Type-Options \"nosniff\"\n}"} bind:value={newSnipBody}></textarea>
        <div class="acts">
          <button disabled={gsBusy || !newSnipName.trim()} onclick={() => saveSnippet(newSnipName.trim(), newSnipBody)}><Plus size={14} /> Add snippet</button>
        </div>
      </div>
    </section>
  </div>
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
  .toolbar { display: flex; gap: 6px; margin-bottom: 14px; flex-wrap: wrap; }
  .path { margin: 0 0 8px; }
  .stack { display: flex; flex-direction: column; gap: 16px; }
  h3 { margin: 0 0 4px; font-size: 15px; }
  .code { width: 100%; font-size: 12.5px; line-height: 1.5; margin-top: 8px; resize: vertical; }
  .acts { display: flex; gap: 8px; justify-content: flex-end; margin-top: 10px; }
  .snip { padding: 14px 0; border-top: 1px solid var(--border); }
  .snip-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .snip-head .acts { margin-top: 0; }
  .new-snip input { margin-top: 8px; }
  .hist { display: flex; justify-content: space-between; align-items: center; gap: 12px; padding: 12px 0; border-top: 1px solid var(--border); }
  pre { overflow: auto; max-height: calc(100vh - 240px); margin: 0; line-height: 1.55; }
</style>
