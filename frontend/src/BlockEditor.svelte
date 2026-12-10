<script>
  import { diffLines } from 'diff';

  // Text-mode pane of SiteEditor.
  // text: current block text. original: text to diff against ('' when adding).
  // onchange(text): called on every edit. readonly: show a preview instead of a textarea.
  // locked: keep the textarea but make it read-only (during a mode switch).
  let { text, original = '', onchange, readonly = false, locked = false } = $props();

  const changed = $derived(text !== original);
  const parts = $derived(changed && original ? diffLines(original, text) : []);
</script>

<div class="be">
  {#if readonly}
    <div class="lbl">Preview</div>
    <pre class="preview">{text}</pre>
  {:else}
    <label for="be-text">Site block</label>
    <textarea id="be-text" rows="14" spellcheck="false" value={text} readonly={locked} oninput={(e) => onchange?.(e.currentTarget.value)}></textarea>
  {/if}
  {#if parts.length}
    <div class="lbl">Changes</div>
    <pre class="diff">{#each parts as p}{#each p.value.replace(/\n$/, '').split('\n') as line}<span class:add={p.added} class:del={p.removed}>{p.added ? '+ ' : p.removed ? '- ' : '  '}{line}
</span>{/each}{/each}</pre>
  {/if}
</div>

<style>
  .be { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  .lbl { font-size: 13px; color: var(--muted); margin-top: 6px; }
  pre { background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 12px; overflow: auto; max-height: 40vh; margin: 0; }
  textarea { width: 100%; box-sizing: border-box; font: inherit; font-family: ui-monospace, monospace; }
  .diff span { display: block; white-space: pre; }
  .diff .add { background: rgba(60, 160, 100, .2); color: var(--accent); }
  .diff .del { background: rgba(200, 70, 60, .2); color: var(--bad); }
</style>
