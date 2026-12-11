<script>
  import { untrack } from 'svelte';
  import { api } from './lib/api.js';
  import { newProxyRoute, hostsOf, proxyMissingUpstream } from './lib/model.js';
  import BlockEditor from './BlockEditor.svelte';
  import { LayoutPanelLeft, Code, CircleCheck, TriangleAlert, CircleAlert, CheckCheck, Save, X } from '@lucide/svelte';
  import AddressesCard from './editor/AddressesCard.svelte';
  import HttpsCard from './editor/HttpsCard.svelte';
  import SnippetsCard from './editor/SnippetsCard.svelte';
  import RoutesCard from './editor/RoutesCard.svelte';
  import OptionsCard from './editor/OptionsCard.svelte';
  import AdvancedCard from './editor/AdvancedCard.svelte';

  // site: the Dashboard/Problems row being edited (site.hosts[0], site.upstreams), or null to add a site.
  // onclose(): Cancel or backdrop click (disabled while a request is in flight).
  // onsaved(hosts, site): an edit was saved and Caddy is reloading.
  // onadded(hosts): a new block was appended and Caddy is reloading.
  let { site = null, onclose, onsaved, onadded } = $props();

  const adding = $derived(!site);
  const host = $derived(site?.hosts[0]);

  let form = $state(null); // site-form response
  let block = $state(null); // { hash, hosts, text, parent } (edit mode)
  let model = $state(null);
  let modelGen = $state(0); // bumped when `model` is replaced, so cards remount
  let text = $state(''); // authoritative block text sent to validate/save
  let original = $state('');
  let mode = $state('visual');
  let visualError = $state(''); // why visual mode is unavailable
  let failedText = $state(null); // text that last failed to parse
  let loadError = $state('');
  let initializing = $state(true); // site-form/site-block still loading; no editing yet
  let error = $state('');
  let busy = $state(false);
  let validated = $state(null); // text that last passed validation

  // ---- debounced render with stale-response dropping ----
  // `settled` is the single gate for Save, Validate and mode switches: no card work pending
  // (e.g. password hashing), no render queued or in flight, and the preview text rendered
  // from the current model version.
  let version = $state(0); // bumped on every visual edit
  let renderedVersion = $state(0); // version whose rendering is in `text`
  let timer = null;
  let timerOn = $state(false);
  let renders = $state(0); // render requests in flight
  let pending = $state(0); // card async work in flight
  const rendering = $derived(timerOn || renders > 0);
  const settled = $derived(pending === 0 && !rendering && renderedVersion === version);

  // Reasons cards report for holding Save (e.g. an enabled but empty security setting).
  let gates = $state({});
  function gate(key, reason) {
    untrack(() => {
      if ((gates[key] ?? null) === (reason ?? null)) return;
      if (reason) gates[key] = reason; else delete gates[key];
    });
  }

  function track(p) {
    pending++;
    return Promise.resolve(p).finally(() => { pending--; });
  }

  function onchange() {
    version++;
    clearTimeout(timer);
    timerOn = true;
    timer = setTimeout(render, 150);
  }

  function render() {
    clearTimeout(timer);
    timer = null;
    timerOn = false;
    const v = version;
    const body = { model: $state.snapshot(model) };
    renders++;
    return api('/caddy/sites/render', { method: 'POST', body })
      .then((r) => {
        if (v === version) { text = r.text; renderedVersion = v; error = ''; }
      })
      .catch((e) => {
        if (v === version) error = `Preview failed: ${e.message}`;
      })
      .finally(() => { renders--; });
  }

  // Text-mode edits are versioned so a /parse response for older text is dropped.
  let textVersion = 0;

  async function parse(t, nested) {
    const r = await api('/caddy/sites/parse', { method: 'POST', body: { text: t, nested } });
    return r.model;
  }

  (async () => {
    try {
      form = await api('/caddy/site-form');
      if (adding) {
        model = {
          kind: 'site', leading: [], header: { raw: null, addresses: [], comment: null },
          matcher: null, handle: null, close: null,
          style: { indent: form.style?.indent ?? form.indent ?? '\t', base: '' },
          items: [
            ...form.defaults.map((name) => ({ type: 'import', raw: null, comment: null, matcher: null, name, args: [] })),
            newProxyRoute(null, ''),
          ],
        };
        await render();
        return;
      }
      block = await api(`/caddy/site-block?host=${encodeURIComponent(host)}`);
      text = original = block.text;
      try {
        model = await parse(block.text, !!block.parent);
      } catch (e) {
        visualError = e.message;
        failedText = block.text;
        mode = 'text';
      }
    } catch (e) {
      loadError = e.message;
    } finally {
      initializing = false;
    }
  })();

  function toText() {
    if (mode === 'text' || !settled) return;
    mode = 'text';
  }

  async function toVisual() {
    if (mode === 'visual' || !settled) return;
    busy = true; // also makes the textarea read-only until the parse lands
    const tv = textVersion;
    try {
      const m = await parse(text, !!block?.parent);
      if (tv !== textVersion) return; // text changed meanwhile; stay in text mode
      model = m;
      modelGen++;
      visualError = '';
      failedText = null;
      mode = 'visual';
    } catch (e) {
      visualError = e.message;
      failedText = text;
    } finally {
      busy = false;
    }
  }

  function editText(t) {
    if (busy || initializing) return;
    textVersion++;
    text = t;
  }

  // Proxies anywhere in the model that still lack an upstream (a new route starts empty).
  function missingUpstream(items) {
    return items.some((it) =>
      (it.type === 'proxy' && proxyMissingUpstream(it)) || (it.items && missingUpstream(it.items)));
  }

  const split = $derived(block?.text.includes('\n…\n') ?? false);
  const visualOk = $derived(!!model || (failedText !== null && text !== failedText));
  const blocker = $derived.by(() => {
    if (split) return 'This site is split across non-adjacent lines; edit the Caddyfile directly.';
    if (mode === 'visual' && model) {
      if (adding && !hostsOf(model).length) return 'Add at least one address.';
      const g = Object.values(gates)[0];
      if (g) return g;
      if (missingUpstream(model.items)) return 'Every proxy route needs an upstream.';
      if (model.items.some((it) => it.type === 'header' && it.entries.some((e) => e.op !== 'defer' && !e.name?.trim()))) {
        return 'Every header needs a name.';
      }
    }
    if (!text.trim()) return 'The block is empty.';
    return '';
  });
  const changed = $derived(text !== original);
  const ready = $derived((form || block) && !blocker && changed && settled && !busy);
  const isValid = $derived(validated === text && settled);

  async function validate() {
    if (!settled) return;
    busy = true;
    error = '';
    const t = text;
    try {
      await api('/caddy/sites/validate', { method: 'POST', body: adding ? { text: t } : { text: t, host } });
      validated = t;
    } catch (e) {
      validated = null;
      error = e.message;
    } finally {
      busy = false;
    }
  }

  function applyTemplate(kind) {
    if (!form) return;
    const indent = form.style?.indent ?? form.indent ?? '\t';
    const defImports = (form.defaults ?? []).map((name) => ({ type: 'import', raw: null, comment: null, matcher: null, name, args: [] }));
    const existingAddrs = model?.header?.addresses ?? [];
    let items = [...defImports];
    if (kind === 'docker') {
      items.push(newProxyRoute(null, 'app:8080'));
    } else if (kind === 'lan') {
      items.push(
        { type: 'directive', raw: null, comment: null, matcher: null, name: '@outside', args: ['not', 'remote_ip', '192.168.1.0/24'], body: null },
        { type: 'directive', raw: null, comment: null, matcher: null, name: 'respond', args: ['@outside', '"Forbidden"', '403'], body: null },
        newProxyRoute(null, 'app:8080'),
      );
    } else if (kind === 'static') {
      items.push(
        { type: 'directive', raw: null, comment: null, matcher: null, name: 'root', args: ['*', '/srv/site'], body: null },
        { type: 'directive', raw: null, comment: null, matcher: null, name: 'encode', args: ['zstd', 'gzip'], body: null },
        { type: 'directive', raw: null, comment: null, matcher: null, name: 'file_server', args: [], body: null },
      );
    } else if (kind === 'redirect') {
      items.push(
        { type: 'directive', raw: null, comment: null, matcher: null, name: 'redir', args: ['https://example.com{uri}', 'permanent'], body: null },
      );
    }
    model = {
      kind: 'site', leading: [], header: { raw: null, addresses: existingAddrs, comment: null },
      matcher: null, handle: null, close: null,
      style: { indent, base: '' },
      items,
    };
    modelGen++;
    version++;
    render();
  }

  async function save() {
    if (!settled) return;
    busy = true;
    error = '';
    try {
      if (adding) {
        const r = await api('/caddy/sites/add', { method: 'POST', body: { text, file_hash: form.file_hash } });
        onadded?.(r.hosts ?? (model ? hostsOf(model) : []));
      } else {
        const r = await api('/caddy/sites/edit', { method: 'POST', body: { host, hash: block.hash, text } });
        onsaved?.(r.hosts ?? block.hosts, site);
      }
    } catch (e) {
      error = e.message;
      busy = false;
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onclose?.()}>
  <div class="panel modal" class:wide={mode === 'visual'} role="dialog" aria-modal="true" aria-labelledby="se-title">
    <div class="top">
      <h2 id="se-title">{adding ? 'Add site' : `Edit ${block?.hosts.join(', ') ?? host}`}</h2>
      <span class="grow"></span>
      {#if (block || form) && !split && !initializing}
        <div class="seg" role="tablist">
          <button role="tab" aria-selected={mode === 'visual'} class:on={mode === 'visual'}
            disabled={busy || !settled || (!visualOk && mode !== 'visual')} onclick={toVisual}><LayoutPanelLeft size={14} /> Visual</button>
          <button role="tab" aria-selected={mode === 'text'} class:on={mode === 'text'}
            disabled={busy || !settled} onclick={toText}><Code size={14} /> Text</button>
        </div>
      {/if}
      <button class="ghost icon-btn" aria-label="Close" disabled={busy} onclick={() => onclose?.()}><X size={16} /></button>
    </div>

    {#if block?.parent}<p class="muted">This block lives inside <code>{block.parent}</code>.</p>{/if}
    {#if adding && form?.expected_ips?.length}
      <p class="muted small">DNS should point at {form.expected_ips.join(', ')}.</p>
    {/if}
    {#if adding && mode === 'visual' && model}
      <div class="tpl-bar">
        <span class="muted small">Starter template:</span>
        <button class="ghost small-btn" onclick={() => applyTemplate('docker')}>Docker proxy</button>
        <button class="ghost small-btn" onclick={() => applyTemplate('lan')}>LAN-only proxy</button>
        <button class="ghost small-btn" onclick={() => applyTemplate('static')}>Static site</button>
        <button class="ghost small-btn" onclick={() => applyTemplate('redirect')}>Redirect</button>
      </div>
    {/if}
    {#if visualError}<div class="banner"><TriangleAlert size={16} /><span>Can't open this in visual mode: {visualError}</span></div>{/if}

    {#if loadError}
      <div class="error">{loadError}</div>
    {:else if split}
      <p class="error">{blocker}</p>
      <pre class="plain">{block.text}</pre>
    {:else if mode === 'visual' && model}
      <div class="cols">
        <div class="cards">
          {#key modelGen}
            <AddressesCard {model} {onchange} snippetBodies={form?.snippet_bodies ?? {}} />
            <HttpsCard {model} {onchange} snippetBodies={form?.snippet_bodies ?? {}} />
            <SnippetsCard {model} {onchange} snippets={form?.snippets ?? []} snippetBodies={form?.snippet_bodies ?? {}} />
            <RoutesCard {model} {onchange} {track} snippetBodies={form?.snippet_bodies ?? {}} containers={form?.containers ?? []} dockerError={form?.docker_error ?? null}
              upstreams={site?.upstreams ?? []} />
            <OptionsCard {model} {onchange} {track} {gate} snippetBodies={form?.snippet_bodies ?? {}} orderOverrides={!!form?.order_overrides} />
            <AdvancedCard {model} {onchange} />
          {/key}
        </div>
        <div class="side">
          <BlockEditor {text} {original} readonly />
          {#if rendering}<div class="muted small">Updating preview…</div>
          {:else if pending}<div class="muted small">Waiting for a change to finish…</div>
          {:else if renderedVersion !== version}
            <div class="muted small">Preview is out of date. <button class="ghost small-btn" onclick={render}>Retry</button></div>
          {/if}
        </div>
      </div>
    {:else if mode === 'text' && (block || form) && !initializing}
      <BlockEditor {text} {original} onchange={editText} locked={busy} />
    {:else}
      <p class="muted">Loading…</p>
    {/if}

    {#if error}<div class="notice err msg"><CircleAlert size={16} /><span class="mono">{error}</span></div>{/if}
    {#if isValid}<div class="notice msg"><CircleCheck size={16} /><span>Caddyfile parses.</span></div>{/if}
    {#if blocker && !split && (changed || Object.keys(gates).length)}<div class="muted small hint">{blocker}</div>{/if}
    <div class="buttons foot">
      <button class="ghost" disabled={busy} onclick={() => onclose?.()}>Cancel</button>
      <button class="ghost" disabled={!ready} onclick={validate}><CheckCheck size={14} /> Validate</button>
      <button disabled={!ready} onclick={save}><Save size={14} /> {adding ? 'Add and reload Caddy' : 'Save and reload Caddy'}</button>
    </div>
  </div>
</div>

<style>
  .modal { width: 100%; max-width: 760px; max-height: 92vh; overflow: auto; box-sizing: border-box; }
  .modal.wide { max-width: 1280px; }
  .top { display: flex; align-items: center; gap: 12px; margin: -22px -22px 16px; padding: 14px 22px; border-bottom: 1px solid var(--border); position: sticky; top: -22px; background: var(--panel); z-index: 2; }
  .top h2 { margin: 0; font-size: 17px; word-break: break-all; }
  .grow { flex: 1; }
  .seg { flex: none; }
  .cols { display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); gap: 16px; align-items: start; }
  .cards { display: flex; flex-direction: column; gap: 12px; min-width: 0; }
  .side { position: sticky; top: 0; min-width: 0; }
  @media (max-width: 900px) { .cols { grid-template-columns: 1fr; } .side { position: static; } }
  .plain { background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 12px; overflow: auto; max-height: 40vh; }
  .small { font-size: 12px; }
  .small-btn { padding: 2px 8px; font-size: 12px; }
  .hint { margin-top: 8px; }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; }
  .foot { margin: 18px -22px -22px; padding: 14px 22px; border-top: 1px solid var(--border); background: var(--panel); position: sticky; bottom: -22px; }
  .msg { margin: 12px 0 0; }
  .msg .mono { white-space: pre-wrap; word-break: break-word; }
  .tpl-bar { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; margin: 0 0 12px; }
</style>
