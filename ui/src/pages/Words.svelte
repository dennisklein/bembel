<script lang="ts">
  // The words of a space with use counts. Operations: `words.list`,
  // `words.use`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { api, type WordUse } from '../lib/api/ops';
  import { readParams } from '../lib/context';
  import { kindHref } from '../lib/links';
  import { Load } from '../lib/load.svelte';
  import { router, routeParams } from '../lib/router.svelte';
  import { title } from '../lib/title.svelte';

  const params = routeParams();
  const space = params.space;
  title.set(`Words of ${space}`);

  let type = $state('');

  const page = new Load(async () => {
    const words = await api.words(space, readParams(router.readAt.readAt));
    const uses = await Promise.all(
      words.map((w) =>
        w.type === 'kind' || w.type === 'aspect' || w.type === 'list'
          ? api.wordUse(space, w.name).catch(() => undefined as WordUse | undefined)
          : Promise.resolve(undefined),
      ),
    );
    return words.map((word, i) => ({ word, use: uses[i] }));
  });

  onMount(() => {
    page.run();
  });

  const shown = $derived((page.data ?? []).filter((w) => !type || w.word.type === type));
  const percent = (n: number) => `${Math.round(n * 100)} %`;
</script>

<h1 tabindex="-1">Words of {space}</h1>
<div class="row">
  <label for="word-type">Type</label>
  <select id="word-type" bind:value={type}>
    <option value="">All</option>
    {#each ['kind', 'aspect', 'list', 'rule', 'profile', 'template'] as t (t)}<option value={t}>{t}</option>{/each}
  </select>
</div>
{#if page.loading}
  <Loading what="the words" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  <div class="scroll" role="region" aria-label="Words, scrolls" tabindex="-1">
    <table>
      <caption class="visually-hidden">Words of {space} with use counts</caption>
      <thead>
        <tr>
          <th scope="col">Word</th>
          <th scope="col">Type</th>
          <th scope="col">State</th>
          <th scope="col">Release</th>
          <th scope="col">Published</th>
          <th scope="col">Records</th>
          <th scope="col">Fill rate</th>
          <th scope="col">Last value</th>
          <th scope="col">Rules</th>
        </tr>
      </thead>
      <tbody>
        {#each shown as { word, use } (word.name)}
          <tr>
            <th scope="row">
              {#if word.type === 'kind'}<a href={kindHref(space, word.name)}>{word.name}</a>{:else}<code>{word.name}</code>{/if}
              <div class="muted desc">{word.declaration.description}</div>
            </th>
            <td>{word.type}</td>
            <td>{word.state}</td>
            <td>{word.release}.{word.revision}</td>
            <td>{word.published ? 'Yes' : 'No'}</td>
            <td>{use ? `${use.records} of ${use.applicable}` : '—'}</td>
            <td>{use ? percent(use.fill_rate) : '—'}</td>
            <td>{#if use?.last_value_at}<time datetime={use.last_value_at}>{use.last_value_at.slice(0, 10)}</time>{:else}—{/if}</td>
            <td>{use?.rules.length ?? '—'}</td>
          </tr>
        {:else}
          <tr><td colspan="9" class="muted">No words.</td></tr>
        {/each}
      </tbody>
    </table>
  </div>
{/if}

<style>
  .scroll {
    overflow: auto;
    margin-top: 0.75rem;
  }

  .desc {
    font-weight: 400;
    font-size: 0.875rem;
    max-width: 28rem;
  }
</style>
