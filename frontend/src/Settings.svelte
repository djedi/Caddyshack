<script>
  import { api, fmtDate } from './lib/api.js';
  import { Network, Cloud, TriangleAlert, Save, Trash2, CircleCheck, Bell, Send, Plus } from '@lucide/svelte';

  const PROVIDERS = [
    { kind: 'cloudflare', title: 'Cloudflare', fields: [{ key: 'token', label: 'API token', type: 'password' }] },
    {
      kind: 'porkbun',
      title: 'Porkbun',
      fields: [
        { key: 'api_key', label: 'API key', type: 'text' },
        { key: 'secret_key', label: 'Secret key', type: 'password' },
      ],
    },
  ];

  let settings = $state(null);
  let configured = $state({});
  let webhooks = $state([]);
  let whForm = $state({ name: '', kind: 'discord', url: '', grace_secs: 180 });
  let whMsg = $state('');
  let whErr = $state('');
  let whBusy = $state(false);
  let forms = $state({ cloudflare: { token: '' }, porkbun: { api_key: '', secret_key: '' } });
  let msgs = $state({});
  let errs = $state({});
  let pageErr = $state('');

  const SECRET_HINT = 'Set SECRET_KEY in .env (generate one with `openssl rand -hex 32`) and restart Caddyshack.';

  async function load() {
    try {
      const [list, s, wh] = await Promise.all([api('/dns/providers'), api('/settings'), api('/webhooks')]);
      configured = Object.fromEntries(list.map((p) => [p.kind, p]));
      settings = s;
      webhooks = wh.webhooks ?? [];
    } catch (e) {
      pageErr = e.message;
    }
  }
  load();

  async function addWebhook(e) {
    e.preventDefault();
    whBusy = true; whMsg = ''; whErr = '';
    try {
      await api('/webhooks', {
        method: 'POST',
        body: { name: whForm.name.trim(), kind: whForm.kind, url: whForm.url.trim(), grace_secs: Number(whForm.grace_secs) || 0 },
      });
      whForm = { name: '', kind: whForm.kind, url: '', grace_secs: 180 };
      whMsg = 'Webhook added.';
      await load();
    } catch (err) {
      whErr = err.message;
    } finally {
      whBusy = false;
    }
  }

  async function removeWebhook(id) {
    whMsg = ''; whErr = '';
    try {
      await api(`/webhooks/${id}`, { method: 'DELETE' });
      await load();
    } catch (err) {
      whErr = err.message;
    }
  }

  async function testWebhook(wh) {
    whBusy = true; whMsg = ''; whErr = '';
    try {
      await api(`/webhooks/${wh.id}/test`, { method: 'POST' });
      whMsg = `Sent test notification to ${wh.name}.`;
    } catch (err) {
      whErr = `${wh.name}: ${err.message}`;
    } finally {
      whBusy = false;
    }
  }

  async function save(p, e) {
    e.preventDefault();
    msgs[p.kind] = '';
    errs[p.kind] = '';
    const body = Object.fromEntries(p.fields.map((f) => [f.key, forms[p.kind][f.key].trim()]));
    try {
      const res = await api(`/dns/providers/${p.kind}`, { method: 'PUT', body });
      for (const f of p.fields) forms[p.kind][f.key] = '';
      msgs[p.kind] = `Saved${res.label ? ` (${res.label})` : ''}.`;
      await load();
    } catch (err) {
      errs[p.kind] = err.message;
    }
  }

  async function remove(p) {
    msgs[p.kind] = '';
    errs[p.kind] = '';
    try {
      await api(`/dns/providers/${p.kind}`, { method: 'DELETE' });
      msgs[p.kind] = 'Removed.';
      await load();
    } catch (err) {
      errs[p.kind] = err.message;
    }
  }

  // Secret-key problem is shown as a page-level banner, whether it came from a save or from settings.
  let secretErr = $derived(Object.values(errs).some((m) => /SECRET_KEY/.test(m)));
</script>

<div class="stack">
  {#if settings && !settings.secret_key_set}
    <div class="banner"><TriangleAlert size={16} /><span>
      <b>SECRET_KEY is not set.</b> DNS provider credentials cannot be stored or used until it is.
      <div class="mono hint">{SECRET_HINT}</div>
    </span></div>
  {/if}
  {#if secretErr && settings?.secret_key_set !== false}
    <div class="banner"><TriangleAlert size={16} /><span>{SECRET_HINT}</span></div>
  {/if}
  {#if pageErr}<div class="error">{pageErr}</div>{/if}

  {#if settings}
    <section class="panel">
      <h2><span class="hi"><Network size={16} /></span>Expected IPs</h2>
      <p class="muted">Public addresses this server is reached at. DNS fixes point A records at the first one.</p>
      {#if settings.expected_ips?.length}
        {#each settings.expected_ips as ip}
          <span class="pill mono ip">{ip}</span>
        {/each}
      {:else}
        <p class="muted">None configured.</p>
      {/if}
      {#if settings.caddy_container}
        <p class="muted small">
          Caddy container: <span class="mono">{settings.caddy_container}</span>{settings.docker ? '' : ' (Docker unavailable)'}
          · Version: <span class="mono">v{settings.version ?? '2.0.0'}</span>
          · Container restarts: <span class="mono">{settings.docker_allow_restart ? 'enabled' : 'disabled'}</span>
        </p>
      {/if}
    </section>
  {/if}

  <section class="panel">
    <h2><span class="hi"><Bell size={16} /></span>Alert Webhooks</h2>
    <p class="muted small">Notify Discord, Slack, ntfy, or a generic webhook when an unmuted upstream stays down past the grace period or a certificate expires within 7 days.</p>

    {#if webhooks.length}
      <div class="wh-list">
        {#each webhooks as wh (wh.id)}
          <div class="wh-row">
            <div class="wh-info">
              <b>{wh.name}</b>
              <span class="pill">{wh.kind}</span>
              <span class="muted small">grace {wh.grace_secs}s</span>
              <div class="muted mono small truncate">{wh.url}</div>
            </div>
            <div class="wh-acts">
              <button class="ghost small-btn" disabled={whBusy} onclick={() => testWebhook(wh)}><Send size={12} /> Test</button>
              <button class="danger small-btn" onclick={() => removeWebhook(wh.id)}><Trash2 size={12} /></button>
            </div>
          </div>
        {/each}
      </div>
    {/if}

    <form class="wh-form" onsubmit={addWebhook}>
      <div class="wh-grid">
        <div>
          <label for="wh-name">Name</label>
          <input id="wh-name" placeholder="Home Alerts" bind:value={whForm.name} required />
        </div>
        <div>
          <label for="wh-kind">Type</label>
          <select id="wh-kind" bind:value={whForm.kind}>
            <option value="discord">Discord</option>
            <option value="slack">Slack</option>
            <option value="ntfy">ntfy</option>
            <option value="generic">Generic JSON</option>
          </select>
        </div>
        <div>
          <label for="wh-grace">Grace period (sec)</label>
          <input id="wh-grace" type="number" min="0" max="86400" bind:value={whForm.grace_secs} />
        </div>
      </div>
      <label for="wh-url">Webhook URL</label>
      <input id="wh-url" type="url" placeholder="https://ntfy.sh/my-caddy-alerts" bind:value={whForm.url} required />
      <button type="submit" disabled={whBusy}><Plus size={14} /> Add webhook</button>
    </form>
    {#if whMsg}<div class="ok">{whMsg}</div>{/if}
    {#if whErr}<div class="error">{whErr}</div>{/if}
  </section>

  <div class="grid">
    {#each PROVIDERS as p}
      {@const cfg = configured[p.kind]}
      <section class="panel">
        <div class="head">
          <h2><span class="hi"><Cloud size={16} /></span>{p.title}</h2>
          {#if cfg?.error}
            <span class="pill bad">Unusable</span>
          {:else if cfg}
            <span class="pill good"><CircleCheck size={11} /> Configured</span>
          {:else}
            <span class="pill">Not configured</span>
          {/if}
        </div>
        {#if cfg?.error}
          <div class="error">{cfg.error}</div>
        {/if}
        {#if cfg}
          <p class="muted small">Configured, updated {fmtDate(cfg.updated_at)}. Stored values are never shown.</p>
        {:else}
          <p class="muted small">Add credentials to let Caddyshack manage A records for hosts in your {p.title} zones.</p>
        {/if}

        <form onsubmit={(e) => save(p, e)}>
          {#each p.fields as f}
            <label for="{p.kind}-{f.key}">{f.label}</label>
            <input
              id="{p.kind}-{f.key}"
              type={f.type}
              autocomplete="off"
              placeholder={cfg ? 'Enter new value to replace' : ''}
              bind:value={forms[p.kind][f.key]}
              required
            />
          {/each}
          <button type="submit"><Save size={14} /> {cfg ? 'Replace credentials' : 'Save credentials'}</button>
        </form>

        {#if cfg}
          <button class="danger remove" onclick={() => remove(p)}><Trash2 size={14} /> Remove</button>
        {/if}
        {#if msgs[p.kind]}<div class="ok">{msgs[p.kind]}</div>{/if}
        {#if errs[p.kind] && !/SECRET_KEY/.test(errs[p.kind])}<div class="error">{errs[p.kind]}</div>{/if}
      </section>
    {/each}
  </div>
</div>

<style>
  .stack { display: flex; flex-direction: column; gap: 16px; }
  .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; align-items: start; }
  @media (max-width: 800px) { .grid { grid-template-columns: 1fr; } }
  h2 { margin: 0 0 6px; font-size: 16px; display: flex; align-items: center; gap: 10px; }
  .hi { display: grid; place-items: center; width: 30px; height: 30px; border-radius: 8px; background: var(--accent-soft); color: var(--accent); }
  .head { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .hint { margin-top: 6px; }
  .ip { font-size: 12.5px; margin: 2px 6px 2px 0; color: var(--text); }
  .banner { align-items: flex-start; margin: 0; }
  form button { margin-top: 16px; }
  .remove { margin-top: 12px; }
  .wh-list { margin: 10px 0 14px; border-top: 1px solid var(--border); }
  .wh-row { display: flex; justify-content: space-between; align-items: center; gap: 12px; padding: 10px 0; border-bottom: 1px solid var(--border); }
  .wh-info { min-width: 0; flex: 1; display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .wh-acts { display: flex; gap: 6px; flex-shrink: 0; }
  .wh-grid { display: grid; grid-template-columns: 1.5fr 1fr 1fr; gap: 10px; }
  .truncate { width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  @media (max-width: 700px) { .wh-grid { grid-template-columns: 1fr; } }
</style>
