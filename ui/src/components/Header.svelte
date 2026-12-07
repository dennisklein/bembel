<script lang="ts">
  import { router } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';

  let q = $state('');

  $effect(() => {
    if (router.route.name === 'search') q = router.url.searchParams.get('q') ?? '';
  });

  function search(event: SubmitEvent) {
    event.preventDefault();
    if (q.trim()) router.navigate(router.href('/search', { q: q.trim() }));
  }

  const isAdmin = $derived(session.isLandscapeAdmin || session.spaces.some((s) => session.can(s.name, 'space.admin')));
</script>

<header class="no-print">
  <a class="skip" href="#main">Skip to the content</a>
  <a class="brand" href={router.href('/')}>Bembel</a>
  <nav aria-label="Main">
    <ul class="list-plain">
      <li><a href={router.href('/')} aria-current={router.route.name === 'desk' ? 'page' : undefined}>Desk</a></li>
      <li><a href={router.href('/me')} aria-current={router.route.name === 'me' ? 'page' : undefined}>Me</a></li>
      {#if isAdmin}
        <li><a href={router.href('/admin')} aria-current={router.route.name.startsWith('admin') ? 'page' : undefined}>Admin</a></li>
      {/if}
    </ul>
  </nav>
  <form role="search" onsubmit={search}>
    <label for="global-search" class="visually-hidden">Search records</label>
    <input id="global-search" type="search" bind:value={q} placeholder="Search records" />
    <button type="submit">Search</button>
  </form>
  {#if session.me}<span class="who">{session.me.subject.handle}</span>{/if}
</header>

<style>
  header {
    position: sticky;
    top: 0;
    z-index: 10;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem 1rem;
    min-height: 3rem;
    padding: 0.25rem 1rem;
    background: var(--bg);
    border-bottom: 1px solid var(--border);
  }

  @media (max-width: 639.98px) {
    header {
      position: static;
    }
  }

  .skip {
    position: absolute;
    left: -100vw;
  }

  .skip:focus {
    position: static;
  }

  .brand {
    font-weight: 800;
    font-size: 1.125rem;
    color: var(--fg);
    text-decoration: none;
  }

  ul {
    display: flex;
    gap: 0.75rem;
  }

  nav a[aria-current='page'] {
    font-weight: 700;
  }

  form {
    display: flex;
    gap: 0.25rem;
    margin-left: auto;
  }

  .who {
    color: var(--fg-muted);
  }

  @media (max-width: 639.98px) {
    header {
      position: static;
    }

    form {
      margin-left: 0;
      width: 100%;
    }

    form input {
      flex: 1;
    }
  }
</style>
