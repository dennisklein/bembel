<script lang="ts">
  // The shell: header, context bar, the page of the route, footer, the live
  // region and the dialogs of the edit flow and the idle session.
  import { onMount, tick, type Component } from 'svelte';
  import ContextBar from './components/ContextBar.svelte';
  import EditDialogs from './components/EditDialogs.svelte';
  import Footer from './components/Footer.svelte';
  import Header from './components/Header.svelte';
  import IdleDialog from './components/IdleDialog.svelte';
  import LiveRegion from './components/LiveRegion.svelte';
  import Loading from './components/Loading.svelte';
  import ProblemNotice from './components/ProblemNotice.svelte';
  import { api } from './lib/api/ops';
  import { contextLabel, type BranchInfo, type ChangeSetInfo, type ReadAt } from './lib/context';
  import { branchInfo, changeSetInfo, current } from './lib/current.svelte';
  import { interceptLinks, router, type RouteName } from './lib/router.svelte';
  import { loginHref, session } from './lib/session.svelte';
  import { title } from './lib/title.svelte';
  import Admin from './pages/Admin.svelte';
  import AdminExports from './pages/AdminExports.svelte';
  import AdminGrants from './pages/AdminGrants.svelte';
  import AdminSpaces from './pages/AdminSpaces.svelte';
  import AdminTeams from './pages/AdminTeams.svelte';
  import BranchPage from './pages/Branch.svelte';
  import ChangeSetPage from './pages/ChangeSet.svelte';
  import Desk from './pages/Desk.svelte';
  import Find from './pages/Find.svelte';
  import Kind from './pages/Kind.svelte';
  import Me from './pages/Me.svelte';
  import NoAccess from './pages/NoAccess.svelte';
  import NotFound from './pages/NotFound.svelte';
  import ScreenPage from './pages/Screen.svelte';
  import Search from './pages/Search.svelte';
  import SpacePage from './pages/Space.svelte';
  import ThingPage from './pages/Thing.svelte';
  import Words from './pages/Words.svelte';

  type Page = Component;

  const PAGES: Record<RouteName, Page> = {
    desk: Desk,
    search: Search,
    find: Find,
    space: SpacePage,
    kind: Kind,
    branch: BranchPage,
    words: Words,
    thing: ThingPage,
    'change-set': ChangeSetPage,
    screen: ScreenPage,
    me: Me,
    admin: Admin,
    'admin-teams': AdminTeams,
    'admin-spaces': AdminSpaces,
    'admin-grants': AdminGrants,
    'admin-exports': AdminExports,
    'not-found': NotFound,
  };

  const route = $derived(router.route);
  const Page = $derived(PAGES[route.name]);
  /** Pages that work without a readable space. */
  const OPEN_PAGES: RouteName[] = ['me', 'admin', 'admin-teams', 'admin-spaces', 'admin-grants', 'not-found'];
  const noAccess = $derived(session.loaded && session.me && session.spaces.length === 0 && !OPEN_PAGES.includes(route.name) && !session.isLandscapeAdmin);

  onMount(() => {
    session.load().then(() => {
      if (session.problem?.status === 401) window.location.assign(loginHref(router.url.pathname + router.url.search));
    });
  });

  // The context of the URL: resolve its branch or change set.
  // It waits for the spaces: a branch id alone does not name its space.
  $effect(() => {
    if (!session.loaded || !session.me) return;
    const { readAt } = router.readAt;
    current.resolve(readAt, route.params.space);
  });

  $effect(() => {
    document.title = `${title.text} · ${contextLabel(current.info)} · Bembel`;
  });

  // After a navigation the focus goes to the heading of the new page.
  let lastVisit = 0;
  $effect(() => {
    const visit = router.visit;
    if (visit === lastVisit) return;
    lastVisit = visit;
    tick().then(() => document.querySelector<HTMLElement>('main h1')?.focus());
  });

  async function options(): Promise<{ branches: BranchInfo[]; changeSets: ChangeSetInfo[] }> {
    const spaces = route.params.space ? [route.params.space] : session.spaces.map((s) => s.name);
    const lists = await Promise.all(
      spaces.map((space) =>
        api.branches(space, route.params.space ? {} : { author: 'me' }).catch(() => []),
      ),
    );
    const branches = lists
      .flat()
      .filter((b) => !b.is_main && (b.state === 'open' || b.state === 'review' || b.state === 'approved'))
      .map(branchInfo);
    const sets = await api.changeSets('open').catch(() => ({ items: [] }));
    return { branches, changeSets: sets.items.map(changeSetInfo) };
  }

  function switchTo(readAt: ReadAt) {
    current.dismiss();
    router.navigate(router.withContext(readAt));
  }
</script>

<svelte:document onclick={interceptLinks} />

<Header />
{#if session.me}
  <ContextBar info={current.info} notice={current.notice} ondismiss={() => current.dismiss()} {options} onswitch={switchTo} />
{/if}
<main id="main" tabindex="-1">
  {#if !session.loaded}
    <h1 tabindex="-1">Bembel</h1>
    <Loading what="your session" />
  {:else if session.problem}
    <h1 tabindex="-1">Bembel</h1>
    {#if session.problem.status === 401}
      <p>Your session ended. <a href={loginHref(router.url.pathname + router.url.search)} data-reload>Sign in</a>.</p>
    {:else}
      <ProblemNotice problem={session.problem} />
    {/if}
  {:else if noAccess}
    <NoAccess />
  {:else}
    {#key router.url.href}
      <Page />
    {/key}
  {/if}
</main>
<Footer />
<LiveRegion />
<EditDialogs />
<IdleDialog />

<style>
  main {
    padding: 0.5rem 1rem 1rem;
    max-width: 100rem;
    margin: 0 auto;
  }

  main:focus {
    outline: none;
  }
</style>
