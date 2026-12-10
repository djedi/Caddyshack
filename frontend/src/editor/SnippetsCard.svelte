<script>
  import { Puzzle } from '@lucide/svelte';
  import { insertAt } from '../lib/model.js';

  // Props: model (mutated in place), onchange() after each mutation,
  // snippets: string[] of snippet names (site-form `snippets`),
  // snippetBodies: { name: text } (site-form `snippet_bodies`), used as tooltips.
  let { model, onchange, snippets = [], snippetBodies = {} } = $props();

  const has = (name) => model.items.some((it) => it.type === 'import' && it.name === name);

  function toggle(name) {
    if (has(name)) {
      model.items = model.items.filter((it) => !(it.type === 'import' && it.name === name));
    } else {
      insertAt(model, { type: 'import', raw: null, comment: null, matcher: null, name, args: [] }, 'imports');
    }
    onchange?.();
  }
</script>

{#if snippets.length}
  <div class="panel card">
    <h3><Puzzle size={15} /> Snippets</h3>
    <div class="checks">
      {#each snippets as s (s)}
        <label class="check" title={snippetBodies[s] ?? ''}>
          <input type="checkbox" checked={has(s)} onchange={() => toggle(s)} /> {s}
        </label>
      {/each}
    </div>
  </div>
{/if}

<style>
  .card h3 { margin: 0 0 8px; font-size: 14px; }
  .checks { display: flex; flex-wrap: wrap; gap: 4px 16px; }
  .check { display: flex; align-items: center; gap: 6px; margin: 0; color: var(--text); font-size: 13px; }
  .check input { width: auto; }
</style>
