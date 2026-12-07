<script lang="ts">
  // A change set: branches, holds, state. Operations: `change-sets.get`,
  // `holds.list`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { api, type Hold } from '../lib/api/ops';
  import { branchHref } from '../lib/links';
  import { Load } from '../lib/load.svelte';
  import { router, routeParams } from '../lib/router.svelte';
  import { title } from '../lib/title.svelte';
  import { formatValue } from '../lib/values';

  const params = routeParams();
  const id = params.cs;
  title.set(`Change set ${id}`);

  const page = new Load(async () => {
    const set = await api.changeSet(id);
    title.set(`Change set ${set.title}`);
    const spaces = [...new Set(set.branches.map((b) => b.space))];
    const holds = (await Promise.all(spaces.map((s) => api.holds(s, { change_set: id }).catch(() => [] as Hold[])))).flat();
    return { set, holds: holds.length ? holds : set.holds };
  });

  onMount(() => {
    page.run();
  });
</script>

<h1 tabindex="-1">{page.data ? `Change set ${page.data.set.title}` : `Change set ${id}`}</h1>
{#if page.loading && !page.data}
  <Loading what="the change set" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {@const cs = page.data.set}
  <p class="row">
    <span class="badge tok-muted">{cs.state}</span>
    {#if cs.external_ref}<a href={cs.external_ref} rel="noopener noreferrer" data-reload>{cs.external_ref}</a>{/if}
    {#if cs.state === 'open' || cs.state === 'joining'}
      <a href={router.href('/', { context: `changeset:${cs.id}` })}>Work in this change set</a>
    {/if}
  </p>
  <section aria-labelledby="cs-branches">
    <h2 id="cs-branches">Branches</h2>
    <table>
      <thead><tr><th scope="col">Space</th><th scope="col">Branch</th><th scope="col">State</th></tr></thead>
      <tbody>
        {#each cs.branches as b (b.id)}
          <tr>
            <td>{b.space}</td>
            <th scope="row"><a href={branchHref(b.space, b.id)}>{b.name}</a></th>
            <td>{b.state}</td>
          </tr>
        {:else}
          <tr><td colspan="3" class="muted">No branch you can read.</td></tr>
        {/each}
      </tbody>
    </table>
  </section>
  <section aria-labelledby="cs-holds">
    <h2 id="cs-holds">Holds</h2>
    {#if page.data.holds.length}
      <table>
        <thead><tr><th scope="col">Pool</th><th scope="col">Span</th><th scope="col">State</th><th scope="col">Expires</th></tr></thead>
        <tbody>
          {#each page.data.holds as h (h.id)}
            <tr>
              <th scope="row"><code>{h.pool}</code></th>
              <td>{formatValue(h.span)}</td>
              <td>{h.state}</td>
              <td>{#if h.expires_at}<time datetime={h.expires_at}>{h.expires_at}</time>{:else}—{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="muted">No holds.</p>
    {/if}
  </section>
{/if}
