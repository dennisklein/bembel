<script lang="ts">
  // A space: kinds with counts, open branches, findings.
  // Operations: `spaces.get`, `words.list`, `branches.list`, `findings.list`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { api, type WordUse } from '../lib/api/ops';
  import { readParams } from '../lib/context';
  import { branchHref, kindHref, thingHref } from '../lib/links';
  import { Load } from '../lib/load.svelte';
  import { router, routeParams } from '../lib/router.svelte';
  import { title } from '../lib/title.svelte';
  import { levelToken } from '../lib/tokens';

  const params = routeParams();
  const name = params.space;
  title.set(`Space ${name}`);

  const page = new Load(async () => {
    const read = readParams(router.readAt.readAt);
    const [space, kinds, branches, findings] = await Promise.all([
      api.space(name),
      api.words(name, { type: 'kind', context: read.context }),
      api.branches(name),
      api.findings(name, { branch: 'main' }),
    ]);
    const uses = await Promise.all(kinds.map((k) => api.wordUse(name, k.name).catch(() => undefined as WordUse | undefined)));
    title.set(space.title);
    return {
      space,
      kinds: kinds.map((k, i) => ({ word: k, use: uses[i] })),
      branches: branches.filter((b) => !b.is_main && b.state !== 'joined' && b.state !== 'closed'),
      findings: findings.items,
    };
  });

  onMount(() => {
    page.run();
  });
</script>

<h1 tabindex="-1">{page.data?.space.title ?? name} <span class="muted"><code>{name}</code></span></h1>
{#if page.loading}
  <Loading what="the space" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {@const s = page.data.space}
  <dl class="facts">
    <dt>Kind</dt><dd>{s.kind}</dd>
    <dt>Owner team</dt><dd>{s.owner_team}</dd>
    <dt>Packs</dt><dd>{s.packs.join(', ') || 'none'}</dd>
    <dt>Join policy</dt><dd>{s.settings.join_policy ?? 'owner'}</dd>
    <dt>Words version</dt><dd>{s.words_version}</dd>
  </dl>
  <p><a href={router.href(`/spaces/${name}/words`)}>All words of {name}</a></p>

  <section aria-labelledby="space-kinds">
    <h2 id="space-kinds">Kinds</h2>
    <table>
      <thead><tr><th scope="col">Kind</th><th scope="col">Records</th><th scope="col">Description</th></tr></thead>
      <tbody>
        {#each page.data.kinds as { word, use } (word.name)}
          <tr>
            <th scope="row"><a href={kindHref(name, word.name)}>{word.name}</a></th>
            <td>{use?.applicable ?? '—'}</td>
            <td>{word.declaration.description}</td>
          </tr>
        {:else}
          <tr><td colspan="3" class="muted">The space has no kinds.</td></tr>
        {/each}
      </tbody>
    </table>
  </section>

  <section aria-labelledby="space-branches">
    <h2 id="space-branches">Open branches</h2>
    {#if page.data.branches.length}
      <ul>
        {#each page.data.branches as b (b.id)}
          <li><a href={branchHref(name, b.id)}>{b.name}</a> <span class="badge tok-muted">{b.state}</span></li>
        {/each}
      </ul>
    {:else}
      <p class="muted">No open branch.</p>
    {/if}
  </section>

  <section aria-labelledby="space-findings">
    <h2 id="space-findings">Findings on main</h2>
    {#if page.data.findings.length}
      <ul class="list-plain findings">
        {#each page.data.findings as f (f.thing + f.rule)}
          <li>
            <TokenBadge token={levelToken(f.level)} />
            <a href={thingHref(f.thing)}>{f.message}</a>
            <code class="muted">{f.rule}</code>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted">No findings.</p>
    {/if}
  </section>
{/if}

<style>
  .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.25rem 1rem;
  }

  dt {
    color: var(--fg-muted);
  }

  dd {
    margin: 0;
  }

  .findings li {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
    margin-bottom: 0.375rem;
  }
</style>
