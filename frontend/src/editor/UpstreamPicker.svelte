<script>
  import { untrack } from 'svelte';
  import { api } from '../lib/api.js';

  // value: bare dial ("name:port", no scheme). containers: site-form containers [{name, ports}].
  // dockerError: string|null. upstreams: Dashboard site.upstreams [{dial, reachable}] for the initial status dot.
  // https: bool, only used to pick the default port when probing. onchange(value): called on every edit.
  let { value = '', containers = [], dockerError = null, upstreams = [], https = false, onchange } = $props();

  const initial = untrack(() => value);
  let chosen = $state('');
  let status = $state(null); // { reachable: bool|null, latency_ms } from /probe, null = unknown or pending
  let probing = $state(false);
  let gen = 0; // probe generation; only the latest probe may set the status

  function pick() {
    const c = containers.find((x) => x.name === chosen);
    if (c) onchange?.(c.ports.length ? `${c.name}:${c.ports[0]}` : c.name);
  }

  // Dashboard status applies only while the dial is unedited.
  const known = $derived(value === initial ? upstreams.find((u) => u.dial === value) : null);

  $effect(() => {
    const v = value.trim();
    status = null;
    probing = false;
    if (!v || v.includes('{') || known) return;
    const dial = /:\d+$/.test(v) ? v : `${v}:${https ? 443 : 80}`;
    const g = ++gen;
    const t = setTimeout(async () => {
      probing = true;
      try {
        const r = await api('/caddy/probe', { method: 'POST', body: { dial } });
        if (g === gen) status = r;
      } catch {
        if (g === gen) status = null;
      } finally {
        if (g === gen) probing = false;
      }
    }, 500);
    return () => { clearTimeout(t); gen++; };
  });

  const reachable = $derived(known ? known.reachable : status?.reachable);
  const label = $derived(
    reachable === true ? `reachable${status?.latency_ms != null ? ` (${status.latency_ms} ms)` : ''}`
      : reachable === false ? 'unreachable' : probing ? 'checking…' : 'unknown',
  );
</script>

<div class="picker">
  {#if dockerError}<p class="muted small">Container list unavailable: {dockerError}</p>{/if}
  {#if containers.length}
    <select bind:value={chosen} onchange={pick} aria-label="Container">
      <option value="">Choose a container…</option>
      {#each containers as c}
        <option value={c.name}>{c.name}{c.ports.length ? ` (${c.ports.join(', ')})` : ''}</option>
      {/each}
    </select>
  {/if}
  <div class="row">
    <input placeholder="name:port" aria-label="Upstream" {value} oninput={(e) => onchange?.(e.currentTarget.value)} />
    <span class="dot" class:up={reachable === true} class:down={reachable === false} title={label}></span>
    <span class="muted small">{label}</span>
  </div>
</div>

<style>
  .picker { display: flex; flex-direction: column; gap: 6px; }
  .picker select { width: 100%; font: inherit; }
  .row { display: flex; align-items: center; gap: 6px; }
  .row input { flex: 1; }
  .small { font-size: 12px; margin: 0; white-space: nowrap; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--muted); flex: none; }
  .dot.up { background: var(--accent); } .dot.down { background: var(--bad); }
</style>
