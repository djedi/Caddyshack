<script>
  import { SlidersHorizontal } from '@lucide/svelte';
  import { api } from '../lib/api.js';
  import {
    getEncode, setEncode, getBasicAuth, setBasicAuth, getIpAllow, setIpAllow,
    getSecurityHeaders, setSecurityHeaders, getLog, setLog, touch, isPresetEntry, setHeaderOp, ipAllowBlocked, unconditional,
    authGate, inheritedDirectives,
  } from '../lib/model.js';

  // track(promise): report async work (password hashing) so SiteEditor holds Save until it lands.
  // gate(key, reason|null): report a reason Save must stay disabled (an enabled but empty setting).
  // snippetBodies: site-form snippet_bodies, to see what imports define.
  let { model, onchange, track = (p) => p, gate = () => {}, snippetBodies = {}, orderOverrides = false } = $props();
  let rev = $state(0);
  const changed = () => { rev++; onchange(); };

  const encode = $derived((rev, !!getEncode(model)));
  const users = $derived((rev, getBasicAuth(model)));
  const cidrs = $derived((rev, getIpAllow(model)));
  const secure = $derived((rev, getSecurityHeaders(model)));
  const logOn = $derived((rev, getLog(model)));
  // What imports already set, and why Basic auth can't be enabled. Inherited/unverifiable
  // auth locks the card; a redirect/fixed response only blocks turning it on.
  const inh = $derived((rev, inheritedDirectives(model, snippetBodies)));
  const gateInfo = $derived((rev, authGate(model, snippetBodies, orderOverrides)));
  const authWhy = $derived(gateInfo.why);
  const authLocked = $derived(!!authWhy && (!users || gateInfo.locked));
  const ipBlocked = $derived((rev, ipAllowBlocked(model, snippetBodies, orderOverrides)));
  // Top-level header entries other than exact security-preset ones: shown as editable rows
  // (a preset header with a different value stays visible here).
  const headerItems = $derived((rev, model.items.filter((it) => it.type === 'header' && unconditional(it))));
  const extraRows = $derived(
    headerItems.flatMap((h) => h.entries.map((e) => ({ h, e })).filter(({ e }) => !isPresetEntry(e))),
  );

  // Toggles that are on but still need input (no users / no CIDRs yet).
  let authOpen = $state(false);
  let ipOpen = $state(false);
  const authOn = $derived(!!users || authOpen);
  const ipOn = $derived(!!cidrs || ipOpen);

  // An enabled toggle with nothing configured writes no directive, so Save would publish
  // the site unprotected: hold it until the setting is completed or turned off.
  $effect(() => { gate('auth', authOn && !users ? 'Basic auth is on but has no users. Add a user or turn it off.' : null); });
  $effect(() => { gate('ip', ipOn && !cidrs ? 'IP allowlist is on but has no addresses. Add one or turn it off.' : null); });
  $effect(() => () => { gate('auth', null); gate('ip', null); });

  // --- basic auth ---
  let newName = $state('');
  let newPass = $state('');
  let busy = $state(false);
  let error = $state('');
  let changing = $state(null); // user name being re-passworded
  let changePass = $state('');
  // Bumped by every auth change that doesn't wait for hashing; a hash finishing after one is dropped.
  let authGen = 0;

  async function hash(password) {
    const r = await api('/caddy/hash-password', { method: 'POST', body: { password } });
    return r.hash;
  }

  async function addUser() {
    const name = newName.trim();
    if (authLocked) return;
    if (!name || !newPass || /\s/.test(name)) { error = 'Enter a user name (no spaces) and a password.'; return; }
    if ((users || []).some((u) => u.name === name)) { error = 'That user already exists.'; return; }
    busy = true; error = '';
    const g = authGen;
    try {
      const h = await track(hash(newPass));
      if (g !== authGen) return;
      setBasicAuth(model, [...(users || []), { name, hash: h }]);
      newName = ''; newPass = ''; authOpen = false;
      changed();
    } catch (e) { error = e.message; } finally { busy = false; }
  }

  async function rehash(u) {
    if (!changePass) return;
    busy = true; error = '';
    const g = authGen;
    try {
      const h = await track(hash(changePass));
      if (g !== authGen) return;
      setBasicAuth(model, users.map((x) => (x.name === u.name ? { name: x.name, hash: h } : x)));
      changing = null; changePass = '';
      changed();
    } catch (e) { error = e.message; } finally { busy = false; }
  }

  function removeUser(u) {
    authGen++;
    setBasicAuth(model, users.filter((x) => x.name !== u.name));
    if (!users || users.length <= 1) authOpen = false;
    changed();
  }

  const trunc = (h) => (h.length > 22 ? h.slice(0, 12) + '…' + h.slice(-6) : h);

  function toggleAuth(on) {
    if (on) { if (!authLocked) authOpen = true; }
    else { authGen++; setBasicAuth(model, null); authOpen = false; changed(); }
  }

  // --- IP allowlist ---
  let newCidr = $state('');
  let cidrErr = $state('');
  const cidrRe = /^([0-9]{1,3}(\.[0-9]{1,3}){3}|[0-9a-fA-F:]+)(\/[0-9]{1,3})?$/;

  function addCidr() {
    const c = newCidr.trim();
    if (!cidrRe.test(c)) { cidrErr = 'Enter an IP or CIDR such as 10.0.0.0/8.'; return; }
    cidrErr = '';
    if (!(cidrs || []).includes(c)) setIpAllow(model, [...(cidrs || []), c], snippetBodies);
    newCidr = ''; ipOpen = false;
    changed();
  }

  function removeCidr(c) {
    const left = cidrs.filter((x) => x !== c);
    setIpAllow(model, left.length ? left : null, snippetBodies);
    if (!left.length) ipOpen = true; // keep the toggle on so a new CIDR can be added
    changed();
  }

  function toggleIp(on) {
    if (on) ipOpen = true;
    else { setIpAllow(model, null, snippetBodies); ipOpen = false; changed(); }
  }

  // --- header rows ---
  function editRow(h, fn) { fn(); touch(h); changed(); }
  function removeRow(h, e) {
    h.entries = h.entries.filter((x) => x !== e);
    touch(h);
    if (!h.entries.length) model.items = model.items.filter((it) => it !== h);
    changed();
  }
</script>

<section class="panel options">
  <h3><SlidersHorizontal size={15} /> Options</h3>

  <div class="opt">
    <label class="check"><input type="checkbox" checked={encode} disabled={!encode && !!inh.encode}
      onchange={(e) => { setEncode(model, e.currentTarget.checked); changed(); }} /> Compression <span class="muted">(zstd, gzip)</span></label>
    {#if inh.encode}<div class="body muted small">Set by snippet "{inh.encode}".</div>{/if}
  </div>

  <div class="opt">
    <label class="check"><input type="checkbox" checked={authOn} disabled={busy || (!authOn && authLocked)}
      onchange={(e) => toggleAuth(e.currentTarget.checked)} /> Basic auth</label>
    {#if authWhy && (authLocked || authOpen)}<div class="body {authOn ? 'err' : 'muted'} small">{authWhy}</div>{/if}
    {#if authOn}
      <div class="body">
        {#each users || [] as u (u.name)}
          <div class="row">
            <strong>{u.name}</strong>
            <code class="muted" title="Password hash (never editable)">{trunc(u.hash)}</code>
            {#if changing === u.name}
              <input type="password" placeholder="New password" bind:value={changePass} autocomplete="new-password" />
              <button class="small-btn" type="button" disabled={busy || !changePass} onclick={() => rehash(u)}>Save</button>
              <button class="ghost small-btn" type="button" onclick={() => { changing = null; changePass = ''; }}>Cancel</button>
            {:else}
              <button class="ghost small-btn" type="button" onclick={() => { changing = u.name; changePass = ''; }}>Change password</button>
              <button class="danger small-btn" type="button" disabled={busy} onclick={() => removeUser(u)}>Remove</button>
            {/if}
          </div>
        {/each}
        {#if !authLocked}
        <div class="row">
          <input placeholder="User name" bind:value={newName} autocomplete="off" />
          <input type="password" placeholder="Password" bind:value={newPass} autocomplete="new-password" />
          <button class="small-btn" type="button" disabled={busy} onclick={addUser}>{busy ? 'Hashing…' : 'Add user'}</button>
        </div>
        {/if}
        {#if error}<div class="err small">{error}</div>{/if}
      </div>
    {/if}
  </div>

  <div class="opt">
    <label class="check"><input type="checkbox" checked={ipOn} disabled={!!ipBlocked && !ipOn}
      onchange={(e) => toggleIp(e.currentTarget.checked)} /> IP allowlist <span class="muted">(others get 403)</span></label>
    {#if ipBlocked}
      <div class="body {ipOn ? 'err' : 'muted'} small">{ipOn ? 'Not enforced: ' : 'Unavailable: '}{ipBlocked}</div>
    {/if}
    {#if ipOn && !ipBlocked}
      <div class="body">
        <div class="row">
          {#each cidrs || [] as c (c)}
            <span class="chip">{c} <button type="button" class="x" aria-label="Remove {c}" onclick={() => removeCidr(c)}>×</button></span>
          {/each}
        </div>
        <div class="row">
          <input placeholder="10.0.0.0/8" bind:value={newCidr}
            onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); addCidr(); } }} />
          <button class="small-btn" type="button" onclick={addCidr}>Add</button>
        </div>
        {#if cidrErr}<div class="err small">{cidrErr}</div>{/if}
      </div>
    {/if}
  </div>

  <div class="opt">
    <label class="check"><input type="checkbox" checked={secure}
      onchange={(e) => { setSecurityHeaders(model, e.currentTarget.checked); changed(); }} /> Security headers
      <span class="muted">(HSTS, nosniff, DENY, Referrer-Policy)</span></label>
    {#if inh.header}<div class="body muted small">Snippet "{inh.header}" also sets headers.</div>{/if}
    {#if extraRows.length}
      <div class="body">
        <div class="muted small">Other headers</div>
        {#each extraRows as { h, e } (e)}
          <div class="row">
            <select value={e.op} onchange={(ev) => editRow(h, () => setHeaderOp(e, ev.currentTarget.value))}>
              <option>set</option><option>add</option><option>del</option><option>defer</option>
            </select>
            <input value={e.name ?? ''} disabled={e.op === 'defer'} placeholder="Header name" oninput={(ev) => editRow(h, () => { e.name = ev.currentTarget.value; })} />
            {#if e.op !== 'del' && e.op !== 'defer'}
              <input value={e.value ?? ''} oninput={(ev) => editRow(h, () => { e.value = ev.currentTarget.value; })} />
            {/if}
            <button class="danger small-btn" type="button" onclick={() => removeRow(h, e)}>Remove</button>
          </div>
        {/each}
      </div>
    {/if}
  </div>

  <div class="opt">
    <label class="check"><input type="checkbox" checked={logOn} disabled={!logOn && !!inh.log}
      onchange={(e) => { setLog(model, e.currentTarget.checked); changed(); }} /> Access log</label>
    {#if inh.log}<div class="body muted small">Set by snippet "{inh.log}".</div>{/if}
  </div>
</section>

<style>
  h3 { margin: 0 0 8px; font-size: 13px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); }
  .opt { margin: 10px 0; }
  .check { display: flex; align-items: center; gap: 8px; margin: 0; color: var(--text); font-size: 14px; }
  .check input { width: auto; }
  .body { margin: 6px 0 0 26px; }
  .row { margin: 4px 0; display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
  .small { font-size: 12px; }
  .small-btn { padding: 4px 10px; font-size: 12px; }
  .err { color: var(--bad); }
  .chip { display: inline-flex; align-items: center; gap: 4px; padding: 2px 4px 2px 10px; border: 1px solid var(--border); border-radius: 999px; background: var(--panel2); font-size: 13px; }
  .x { background: transparent; color: var(--muted); padding: 0 6px; font-size: 16px; line-height: 1; }
  .x:hover { background: transparent; color: var(--bad); }
  select { background: var(--panel2); color: var(--text); border: 1px solid var(--border); border-radius: 6px; padding: 6px; }
</style>
