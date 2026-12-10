<script>
  import { api } from './api.js';
  import { Trash2 } from '@lucide/svelte';

  // site: the Dashboard row being removed (uses site.hosts[0]).
  // onclose(): Cancel or backdrop click.
  // onconfirm(site): Remove clicked, fired before the request so the parent can close the dialog and mark the row pending.
  // onremoved(hosts, site): the server removed the site block.
  // onerror(message, site): the request failed.
  let { site, onclose, onconfirm, onremoved, onerror } = $props();

  let block = $state(null); // { hash, hosts, text, parent }
  let error = $state('');

  (async () => {
    try {
      block = await api(`/caddy/site-block?host=${encodeURIComponent(site.hosts[0])}`);
    } catch (e) {
      error = e.message;
    }
  })();

  async function confirm() {
    // Snapshot first: onconfirm usually closes this dialog, which clears the `site` prop.
    const s = site;
    const hash = block.hash;
    onconfirm?.(s);
    try {
      const r = await api('/caddy/sites/remove', { method: 'POST', body: { host: s.hosts[0], hash } });
      onremoved?.(r.removed, s);
    } catch (e) {
      onerror?.(e.message, s);
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose?.()}>
  <div class="panel modal" role="dialog" aria-modal="true">
    <div class="hd"><span class="warnico"><Trash2 size={18} /></span><h2>Remove {block?.hosts.join(', ') ?? site.hosts[0]}?</h2></div>
    {#if block}
      <p class="muted">
        {#if block.parent}This is removed from inside the <code>{block.parent}</code> block.{/if}
        These lines will be deleted from the Caddyfile and Caddy reloaded. You can undo it from Config → History.
      </p>
      <pre>{block.text}</pre>
    {:else if !error}
      <p class="muted">Loading…</p>
    {/if}
    {#if error}<div class="error">{error}</div>{/if}
    <div class="buttons">
      <button class="ghost" onclick={() => onclose?.()}>Cancel</button>
      <button class="danger solid" disabled={!block} onclick={confirm}><Trash2 size={14} /> Remove and reload Caddy</button>
    </div>
  </div>
</div>

<style>
  .modal { width: 100%; max-width: 640px; max-height: 90vh; overflow: auto; }
  .hd { display: flex; align-items: center; gap: 12px; margin-bottom: 10px; }
  .warnico { flex: none; display: grid; place-items: center; width: 36px; height: 36px; border-radius: 50%; background: var(--bad-bg); color: var(--bad); }
  .modal h2 { margin: 0; font-size: 17px; word-break: break-all; }
  .modal pre { background: var(--bg); border: 1px solid var(--border); border-radius: 8px; padding: 12px; overflow: auto; max-height: 50vh; }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 18px; }
</style>
