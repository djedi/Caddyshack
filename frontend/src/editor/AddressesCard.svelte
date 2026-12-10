<script>
  import { AtSign } from '@lucide/svelte';
  import { hostsOf, setHosts, getWwwRedirect, setWwwRedirect } from '../lib/model.js';

  // Props: model (site model, mutated in place), onchange() called after every mutation.
  let { model, onchange, snippetBodies = {} } = $props();

  let draft = $state('');
  const nested = $derived(model.kind === 'nested');
  const hosts = $derived(hostsOf(model));
  const apexOf = (list) => list.find((h) => h.startsWith('www.') && list.includes(h.slice(4)))?.slice(4);
  const wwwApex = $derived(getWwwRedirect(model));
  // Apex to offer for the redirect: existing pair, else the first plain hostname.
  const apex = $derived(wwwApex || apexOf(hosts) || hosts.find((h) => !h.startsWith('www.') && !h.includes('*') && h.includes('.')));
  const note = $derived(
    model.leading.filter((l) => l.trim().startsWith('#')).map((l) => l.trim().replace(/^#\s?/, '')).join('\n'),
  );

  function add() {
    const h = draft.trim().replace(/[\s,]+/g, '');
    if (!h) return;
    draft = '';
    if (!hosts.includes(h.toLowerCase())) {
      const cur = nested ? model.matcher.hosts : model.header.addresses;
      setHosts(model, [...cur, h]);
      onchange?.();
    }
  }
  function remove(i) {
    const cur = nested ? model.matcher.hosts : model.header.addresses;
    setHosts(model, cur.filter((_, j) => j !== i));
    onchange?.();
  }
  function toggleWww(e) {
    const on = e.currentTarget.checked;
    if (on) {
      const www = `www.${apex}`;
      if (!hosts.includes(www)) setHosts(model, [...model.header.addresses, www]);
    }
    setWwwRedirect(model, on, apex, snippetBodies);
    onchange?.();
  }
  function editNote(e) {
    const lines = e.currentTarget.value.split('\n').map((l) => l.trimEnd()).filter((l) => l.trim());
    model.leading = lines.map((l) => '# ' + l);
    onchange?.();
  }
</script>

<div class="panel card">
  <h3><AtSign size={15} /> Addresses</h3>
  <div class="chips">
    {#each nested ? model.matcher.hosts : model.header.addresses as a, i (a + i)}
      <span class="pill chip mono">{a}<button class="x" type="button" aria-label="Remove {a}" onclick={() => remove(i)}>&times;</button></span>
    {/each}
  </div>
  <div class="add">
    <input placeholder="example.com" bind:value={draft} onkeydown={(e) => e.key === 'Enter' && (e.preventDefault(), add())} />
    <button class="ghost" type="button" disabled={!draft.trim()} onclick={add}>Add</button>
  </div>

  {#if !nested}
    {#if apex}
      <label class="check">
        <input type="checkbox" checked={!!wwwApex} onchange={toggleWww} />
        Redirect www.{apex} to {apex}
      </label>
    {/if}
    <label for="ac-note">Note</label>
    <textarea id="ac-note" rows="2" value={note} onchange={editNote}></textarea>
  {/if}
</div>

<style>
  .card h3 { margin: 0 0 8px; font-size: 14px; }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; }
  .chip { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; }
  .x { background: transparent; color: var(--muted); padding: 0 2px; font-size: 14px; line-height: 1; }
  .x:hover { background: transparent; color: var(--bad); }
  .add { display: flex; gap: 8px; }
  .check { display: flex; align-items: center; gap: 6px; margin: 12px 0 0; color: var(--text); font-size: 13px; }
  .check input { width: auto; }
  textarea { width: 100%; font: inherit; background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 6px; padding: 8px 10px; }
</style>
