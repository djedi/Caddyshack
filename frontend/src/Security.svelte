<script>
  import { startRegistration, browserSupportsWebAuthn } from '@simplewebauthn/browser';
  import { api } from './lib/api.js';
  import { KeyRound, Fingerprint, Lock, Plus, Trash2 } from '@lucide/svelte';

  let { user } = $props();
  let keys = $state([]);
  let name = $state('');
  let pkMsg = $state('');
  let pkErr = $state('');
  let current = $state('');
  let next = $state('');
  let pwMsg = $state('');
  let pwErr = $state('');

  const load = () => api('/passkeys').then((k) => (keys = k));
  load();

  const fmt = (t) => (t ? new Date(t * 1000).toLocaleString() : 'never');

  async function addPasskey() {
    pkMsg = pkErr = '';
    try {
      const options = await api('/passkeys/register/start', { method: 'POST' });
      const credential = await startRegistration({ optionsJSON: options.publicKey });
      await api('/passkeys/register/finish', { method: 'POST', body: { name, credential } });
      name = '';
      pkMsg = 'Passkey added. You can now sign in with it.';
      load();
    } catch (e) {
      pkErr = e.name === 'NotAllowedError' ? 'Passkey prompt was cancelled' : e.message;
    }
  }

  async function remove(k) {
    pkMsg = pkErr = '';
    try {
      await api(`/passkeys/${k.id}`, { method: 'DELETE' });
      load();
    } catch (e) {
      pkErr = e.message;
    }
  }

  async function changePassword(e) {
    e.preventDefault();
    pwMsg = pwErr = '';
    try {
      await api('/auth/password', { method: 'POST', body: { current, new: next } });
      current = next = '';
      pwMsg = 'Password changed. Other sessions were signed out.';
    } catch (e) {
      pwErr = e.message;
    }
  }
</script>

<div class="grid">
  <section class="panel">
    <h2><span class="hi"><Fingerprint size={16} /></span>Passkeys</h2>
    <p class="muted">Sign in as {user.email} with Touch ID, Face ID, Windows Hello, or a security key.</p>
    {#each keys as k}
      <div class="key">
        <div class="kn"><span class="kico"><KeyRound size={15} /></span><div><b>{k.name}</b><div class="muted small">Added {fmt(k.created_at)} · Last used {fmt(k.last_used_at)}</div></div></div>
        <button class="danger" onclick={() => remove(k)}><Trash2 size={14} /> Remove</button>
      </div>
    {:else}
      <p class="muted">No passkeys yet.</p>
    {/each}
    {#if browserSupportsWebAuthn()}
      <label for="pkname">New passkey name</label>
      <div class="add">
        <input id="pkname" placeholder="e.g. MacBook Touch ID" bind:value={name} />
        <button onclick={addPasskey}><Plus size={15} /> Create passkey</button>
      </div>
    {:else}
      <p class="error">This browser doesn't support passkeys.</p>
    {/if}
    {#if pkMsg}<div class="ok">{pkMsg}</div>{/if}
    {#if pkErr}<div class="error">{pkErr}</div>{/if}
  </section>

  <form class="panel" onsubmit={changePassword}>
    <h2><span class="hi"><Lock size={16} /></span>Change password</h2>
    <label for="cur">Current password</label>
    <input id="cur" type="password" autocomplete="current-password" bind:value={current} required />
    <label for="new">New password (10+ characters)</label>
    <input id="new" type="password" autocomplete="new-password" minlength="10" bind:value={next} required />
    <button type="submit">Update password</button>
    {#if pwMsg}<div class="ok">{pwMsg}</div>{/if}
    {#if pwErr}<div class="error">{pwErr}</div>{/if}
  </form>
</div>

<style>
  .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; align-items: start; }
  @media (max-width: 800px) { .grid { grid-template-columns: 1fr; } }
  h2 { margin: 0 0 6px; font-size: 16px; display: flex; align-items: center; gap: 10px; }
  .hi { display: grid; place-items: center; width: 30px; height: 30px; border-radius: 8px; background: var(--accent-soft); color: var(--accent); }
  .key { display: flex; justify-content: space-between; align-items: center; gap: 12px; padding: 12px 0; border-bottom: 1px solid var(--border); }
  .kn { display: flex; align-items: center; gap: 10px; }
  .kico { display: grid; place-items: center; width: 32px; height: 32px; border-radius: 50%; background: var(--panel2); color: var(--muted); border: 1px solid var(--border); }
  .add { display: flex; gap: 8px; }
  .add button { white-space: nowrap; }
  form button { margin-top: 16px; }
</style>
