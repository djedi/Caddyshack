<script>
  import { Lock } from '@lucide/svelte';
  import { httpsMode, setHttpsMode, httpsBlocked } from '../lib/model.js';

  // Props: model (mutated in place), onchange() called after every mutation.
  let { model, onchange, snippetBodies = {} } = $props();
  // Inherited or unverifiable tls from imports: the radios would show/write the wrong mode.
  const blocked = $derived(httpsBlocked(model, snippetBodies));

  const mode = $derived(httpsMode(model));
  const options = [
    ['auto', 'Automatic', 'Public certificate from Let\'s Encrypt'],
    ['internal', 'Local CA', 'Caddy\'s internal CA (LAN only)'],
    ['off', 'Off', 'Plain HTTP'],
  ];

  function pick(m) {
    if (m === mode || blocked) return;
    setHttpsMode(model, m);
    onchange?.();
  }
</script>

{#if model.kind !== 'nested'}
  <div class="panel card">
    <h3><Lock size={15} /> HTTPS</h3>
    <div class="opts">
      {#each options as [value, label, hint]}
        <label class="opt" title={hint}>
          <input type="radio" name="https-mode" {value} checked={mode === value} disabled={mode === 'custom' || !!blocked} onchange={() => pick(value)} />
          {label}
        </label>
      {/each}
      {#if mode === 'custom'}
        <label class="opt" title="Custom tls settings are kept as written">
          <input type="radio" name="https-mode" checked disabled /> Custom
        </label>
      {/if}
    </div>
    {#if blocked}
      <p class="muted small">{blocked}</p>
    {:else if mode === 'custom'}
      <p class="muted small">This site has its own <code>tls</code> settings, so these choices are off. Edit or remove the <code>tls</code> directive in Advanced to change HTTPS.</p>
    {/if}
  </div>
{/if}

<style>
  .card h3 { margin: 0 0 8px; font-size: 14px; }
  .opts { display: flex; flex-wrap: wrap; gap: 4px 20px; }
  .opt { display: flex; align-items: center; gap: 6px; margin: 0; color: var(--text); font-size: 13px; }
  .opt input { width: auto; }
  .small { font-size: 12px; margin: 8px 0 0; }
</style>
