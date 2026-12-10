<script>
  import { startAuthentication, browserSupportsWebAuthn } from '@simplewebauthn/browser';
  import { api } from './lib/api.js';
  import { KeyRound, LogIn } from '@lucide/svelte';
  import ThemeToggle from './lib/ThemeToggle.svelte';

  let { onlogin } = $props();
  let email = $state(localStorage.getItem('cs_email') || '');
  let password = $state('');
  let error = $state('');
  let busy = $state(false);

  async function run(fn) {
    error = '';
    busy = true;
    try {
      const u = await fn();
      try { localStorage.setItem('cs_email', u.email); } catch {}
      onlogin(u);
    } catch (e) {
      error = e.name === 'NotAllowedError' ? 'Passkey prompt was cancelled' : e.message;
    } finally {
      busy = false;
    }
  }

  const loginPassword = (e) => {
    e.preventDefault();
    run(() => api('/auth/login', { method: 'POST', body: { email, password } }));
  };

  const loginPasskey = () =>
    run(async () => {
      const { challenge_id, options } = await api('/auth/passkey/login/start', { method: 'POST' });
      const credential = await startAuthentication({ optionsJSON: options.publicKey });
      return api('/auth/passkey/login/finish', { method: 'POST', body: { challenge_id, credential } });
    });
</script>

<div class="wrap">
  <form class="panel" onsubmit={loginPassword}>
    <img class="logo" src="/icon-192.png" alt="" width="56" height="56" />
    <h1>Sign in to Caddyshack</h1>
    <p class="muted">Manage the sites your Caddy server runs.</p>
    {#if browserSupportsWebAuthn()}
      <button type="button" class="ghost passkey" disabled={busy} onclick={loginPasskey}><KeyRound size={16} /> Sign in with a passkey</button>
      <div class="or"><span>or use your password</span></div>
    {/if}
    <label for="email">Email</label>
    <input id="email" type="email" autocomplete="username webauthn" bind:value={email} required />
    <label for="pw">Password</label>
    <input id="pw" type="password" autocomplete="current-password" bind:value={password} />
    <button type="submit" disabled={busy || !password}><LogIn size={16} /> Sign in</button>
    {#if error}<div class="error">{error}</div>{/if}
  </form>
  <div class="themebox"><ThemeToggle /></div>
</div>

<style>
  .wrap {
    min-height: 100vh; display: grid; place-items: center; align-content: center; gap: 16px; padding: 16px;
    background: radial-gradient(900px 500px at 50% -10%, color-mix(in srgb, var(--brand) 22%, transparent), transparent 70%),
      radial-gradient(700px 400px at 90% 110%, color-mix(in srgb, var(--accent2) 16%, transparent), transparent 70%);
  }
  form { width: 100%; max-width: 380px; padding: 32px 28px; text-align: left; box-shadow: var(--shadow-lg); }
  .logo { display: block; margin: 0 auto 16px; border-radius: 14px; box-shadow: 0 8px 24px rgba(13, 148, 136, .35); }
  h1 { margin: 0 0 4px; font-size: 20px; text-align: center; }
  form > p { text-align: center; margin: 0 0 20px; }
  form > button { width: 100%; margin-top: 18px; padding: 9px 13px; }
  form > button.passkey { margin-top: 0; }
  .or { text-align: center; color: var(--faint); font-size: 12px; margin-top: 22px; border-top: 1px solid var(--border); }
  .or span { position: relative; top: -10px; background: var(--panel); padding: 0 10px; }
  .themebox { width: 120px; }
</style>
