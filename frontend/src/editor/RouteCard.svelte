<script>
  import { untrack } from 'svelte';
  import { api } from '../lib/api.js';
  import { routeAction, touch, replaceAction, actionBlocked, latestOnly, proxyHasTransport, proxyBlockUpstream, bareUpstream, setFirstUpstream, pasteUpstream, proxyUsesHttps, setProxyHttps, fileServerOwnRoot } from '../lib/model.js';
  import UpstreamPicker from './UpstreamPicker.svelte';

  // item: top-level route item (bare proxy/file_server/redir/respond, or a route block). Mutated in place.
  // matcherDef: string|null, definition of an "@name" matcher (read-only display).
  // containers, dockerError: from site-form. upstreams: Dashboard site.upstreams.
  // onchange(): after any in-place mutation. onreplace(newItem): swap this item for another (action change).
  // style: the model's style (to render this item for Custom). track(promise): report async work to SiteEditor.
  let { item, matcherDef = null, containers = [], dockerError = null, upstreams = [], style, track = (p) => p, onchange, onreplace, snippetBodies = {}, model = null } = $props();
  const site = $derived(model ?? { items: [item] }); // the whole site, for the action gate

  const uid = $props.id();
  const info = $derived(routeAction(item));
  const act = $derived(info.action);
  const kind = $derived(info.kind);
  const named = $derived(item.matcher?.startsWith('@'));
  const isBlock = $derived(item.type === 'route');
  const ACTIONS = [['proxy', 'Proxy'], ['file_server', 'Files'], ['redir', 'Redirect'], ['respond', 'Respond'], ['custom', 'Custom']];

  const HEADER_PRESETS = {
    host: [['up', 'Host', '{host}']],
    upstream_host: [['up', 'Host', '{upstream_hostport}']],
    forwarded: [
      ['up', 'X-Forwarded-Host', '{host}'],
      ['up', 'X-Forwarded-Proto', '{scheme}'],
      ['up', 'X-Forwarded-For', '{remote_host}'],
    ],
  };

  function changed(...items) {
    for (const i of items) if (i) touch(i);
    onchange?.();
  }

  function setMatcher(v) {
    const m = v.trim();
    item.matcher = m === '' || m === '*' ? null : m;
    changed(item);
  }

  // Sites with authentication or unchecked imports can't switch routes to a redirect or
  // fixed response (see actionBlocked).
  const authNote = $derived(sel !== 'redir' && sel !== 'respond' ? actionBlocked(site, 'redir', snippetBodies) : null);
  function switchTo(k) {
    if (k !== 'custom') customLoad.cancel(); // a pending Custom load must not apply later
    if (k === kind) { custom = false; return; } // includes leaving a Custom draft unapplied
    if (k !== 'custom' && actionBlocked(site, k, snippetBodies)) return;
    custom = k === 'custom';
    if (custom) { loadCustom(); return; }
    // Route blocks keep their wrapper and companions; only the action is swapped.
    const n = replaceAction(item, k, snippetBodies, site);
    if (n === item) changed(item);
    else onreplace?.(n);
  }

  // ---- proxy ----
  const hasScheme = (u) => /^https?:\/\//i.test(u);
  const bare = bareUpstream;
  const first = $derived(act?.upstreams?.[0] ?? '');
  const isHttps = $derived(kind === 'proxy' && !!act && proxyUsesHttps(act)); // upstreams and transport
  const hasTransport = $derived(kind === 'proxy' && !!act && proxyHasTransport(act));

  // The picker shows the dial without a scheme; a pasted scheme switches the whole proxy's
  // protocol (pasteUpstream -> setProxyHttps).
  function setUpstream(v) {
    pasteUpstream(act, v, isHttps);
    changed(act);
  }
  function setHttps(on) {
    if (!bare(first) || hasTransport) return;
    setProxyHttps(act, on);
    changed(act);
  }
  function addPreset(e) {
    const rows = HEADER_PRESETS[e.currentTarget.value];
    e.currentTarget.value = '';
    if (!rows) return;
    for (const [dir, name, value] of rows) {
      if (!act.headers.some((h) => h.dir === dir && h.name === name && h.value === value)) act.headers.push({ dir, name, value });
    }
    changed(act);
  }
  function delHeader(i) {
    act.headers.splice(i, 1);
    changed(act);
  }

  const codeOptions = $derived([...new Set(['301', '302', '307', '308', String(act?.code ?? '302')])]);

  // ---- files ----
  const rootItem = $derived(info.companions.find((c) => c.type === 'root'));
  const spaItem = $derived(info.companions.find((c) => c.type === 'try_files'));
  const isSpa = $derived(!!spaItem && spaItem.args.join(' ') === '{path} /index.html');

  function setRoot(v) {
    rootItem.path = v;
    changed(rootItem);
  }
  function setSpa(on) {
    if (on && !spaItem) {
      const tf = { type: 'try_files', raw: null, comment: null, matcher: null, args: ['{path}', '/index.html'] };
      const at = item.items.indexOf(act);
      item.items.splice(at < 0 ? item.items.length : at, 0, tf);
    } else if (!on && spaItem) {
      item.items.splice(item.items.indexOf(spaItem), 1);
    }
    onchange?.();
  }

  // ---- custom ----
  let custom = $state(false);
  let customText = $state('');
  let customReady = $state(false); // customText holds the server rendering of this item
  let customError = $state('');
  const customLoad = latestOnly(); // only the newest render result applies
  // Start Custom from the item exactly as it will be saved (synthesized edits included).
  function loadCustom() {
    customReady = false;
    customError = '';
    const body = { item: $state.snapshot(item), style: $state.snapshot(style) };
    const live = customLoad.next((f) => f()); // runs f only if this is still the newest load
    track(api('/caddy/sites/render', { method: 'POST', body })
      .then((r) => live(() => {
        const lines = r.text.split('\n');
        const indent = Math.min(...lines.filter((l) => l.trim()).map((l) => l.match(/^\s*/)[0].length));
        customText = lines.map((l) => l.slice(Math.min(indent, l.match(/^\s*/)[0].length))).join('\n');
        customReady = true;
      }))
      .catch((e) => live(() => { customError = `Couldn't load this route as text: ${e.message}`; })));
  }
  untrack(() => { if (kind === 'custom') loadCustom(); }); // once, when the card opens
  function applyCustom() {
    if (!customReady || !customText.trim()) return;
    const lines = customText.split('\n');
    const indent = (lines.find((l) => l.trim()) || '').match(/^\s*/)[0].length;
    const n = { type: 'other', raw: null, comment: null, matcher: null, lines: lines.map((l) => l.slice(Math.min(indent, l.match(/^\s*/)[0].length))) };
    custom = false;
    onreplace?.(n);
  }
  const showCustom = $derived(custom || kind === 'custom');
  const exactPath = $derived(!!item.matcher && item.matcher.startsWith('/') && !item.matcher.includes('*'));
  const sel = $derived(custom ? 'custom' : kind);
</script>

<div class="route">
  <div class="line">
    <div class="grow">
      {#if named}
        <div class="lbl">Matches</div>
        <div class="mono">{item.matcher}{matcherDef ? ` ${matcherDef}` : ''} <span class="muted">(defined elsewhere, read-only)</span></div>
      {:else}
        <label for="{uid}-m">Matches</label>
        <input id="{uid}-m" class="mono" placeholder="* (everything) or /path/*" value={item.matcher ?? '*'} disabled={showCustom}
          onchange={(e) => setMatcher(e.currentTarget.value)} />
        <p class="muted small">
          <span class="mono">/api/*</span> matches everything under /api/;
          <span class="mono">/api</span> matches only that exact path.
          {#if exactPath}<span class="warn">This matches only <span class="mono">{item.matcher}</span> exactly.</span>{/if}
        </p>
      {/if}
    </div>
    <div>
      <label for="{uid}-a">Action</label>
      <select id="{uid}-a" value={sel} onchange={(e) => switchTo(e.currentTarget.value)}>
        {#each ACTIONS as [v, t]}<option value={v} disabled={v !== sel && v !== 'custom' && !!actionBlocked(site, v, snippetBodies)}>{t}</option>{/each}
      </select>
      {#if authNote}<p class="muted small">Redirect and Respond are unavailable. {authNote}</p>{/if}
    </div>
  </div>

  {#if showCustom}
    <label for="{uid}-raw">Raw lines</label>
    <textarea id="{uid}-raw" rows="6" spellcheck="false" bind:value={customText} readonly={!customReady}></textarea>
    {#if customError}<p class="err small">{customError} <button class="ghost small-btn" onclick={loadCustom}>Retry</button></p>
    {:else if !customReady}<p class="muted small">Loading…</p>{/if}
    <p class="muted small">Applying saves these lines as one custom directive, which is then managed in Advanced instead of Routes.</p>
    <button class="ghost" disabled={!customReady || !customText.trim()} onclick={applyCustom}>Apply</button>
  {:else if kind === 'proxy' && act}
    <div class="lbl">Upstream</div>
    {#if !act.upstreams.length && proxyBlockUpstream(act)}
      <p class="muted small">Upstream is defined in the block (read-only here). Edit it as Custom or in the Caddyfile.</p>
    {:else}
    <UpstreamPicker value={bare(first)} {containers} {dockerError} {upstreams} https={isHttps} onchange={setUpstream} />
    {/if}
    {#if act.upstreams.length > 1}
      <p class="muted small">Also: <span class="mono">{act.upstreams.slice(1).join(' ')}</span></p>
    {/if}
    <div class="checks">
      <label class="check"><input type="checkbox" checked={isHttps} disabled={!bare(first) || hasTransport} onchange={(e) => setHttps(e.currentTarget.checked)} /> Upstream uses HTTPS</label>
      <label class="check"><input type="checkbox" checked={act.tls_insecure} disabled={hasTransport && !act.tls_insecure}
        onchange={(e) => { act.tls_insecure = e.currentTarget.checked; if (act.tls_insecure) setProxyHttps(act, true); changed(act); }} /> Skip TLS verification</label>
    </div>
    {#if hasTransport}
      <p class="muted small">HTTPS to the upstream is set by this proxy's own <span class="mono">transport</span> settings (below), so the HTTPS checkbox is off; edit it in text mode.</p>
    {/if}
    {#if hasTransport && !act.tls_insecure}
      <p class="muted small">This proxy has its own <span class="mono">transport</span> settings (below); add <span class="mono">tls_insecure_skip_verify</span> there in text mode.</p>
    {/if}
    <div class="lbl">Headers</div>
    {#each act.headers as h, i}
      <div class="hdr mono">
        <span>{h.dir === 'up' ? 'header_up' : 'header_down'} {h.name}{h.value != null ? ` ${h.value}` : ''}</span>
        <button class="ghost small-btn" aria-label="Delete header" onclick={() => delHeader(i)}>Delete</button>
      </div>
    {/each}
    <select onchange={addPreset} aria-label="Add header preset">
      <option value="">Add header preset…</option>
      <option value="host">Pass Host header</option>
      <option value="upstream_host">Use upstream Host</option>
      <option value="forwarded">Standard forwarded headers</option>
    </select>
    {#if act.extra.length}
      <div class="lbl">Other settings (kept verbatim)</div>
      <pre class="mono">{act.extra.join('\n')}</pre>
    {/if}
  {:else if kind === 'file_server' && act}
    {#if fileServerOwnRoot(act)}
      <div class="lbl">Root</div>
      <p class="muted small">Files are served from the <span class="mono">root</span> set inside <span class="mono">file_server</span>{rootItem ? `, not ${rootItem.path}` : ''}. Edit it as Custom or in the Caddyfile.</p>
    {:else if rootItem}
      <label for="{uid}-root">Root</label>
      <input id="{uid}-root" class="mono" value={rootItem.path} oninput={(e) => setRoot(e.currentTarget.value)} />
    {:else}
      <p class="muted small">Root is set outside this route.</p>
    {/if}
    <div class="checks">
      <label class="check"><input type="checkbox" checked={act.browse} onchange={(e) => { act.browse = e.currentTarget.checked; changed(act); }} /> Directory browsing</label>
      {#if isBlock}
        <label class="check"><input type="checkbox" checked={isSpa} disabled={!!spaItem && !isSpa} onchange={(e) => setSpa(e.currentTarget.checked)} /> Single-page app (try_files {'{path}'} /index.html)</label>
      {/if}
    </div>
  {:else if kind === 'redir' && act}
    <label for="{uid}-to">Redirect to</label>
    <input id="{uid}-to" class="mono" placeholder="https://example.com{'{uri}'}" value={act.to} oninput={(e) => { act.to = e.currentTarget.value; changed(act); }} />
    <label for="{uid}-code">Code</label>
    <!-- Caddy's default for an omitted code is 302; other written codes are listed as is. -->
    <select id="{uid}-code" value={String(act.code ?? '302')} onchange={(e) => { act.code = e.currentTarget.value; changed(act); }}>
      {#each codeOptions as c}<option value={c}>{c}{act.code == null && c === '302' ? ' (default)' : ''}</option>{/each}
    </select>
  {:else if kind === 'respond' && act}
    <label for="{uid}-body">Body</label>
    <textarea id="{uid}-body" rows="3" spellcheck="false" value={act.body ?? ''} oninput={(e) => { act.body = e.currentTarget.value || null; changed(act); }}></textarea>
    <label for="{uid}-status">Status</label>
    <input id="{uid}-status" type="number" min="100" max="599" value={act.status ?? ''} oninput={(e) => { act.status = e.currentTarget.value ? Number(e.currentTarget.value) : null; changed(act); }} />
    {#if act.extra.length}<pre class="mono">{act.extra.join('\n')}</pre>{/if}
  {/if}
</div>

<style>
  .route { display: flex; flex-direction: column; }
  .lbl { color: var(--muted); font-size: 12px; margin: 12px 0 4px; }
  .line { display: flex; gap: 10px; align-items: flex-end; flex-wrap: wrap; }
  .grow { flex: 1; min-width: 180px; }
  select, textarea { width: 100%; font: inherit; background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 6px; padding: 8px; }
  .line select { width: auto; }
  textarea { font-family: ui-monospace, monospace; }
  pre { background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 8px; margin: 0; overflow: auto; }
  .checks { display: flex; flex-wrap: wrap; gap: 4px 16px; margin-top: 8px; }
  .check { display: flex; align-items: center; gap: 6px; margin: 0; color: var(--text); font-size: 13px; }
  .check input { width: auto; }
  .hdr { display: flex; justify-content: space-between; align-items: center; gap: 8px; padding: 2px 0; }
  .small { font-size: 12px; }
  .small-btn { padding: 2px 8px; font-size: 12px; }
  .warn { color: var(--warn); }
  .err { color: var(--bad); }
</style>
