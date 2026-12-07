<script lang="ts">
  // Search hits. Operation: `search.run`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, ulidOf, type SearchHit } from '../lib/api/ops';
  import { thingHref } from '../lib/links';
  import { live } from '../lib/live.svelte';
  import { router } from '../lib/router.svelte';
  import { title } from '../lib/title.svelte';

  const q = router.url.searchParams.get('q') ?? '';
  title.set(q ? `Search: ${q}` : 'Search');

  let hits = $state<SearchHit[]>([]);
  let next = $state<string | null>(null);
  let loading = $state(false);
  let problem = $state<ApiProblem | null>(null);

  async function load(token?: string) {
    loading = true;
    problem = null;
    try {
      const page = await api.search(q, token);
      hits = token ? [...hits, ...page.items] : page.items;
      next = page.next_page_token;
      live.say(`${hits.length} hits for ${q}.`);
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    if (q) load();
  });
</script>

<h1 tabindex="-1">Search{#if q}: {q}{/if}</h1>
{#if !q}
  <p>Enter a text in the search field of the header.</p>
{:else}
  {#if problem}<ProblemNotice {problem} />{/if}
  {#if hits.length}
    <ol class="hits">
      {#each hits as hit (hit.thing + hit.space)}
        <li>
          <a href={thingHref(hit.thing)}>{hit.matches[0]?.value ?? ulidOf(hit.thing)}</a>
          <span class="muted">{hit.kind} in {hit.space}</span>
          {#each hit.matches as match (match.field + match.value)}<div class="text">{match.field}: {match.value}</div>{/each}
        </li>
      {/each}
    </ol>
  {:else if !loading && !problem}
    <p>No record matches.</p>
  {/if}
  {#if loading}<Loading what="hits" />{/if}
  {#if next && !loading}<button type="button" onclick={() => load(next ?? undefined)}>More hits</button>{/if}
{/if}

<style>
  .hits li {
    margin-bottom: 0.5rem;
  }

  .text {
    font-size: 0.875rem;
  }
</style>
