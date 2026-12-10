<script>
  import { Route } from '@lucide/svelte';
  import { routes, effectiveOrder, shadowed, insertAt, newProxyRoute, DEFAULT_ROUTE_PATH } from '../lib/model.js';
  import RouteCard from './RouteCard.svelte';

  // model: SiteModel (mutated in place). onchange(): called after every mutation.
  // containers: site-form `containers`. dockerError: site-form `docker_error`.
  // upstreams: Dashboard site.upstreams for the edited site ([{dial, reachable}]); may be empty.
  // track(promise): report a card's async work to SiteEditor.
  let { model, containers = [], dockerError = null, upstreams = [], track, onchange, snippetBodies = {} } = $props();

  const list = $derived(routes(model));
  const orderBadge = $derived(new Map(effectiveOrder(model).map((r, i) => [r.index, i + 1])));
  const shadowSet = $derived(new Set(shadowed(model)));
  let dragFrom = $state(null);
  let dragOver = $state(null);
  let armed = $state(null);

  const defOf = (name) => {
    const m = name?.startsWith('@') ? model.items.find((i) => i.type === 'matcher' && i.name === name) : null;
    return m ? m.def.join(' ') : null;
  };

  function swap(a, b) {
    if (a === b || a == null || b == null) return;
    const items = [...model.items];
    [items[a], items[b]] = [items[b], items[a]];
    model.items = items;
    onchange?.();
  }
  function move(pos, dir) {
    const t = list[pos + dir];
    if (t) swap(list[pos].index, t.index);
  }
  function replace(index, n) {
    const old = model.items[index];
    n.comment = old.comment ?? null;
    model.items[index] = n;
    onchange?.();
  }
  function remove(index) {
    model.items = model.items.filter((_, i) => i !== index);
    onchange?.();
  }
  function add() {
    insertAt(model, newProxyRoute(DEFAULT_ROUTE_PATH, ''), 'routes');
    onchange?.();
  }
  function drop(index) {
    swap(dragFrom, index);
    dragFrom = dragOver = armed = null;
  }
</script>

<section class="panel">
  <h3><Route size={15} /> Routes</h3>
  <p class="muted small">
    Rows are in file order. The badge is the order Caddy evaluates them (redirects, then handle blocks, route blocks, respond, proxy, files; within a type, more specific paths first, then other matchers, then catch-alls). Reordering here only moves lines in the file, and wrapping in a route block to force order is not supported yet.
  </p>
  {#each list as r, pos (r.item)}
    <div class="row" class:over={dragOver === r.index && dragFrom !== r.index} role="listitem"
      draggable={armed === r.index} ondragstart={() => (dragFrom = r.index)}
      ondragover={(e) => { e.preventDefault(); dragOver = r.index; }}
      ondrop={(e) => { e.preventDefault(); drop(r.index); }}
      ondragend={() => (dragFrom = dragOver = armed = null)}>
      <div class="head">
        <span class="handle" title="Drag to reorder" onmousedown={() => (armed = r.index)} onmouseup={() => (armed = null)} role="presentation">&#8942;&#8942;</span>
        <span class="pill" title="Caddy evaluation order">#{orderBadge.get(r.index)}</span>
        {#if shadowSet.has(r.index)}<span class="pill warn" title="This catch-all route matches first, so routes after it in Caddy's order never run.">shadowed</span>{/if}
        <span class="summary mono">{r.summary}</span>
        <button class="ghost small-btn" disabled={pos === 0} aria-label="Move up" onclick={() => move(pos, -1)}>&uarr;</button>
        <button class="ghost small-btn" disabled={pos === list.length - 1} aria-label="Move down" onclick={() => move(pos, 1)}>&darr;</button>
        <button class="danger small-btn" onclick={() => remove(r.index)}>Remove</button>
      </div>
      <RouteCard item={r.item} matcherDef={defOf(r.item.matcher)} {containers} {dockerError} {upstreams}
        style={model.style} {track} {onchange} {snippetBodies} {model} onreplace={(n) => replace(r.index, n)} />
    </div>
  {:else}
    <p class="muted">No routes yet.</p>
  {/each}
  <button class="ghost" onclick={add}>Add route</button>
</section>

<style>
  h3 { margin: 0 0 6px; font-size: 15px; }
  .small { font-size: 12px; }
  .row { border: 1px solid var(--border); border-radius: 8px; padding: 10px; margin: 10px 0; background: var(--panel2); }
  .row.over { border-color: var(--accent); }
  .head { display: flex; align-items: center; gap: 8px; margin-bottom: 4px; }
  .summary { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .handle { cursor: grab; color: var(--muted); user-select: none; }
  .small-btn { padding: 2px 8px; font-size: 12px; }
</style>
