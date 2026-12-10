<script>
  import { Code } from '@lucide/svelte';
  import { otherItems, touch, insertAt, tlsText } from '../lib/model.js';

  let { model, onchange } = $props();
  let rev = $state(0);
  const entries = $derived((rev, otherItems(model)));

  // `other` items hold `lines`; log items hold their sub-block in `body`. A custom `tls`
  // item is shown as its whole directive and becomes an `other` (kept verbatim) when edited.
  const field = (item) => (item.type === 'other' ? 'lines' : 'body');
  const textOf = (item) => (item.type === 'tls' ? tlsText(item) : (item[field(item)] || []).join('\n'));

  function save(item, text) {
    if (item.type === 'tls') {
      const i = model.items.indexOf(item);
      const n = { type: 'other', raw: null, comment: null, matcher: null, lines: text === '' ? [] : text.split('\n') };
      if (i >= 0) model.items[i] = n;
      rev++;
      onchange();
      return;
    }
    item[field(item)] = text === '' ? [] : text.split('\n');
    touch(item);
    onchange();
  }

  function addCustom() {
    insertAt(model, { type: 'other', raw: null, comment: null, matcher: null, lines: [''] }, 'end');
    rev++;
    onchange();
  }
</script>

<section class="panel advanced">
  <h3><Code size={15} /> Advanced</h3>
  <p class="muted small">
    Kept verbatim. Caddyshack doesn't understand this directive, so it is saved exactly as written.
  </p>
  {#each entries as { index, item, reason } (index)}
    <label for="adv-{index}">{reason}</label>
    <textarea
      id="adv-{index}"
      rows={Math.max(2, textOf(item).split('\n').length)}
      spellcheck="false"
      value={textOf(item)}
      oninput={(e) => save(item, e.currentTarget.value)}
    ></textarea>
  {:else}
    <p class="muted small">Nothing here: every directive in this site has a card.</p>
  {/each}
  <div class="row"><button class="ghost" type="button" onclick={addCustom}>Custom directive</button></div>
</section>

<style>
  h3 { margin: 0 0 8px; font-size: 13px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); }
  .small { font-size: 12px; }
  .row { margin-top: 12px; }
  textarea {
    width: 100%; box-sizing: border-box; font-family: ui-monospace, monospace; font-size: 13px;
    background: var(--panel2); color: var(--text); border: 1px solid var(--border);
    border-radius: 6px; padding: 8px; resize: vertical; white-space: pre; overflow-x: auto;
  }
  textarea:focus { outline: 2px solid var(--accent2); border-color: transparent; }
</style>
