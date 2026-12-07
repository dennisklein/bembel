<script lang="ts">
  // Teams. Operations: `teams.list`, `teams.create`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api } from '../lib/api/ops';
  import { live } from '../lib/live.svelte';
  import { Load } from '../lib/load.svelte';
  import { title } from '../lib/title.svelte';

  title.set('Teams');

  const page = new Load(() => api.teams());
  let handle = $state('');
  let group = $state('');
  let name = $state('');
  let problem = $state<ApiProblem | null>(null);

  onMount(() => {
    page.run();
  });

  async function create(event: SubmitEvent) {
    event.preventDefault();
    problem = null;
    try {
      const team = await api.createTeam({ handle: handle.trim(), oidc_group: group.trim(), title: name.trim() });
      live.say(`Created the team ${team.handle}.`);
      handle = group = name = '';
      await page.run();
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    }
  }
</script>

<h1 tabindex="-1">Teams</h1>
{#if page.loading && !page.data}
  <Loading what="the teams" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  <table>
    <thead><tr><th scope="col">Handle</th><th scope="col">Title</th><th scope="col">OIDC group</th></tr></thead>
    <tbody>
      {#each page.data as t (t.handle)}
        <tr><th scope="row">{t.handle}</th><td>{t.title}</td><td><code>{t.oidc_group}</code></td></tr>
      {:else}
        <tr><td colspan="3" class="muted">No teams.</td></tr>
      {/each}
    </tbody>
  </table>
{/if}

<form class="panel create" onsubmit={create} aria-labelledby="team-new">
  <h2 id="team-new">Create a team</h2>
  {#if problem}<ProblemNotice {problem} />{/if}
  <div class="field"><label for="team-handle">Handle</label><input id="team-handle" bind:value={handle} required /></div>
  <div class="field"><label for="team-title">Title</label><input id="team-title" bind:value={name} required /></div>
  <div class="field">
    <label for="team-group">OIDC group</label>
    <input id="team-group" bind:value={group} required aria-describedby="team-group-hint" />
    <span class="hint" id="team-group-hint">Members of this group in the OIDC provider are members of the team.</span>
  </div>
  <button type="submit" class="primary">Create</button>
</form>

<style>
  .create {
    margin-top: 1.5rem;
    max-width: 32rem;
  }
</style>
