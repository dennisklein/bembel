<script lang="ts">
  // Grants. Operations: `grants.list`, `grants.create`, `grants.delete`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, type Grant } from '../lib/api/ops';
  import { live } from '../lib/live.svelte';
  import { Load } from '../lib/load.svelte';
  import { router } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';

  title.set('Grants');

  const ROLES: Grant['role'][] = ['viewer', 'editor', 'owner', 'admin', 'observer', 'writer', 'puller', 'enroller'];
  let filter = $state(router.url.searchParams.get('space') ?? '');
  const page = new Load(() => api.grants(filter ? { space: filter } : {}));
  let subject = $state('');
  let role = $state<Grant['role']>('viewer');
  let space = $state('');
  let problem = $state<ApiProblem | null>(null);

  onMount(() => {
    page.run();
  });

  async function create(event: SubmitEvent) {
    event.preventDefault();
    problem = null;
    try {
      await api.createGrant({ subject: subject.trim(), role, space: space || null });
      live.say(`Granted ${role} to ${subject.trim()}.`);
      subject = '';
      await page.run();
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    }
  }

  async function remove(grant: Grant) {
    problem = null;
    try {
      await api.deleteGrant(grant.id);
      live.say(`Removed the grant ${grant.role} of ${grant.subject_handle ?? grant.subject}.`);
      await page.run();
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    }
  }
</script>

<h1 tabindex="-1">Grants</h1>
<div class="row">
  <label for="grant-filter">Space</label>
  <select id="grant-filter" bind:value={filter} onchange={() => page.run()}>
    <option value="">All</option>
    {#each session.spaces as s (s.name)}<option value={s.name}>{s.name}</option>{/each}
  </select>
</div>
{#if problem}<ProblemNotice {problem} />{/if}
{#if page.loading && !page.data}
  <Loading what="the grants" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  <table>
    <thead><tr><th scope="col">Subject</th><th scope="col">Role</th><th scope="col">Space</th><th scope="col">Expires</th><th scope="col"><span class="visually-hidden">Actions</span></th></tr></thead>
    <tbody>
      {#each page.data as g (g.id)}
        <tr>
          <th scope="row">{g.subject_handle ?? g.subject}</th>
          <td>{g.role}</td>
          <td>{g.space ?? 'landscape'}</td>
          <td>{g.expires_at ?? '—'}</td>
          <td><button type="button" onclick={() => remove(g)}>Remove&#32;<span class="visually-hidden">{g.role} of {g.subject_handle ?? g.subject}</span></button></td>
        </tr>
      {:else}
        <tr><td colspan="5" class="muted">No grants.</td></tr>
      {/each}
    </tbody>
  </table>
{/if}

<form class="panel create" onsubmit={create} aria-labelledby="grant-new">
  <h2 id="grant-new">Grant a role</h2>
  <div class="field">
    <label for="grant-subject">Subject</label>
    <input id="grant-subject" bind:value={subject} required aria-describedby="grant-subject-hint" />
    <span class="hint" id="grant-subject-hint">A person, a team or a service, for example team:network.</span>
  </div>
  <div class="field">
    <label for="grant-role">Role</label>
    <select id="grant-role" bind:value={role}>{#each ROLES as r (r)}<option value={r}>{r}</option>{/each}</select>
  </div>
  <div class="field">
    <label for="grant-space">Space</label>
    <select id="grant-space" bind:value={space}>
      <option value="">The landscape (admin and viewer only)</option>
      {#each session.spaces as s (s.name)}<option value={s.name}>{s.name}</option>{/each}
    </select>
  </div>
  <button type="submit" class="primary">Grant</button>
</form>

<style>
  .create {
    margin-top: 1.5rem;
    max-width: 32rem;
  }
</style>
