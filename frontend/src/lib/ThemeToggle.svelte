<script>
  import { Sun, Monitor, Moon } from '@lucide/svelte';

  const OPTIONS = [
    ['light', 'Light', Sun],
    ['system', 'System', Monitor],
    ['dark', 'Dark', Moon],
  ];

  let theme = $state('system');
  try {
    const t = localStorage.getItem('cs_theme');
    if (t === 'light' || t === 'dark') theme = t;
  } catch {}

  $effect(() => {
    const root = document.documentElement;
    if (theme === 'system') delete root.dataset.theme;
    else root.dataset.theme = theme;
    try {
      if (theme === 'system') localStorage.removeItem('cs_theme');
      else localStorage.setItem('cs_theme', theme);
    } catch {}
  });

  const index = $derived(OPTIONS.findIndex(([v]) => v === theme));
</script>

<div class="theme" role="radiogroup" aria-label="Theme" style="--i: {index}">
  <span class="thumb" aria-hidden="true"></span>
  {#each OPTIONS as [value, label, Icon]}
    <label title={label}>
      <input type="radio" name="cs-theme" {value} bind:group={theme} aria-label={label} />
      <Icon size={14} strokeWidth={2} />
    </label>
  {/each}
</div>

<style>
  .theme {
    position: relative; display: grid; grid-template-columns: repeat(3, 1fr); width: 100%;
    padding: 3px; border-radius: 999px; background: var(--panel2); border: 1px solid var(--border);
  }
  .thumb {
    position: absolute; top: 3px; bottom: 3px; left: 3px; width: calc((100% - 6px) / 3); border-radius: 999px;
    background: var(--panel); box-shadow: 0 1px 2px rgba(0, 0, 0, .25), 0 0 0 1px var(--border-strong);
    transform: translateX(calc(var(--i) * 100%)); transition: transform .22s cubic-bezier(.3, .9, .3, 1);
  }
  label {
    position: relative; z-index: 1; margin: 0; display: grid; place-items: center; height: 26px;
    color: var(--muted); cursor: pointer; border-radius: 999px; transition: color .15s;
  }
  label:hover { color: var(--text); }
  label:has(input:checked) { color: var(--accent); }
  label:has(input:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  input { position: absolute; opacity: 0; width: 0; height: 0; margin: 0; }
</style>
