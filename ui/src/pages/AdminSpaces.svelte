<script lang="ts">
  // Spaces. Operations: `spaces.list`, `spaces.create` with packs.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, type Team } from '../lib/api/ops';
  import { spaceHref } from '../lib/links';
  import { live } from '../lib/live.svelte';
  import { Load } from '../lib/load.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';

  title.set('Spaces');

  const PACKS = ['physical', 'network'];
  const page = new Load(async () => ({ spaces: await api.spaces(), teams: await api.teams().catch(() => [] as Team[]) }));
  let name = $state('');
  let spaceTitle = $state('');
  let kind = $state<'native' | 'foreign'>('native');
  let owner = $state('');
  let packs = $state<string[]>([]);
  let problem = $state<ApiProblem | null>(null);

  onMount(() => {
    page.run();
  });

  async function create(event: SubmitEvent) {
    event.preventDefault();
    problem = null;
    try {
      const space = await api.createSpace({ name: name.trim(), title: spaceTitle.trim(), kind, owner_team: owner, packs });
      live.say(`Created the space ${space.name}.`);
      name = spaceTitle = '';
      packs = [];
      await Promise.all([page.run(), session.reloadSpaces()]);
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    }
  }
</script>

<h1 tabindex="-1">Spaces</h1>
{#if page.loading && !page.data}
  <Loading what="the spaces" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  <table>
    <thead><tr><th scope="col">Name</th><th scope="col">Title</th><th scope="col">Kind</th><th scope="col">Owner team</th><th scope="col">Packs</th></tr></thead>
    <tbody>
      {#each page.data.spaces as s (s.name)}
        <tr>
          <th scope="row"><a href={spaceHref(s.name)}>{s.name}</a></th>
          <td>{s.title}</td>
          <td>{s.kind}</td>
          <td>{s.owner_team}</td>
          <td>{s.packs.join(', ')}</td>
        </tr>
      {/each}
    </tbody>
  </table>

  <form class="panel create" onsubmit={create} aria-labelledby="space-new">
    <h2 id="space-new">Create a space</h2>
    {#if problem}<ProblemNotice {problem} />{/if}
    <div class="field">
      <label for="space-name">Name</label>
      <input id="space-name" bind:value={name} required pattern="[a-z][a-z0-9-]{'{0,15}'}" aria-describedby="space-name-hint" />
      <span class="hint" id="space-name-hint">Lower case, at most 16 characters, for example phy. It is part of each id and never changes.</span>
    </div>
    <div class="field"><label for="space-title">Title</label><input id="space-title" bind:value={spaceTitle} required /></div>
    <div class="field">
      <label for="space-kind">Kind</label>
      <select id="space-kind" bind:value={kind}>
        <option value="native">Native: Bembel is the home</option>
        <option value="foreign">Foreign: another tool is the home</option>
      </select>
    </div>
    <div class="field">
      <label for="space-owner">Owner team</label>
      <select id="space-owner" bind:value={owner} required>
        <option value="">Choose a team</option>
        {#each page.data.teams as t (t.handle)}<option value={t.handle}>{t.title} ({t.handle})</option>{/each}
      </select>
    </div>
    <fieldset>
      <legend>Packs</legend>
      {#each PACKS as p (p)}
        <label class="check"><input type="checkbox" value={p} bind:group={packs} /> {p}</label>
      {/each}
    </fieldset>
    <button type="submit" class="primary">Create</button>
  </form>
{/if}

<style>
  .create {
    margin-top: 1.5rem;
    max-width: 32rem;
  }

  fieldset {
    border: none;
    padding: 0;
    margin-bottom: 0.75rem;
  }

  legend {
    font-weight: 600;
  }

  .check {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    font-weight: 400;
  }
</style>
