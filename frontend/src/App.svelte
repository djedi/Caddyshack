<script>
  import { api } from './lib/api.js';
  import Login from './Login.svelte';
  import Dashboard from './Dashboard.svelte';
  import Topology from './Topology.svelte';
  import Logs from './Logs.svelte';
  import ConfigView from './ConfigView.svelte';
  import Security from './Security.svelte';
  import Problems from './Problems.svelte';
  import Settings from './Settings.svelte';
  import ThemeToggle from './lib/ThemeToggle.svelte';
  import { Globe, Network, ScrollText, TriangleAlert, FileCode, ShieldCheck, Settings as SettingsIcon, LogOut, Menu } from '@lucide/svelte';

  const TABS = [
    ['sites', 'Sites', Globe, 'Every site Caddy serves, with upstream health and certificates.'],
    ['topology', 'Topology', Network, 'Visual map of domains, Caddy routing rules and upstream networks.'],
    ['problems', 'Problems', TriangleAlert, 'Down upstreams, failing certificates and DNS that points elsewhere.'],
    ['logs', 'Logs', ScrollText, 'Live Caddy logs and request activity, filterable by site and status.'],
    ['config', 'Config', FileCode, 'The running configuration, the Caddyfile and its change history.'],
    ['security', 'Security', ShieldCheck, 'Passkeys and password for your account.'],
    ['settings', 'Settings', SettingsIcon, 'DNS providers and server details.'],
  ];
  const current = $derived(TABS.find((t) => t[0] === tab) ?? TABS[0]);
  let navOpen = $state(false);

  let user = $state(null);
  let checked = $state(false);
  let tab = $state(location.hash.slice(1) || 'sites');
  let problemCount = $state(0);
  let healthVersion = $state(0); // bumped after App re-runs the health check, so Problems reloads
  let logHost = $state('');

  function openLogs(host) {
    logHost = host || '';
    tab = 'logs';
    navOpen = false;
  }

  $effect(() => { location.hash = tab; });

  // Unmuted errors + warnings only; info-level and muted problems don't count toward the badge.
  const setCount = (problems) => (problemCount = problems.filter((p) => !p.muted && (p.severity === 'error' || p.severity === 'warn')).length);

  async function loadCount() {
    try {
      setCount((await api('/problems')).problems);
    } catch {
      // Badge is advisory; leave the last known count in place.
    }
  }

  // After a site or DNS change: wait for Caddy's background reload (or DNS), re-run the health
  // check so the snapshot reflects the change, then update the badge and any open Problems tab.
  // Lives here so switching tabs doesn't cancel it.
  let countTimer;
  function refreshCountSoon(ms = 3000) {
    clearTimeout(countTimer);
    countTimer = setTimeout(async () => {
      try {
        await api('/health/refresh', { method: 'POST' });
      } catch {
        // Fall through; the poller will catch up and the count is advisory.
      }
      healthVersion++;
      loadCount();
    }, ms);
  }

  api('/auth/me')
    .then((u) => {
      user = u;
      loadCount();
    })
    .catch(() => {})
    .finally(() => (checked = true));

  async function logout() {
    await api('/auth/logout', { method: 'POST' });
    user = null;
  }
</script>

{#if !checked}
  <div></div>
{:else if !user}
  <Login onlogin={(u) => { user = u; loadCount(); }} />
{:else}
  <div class="shell">
    <aside class:open={navOpen}>
      <div class="brand">
        <img src="/favicon-64.png" alt="" width="30" height="30" />
        <div><div class="name">Caddyshack</div><div class="sub">Caddy control panel</div></div>
        <button class="ghost icon-btn menu" aria-label="Menu" onclick={() => (navOpen = !navOpen)}><Menu size={18} /></button>
      </div>
      <nav>
        {#each TABS as [id, label, Icon]}
          <button class="nav" class:active={tab === id} aria-current={tab === id ? 'page' : undefined} onclick={() => { tab = id; navOpen = false; }}>
            <Icon size={17} strokeWidth={1.9} />
            <span class="lbl">{label}</span>
            {#if id === 'problems' && problemCount > 0}<span class="badge">{problemCount}</span>{/if}
          </button>
        {/each}
      </nav>
      <div class="themebox"><ThemeToggle /></div>
      <div class="who">
        <div class="avatar">{user.email[0].toUpperCase()}</div>
        <div class="email" title={user.email}>{user.email}</div>
        <button class="ghost icon-btn" title="Log out" aria-label="Log out" onclick={logout}><LogOut size={15} /></button>
      </div>
    </aside>
    <main>
      <div class="page-head">
        <h1>{current[1]}</h1>
        <p class="muted">{current[3]}</p>
      </div>
      {#if tab === 'sites'}
        <Dashboard onchanged={() => refreshCountSoon()} onopenlogs={openLogs} />
      {:else if tab === 'topology'}
        <Topology onchanged={() => refreshCountSoon()} onopenlogs={openLogs} />
      {:else if tab === 'problems'}
        <Problems onchanged={refreshCountSoon} onloaded={setCount} {healthVersion} />
      {:else if tab === 'logs'}
        <Logs initialHost={logHost} />
      {:else if tab === 'config'}
        <ConfigView onchanged={() => refreshCountSoon()} />
      {:else if tab === 'security'}
        <Security {user} />
      {:else}
        <Settings />
      {/if}
    </main>
  </div>
{/if}

<style>
  .shell { display: grid; grid-template-columns: 236px minmax(0, 1fr); min-height: 100vh; }
  aside {
    position: sticky; top: 0; height: 100vh; display: flex; flex-direction: column; gap: 6px;
    padding: 16px 12px; background: var(--panel); border-right: 1px solid var(--border);
  }
  .brand { display: flex; align-items: center; gap: 10px; padding: 4px 8px 16px; }
  .brand img { border-radius: 8px; box-shadow: 0 2px 8px rgba(13, 148, 136, .35); }
  .name { font-weight: 700; font-size: 15px; letter-spacing: -.01em; }
  .sub { font-size: 11.5px; color: var(--muted); }
  .menu { display: none; margin-left: auto; }
  nav { display: flex; flex-direction: column; gap: 2px; flex: 1; }
  .nav {
    justify-content: flex-start; gap: 10px; width: 100%; padding: 8px 10px; background: transparent; box-shadow: none;
    color: var(--muted); font-weight: 500; font-size: 13.5px; border: 0; position: relative;
  }
  .nav:hover { background: var(--panel2); color: var(--text); }
  .nav.active { background: var(--accent-soft); color: var(--text); }
  .nav.active :global(svg) { color: var(--accent); }
  .nav.active::before { content: ''; position: absolute; left: -12px; top: 8px; bottom: 8px; width: 3px; border-radius: 0 3px 3px 0; background: var(--accent); }
  .lbl { flex: 1; text-align: left; }
  .badge { min-width: 20px; padding: 0 6px; border-radius: 10px; background: var(--bad); color: #fff; font-size: 11px; font-weight: 700; line-height: 18px; text-align: center; }
  .themebox { padding: 0 8px 10px; }
  .who { display: flex; align-items: center; gap: 9px; padding: 10px 8px 2px; border-top: 1px solid var(--border); }
  .avatar { flex: none; width: 28px; height: 28px; border-radius: 50%; display: grid; place-items: center; font-weight: 700; font-size: 12px; color: #fff; background: linear-gradient(135deg, var(--brand), var(--accent2)); }
  .email { flex: 1; min-width: 0; font-size: 12.5px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  main { padding: 28px 32px 48px; max-width: 1440px; width: 100%; margin: 0 auto; }
  .page-head { margin-bottom: 20px; }
  .page-head h1 { margin: 0; font-size: 22px; font-weight: 700; }
  .page-head p { margin: 2px 0 0; }
  @media (max-width: 820px) {
    .shell { grid-template-columns: minmax(0, 1fr); }
    aside { position: sticky; height: auto; z-index: 10; flex-direction: column; padding: 10px 16px; border-right: 0; border-bottom: 1px solid var(--border); }
    .brand { padding: 0; }
    .menu { display: inline-flex; }
    aside:not(.open) nav, aside:not(.open) .who, aside:not(.open) .themebox { display: none; }
    .nav.active::before { display: none; }
    main { padding: 20px 16px 40px; }
  }
</style>
