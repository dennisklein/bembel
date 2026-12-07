<script lang="ts">
  // The desk: reviews and tasks that wait for me, my branches, spaces and
  // search. Operations: `tasks.list`, `branches.list`, `spaces.list`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { api, type Branch, type Task } from '../lib/api/ops';
  import { rememberBranch } from '../lib/current.svelte';
  import { branchHref, spaceHref, thingHref } from '../lib/links';
  import { Load } from '../lib/load.svelte';
  import { router } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';
  import FirstAdmin from './FirstAdmin.svelte';

  title.set('Desk');

  let q = $state('');
  let key = $state('');

  const desk = new Load(async () => {
    const spaces = session.spaces.map((s) => s.name);
    await Promise.all(spaces.map((s) => session.loadPermissions(s)));
    const teams = new Set(session.me?.teams.map((t) => t.handle));
    const per = await Promise.all(
      spaces.map(async (space) => {
        const [mine, review, tasks] = await Promise.all([
          api.branches(space, { author: 'me' }).catch(() => [] as Branch[]),
          session.can(space, 'join.approve') ? api.branches(space, { state: 'review' }).catch(() => [] as Branch[]) : Promise.resolve([] as Branch[]),
          api.tasks(space, { state: 'open' }).then((p) => p.items).catch(() => [] as Task[]),
        ]);
        [...mine, ...review].forEach(rememberBranch);
        return { mine, review, tasks: tasks.filter((t) => teams.has(t.owner_team)) };
      }),
    );
    return {
      mine: per.flatMap((p) => p.mine).filter((b) => !b.is_main && b.state !== 'joined' && b.state !== 'closed'),
      review: per.flatMap((p) => p.review),
      tasks: per.flatMap((p) => p.tasks),
    };
  });

  onMount(() => {
    desk.run();
  });

  const firstAdmin = $derived(session.isLandscapeAdmin && !session.spaces.some((s) => s.kind === 'native'));

  function search(event: SubmitEvent) {
    event.preventDefault();
    if (q.trim()) router.navigate(router.href('/search', { q: q.trim() }));
  }

  function find(event: SubmitEvent) {
    event.preventDefault();
    if (key.trim()) router.navigate(router.href('/find', { key: key.trim() }));
  }
</script>

<h1 tabindex="-1">Desk</h1>

{#if firstAdmin}<FirstAdmin />{/if}

<div class="row forms">
  <form role="search" aria-label="Search records" onsubmit={search} class="row">
    <label for="desk-search">Search</label>
    <input id="desk-search" type="search" bind:value={q} />
    <button type="submit">Search</button>
  </form>
  <form aria-label="Find by key" onsubmit={find} class="row">
    <label for="desk-key">Find by key</label>
    <input id="desk-key" bind:value={key} placeholder="serial:SN-0001" aria-describedby="desk-key-hint" />
    <span id="desk-key-hint" class="visually-hidden">Write the key name, a colon and the value.</span>
    <button type="submit">Find</button>
  </form>
</div>

{#if desk.loading}
  <Loading what="your desk" />
{:else if desk.problem}
  <ProblemNotice problem={desk.problem} />
{:else if desk.data}
  <div class="columns">
    <section aria-labelledby="desk-reviews">
      <h2 id="desk-reviews">Reviews that wait for me</h2>
      {#if desk.data.review.length}
        <ul>
          {#each desk.data.review as b (b.id)}
            <li><a href={branchHref(b.space, b.id)}>{b.name}</a> <span class="muted">in {b.space}</span></li>
          {/each}
        </ul>
      {:else}
        <p class="muted">No review waits for you.</p>
      {/if}
    </section>
    <section aria-labelledby="desk-tasks">
      <h2 id="desk-tasks">Tasks of my teams</h2>
      {#if desk.data.tasks.length}
        <ul>
          {#each desk.data.tasks as t (t.id)}
            <li>
              {#if t.thing}<a href={thingHref(t.thing)}>{t.title}</a>{:else}{t.title}{/if}
              <span class="muted">{t.space}, {t.owner_team}, {t.cause}</span>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="muted">No open task.</p>
      {/if}
    </section>
    <section aria-labelledby="desk-branches">
      <h2 id="desk-branches">My branches</h2>
      {#if desk.data.mine.length}
        <ul>
          {#each desk.data.mine as b (b.id)}
            <li>
              <a href={branchHref(b.space, b.id)}>{b.name}</a>
              <span class="muted">in {b.space}, {b.state}</span>
            </li>
          {/each}
        </ul>
      {:else}
        <p class="muted">You have no open branch.</p>
      {/if}
    </section>
  </div>
{/if}

<section aria-labelledby="desk-spaces">
  <h2 id="desk-spaces">Spaces</h2>
  <ul class="cards list-plain">
    {#each session.spaces as s (s.name)}
      <li class="panel">
        <a href={spaceHref(s.name)}><strong>{s.title}</strong></a>
        <div class="muted"><code>{s.name}</code>, {s.kind}, owner {s.owner_team}</div>
        {#if s.packs.length}<div class="muted">Packs: {s.packs.join(', ')}</div>{/if}
      </li>
    {/each}
  </ul>
</section>

<style>
  .forms {
    gap: 1rem 2rem;
    margin: 0.5rem 0 1rem;
  }

  .columns {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(18rem, 1fr));
    gap: 1rem;
  }
</style>
