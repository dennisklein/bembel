<script lang="ts">
  // The record of a landscape key, for example a scanned serial.
  // Operation: `things.lookup`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { api, ulidOf } from '../lib/api/ops';
  import { thingHref } from '../lib/links';
  import { Load } from '../lib/load.svelte';
  import { router } from '../lib/router.svelte';
  import { title } from '../lib/title.svelte';

  const key = router.url.searchParams.get('key') ?? '';
  const valid = /^[a-z][a-z0-9-]*:.+$/.test(key);
  title.set(`Find ${key}`);

  const page = new Load(() => api.lookup(key));

  onMount(async () => {
    if (!valid) return;
    await page.run();
    if (page.data?.length === 1) router.navigate(router.href(`/things/${ulidOf(page.data[0].id)}`), { replace: true });
  });
</script>

<h1 tabindex="-1">Find <code>{key}</code></h1>
{#if !valid}
  <p>Write a key as <code>&lt;name&gt;:&lt;value&gt;</code>, for example <code>serial:SN-0001</code>.</p>
{:else if page.loading}
  <Loading what="the key" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {#if page.data.length === 0}
    <p>No thing has the key <code>{key}</code>.</p>
  {:else}
    <ul>
      {#each page.data as thing (thing.id)}
        <li><a href={thingHref(thing.id)}>{thing.id}</a> <span class="muted">{thing.kind} in {thing.home_space}, {thing.state}</span></li>
      {/each}
    </ul>
  {/if}
{/if}
