<script lang="ts">
  // Export targets with their last builds. Operations: `exports.list`,
  // `exports.builds`, `exports.build`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, type ExportBuild, type ExportTarget } from '../lib/api/ops';
  import { live } from '../lib/live.svelte';
  import { Load } from '../lib/load.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';

  title.set('Exports');

  const page = new Load(async () => {
    const per = await Promise.all(
      session.spaces.map(async (s) => {
        await session.loadPermissions(s.name);
        const targets = await api.exports(s.name).catch(() => [] as ExportTarget[]);
        const builds = await Promise.all(
          targets.map((t) => api.exportBuilds(s.name, t.name).then((p) => p.items).catch(() => [] as ExportBuild[])),
        );
        return targets.map((t, i) => ({ space: s.name, target: t, builds: builds[i] }));
      }),
    );
    return per.flat();
  });
  let problem = $state<ApiProblem | null>(null);

  onMount(() => {
    page.run();
  });

  async function build(space: string, target: string) {
    problem = null;
    try {
      const op = await api.buildExport(space, target);
      live.say(`Started a build of ${target}: ${op.state}.`);
      await page.run();
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    }
  }
</script>

<h1 tabindex="-1">Exports</h1>
{#if problem}<ProblemNotice {problem} />{/if}
{#if page.loading && !page.data}
  <Loading what="the export targets" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {#each page.data as { space, target, builds } (space + target.name)}
    <section class="panel target" aria-labelledby="exp-{space}-{target.name}">
      <h2 id="exp-{space}-{target.name}">{target.name} <span class="muted">{target.declaration.kind} in {space}</span></h2>
      {#if target.pin}<p class="notice tok-warning">Pinned to build {target.pin.build}: {target.pin.reason}</p>{/if}
      {#if builds.length}
        <table>
          <thead><tr><th scope="col">Generation</th><th scope="col">State</th><th scope="col">Time</th><th scope="col">Reports</th></tr></thead>
          <tbody>
            {#each builds as b (b.id)}
              <tr>
                <th scope="row">{b.generation}</th>
                <td>{b.state}</td>
                <td><time datetime={b.created_at}>{b.created_at}</time></td>
                <td>{b.deployments.map((d) => `${d.puller}: ${d.result}`).join(', ') || '—'}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {:else}
        <p class="muted">No builds yet.</p>
      {/if}
      {#if session.can(space, 'export.admin')}
        <button type="button" onclick={() => build(space, target.name)}>Build now&#32;<span class="visually-hidden">{target.name}</span></button>
      {/if}
    </section>
  {:else}
    <p class="muted">No export targets.</p>
  {/each}
{/if}

<style>
  .target {
    margin-bottom: 1rem;
  }
</style>
