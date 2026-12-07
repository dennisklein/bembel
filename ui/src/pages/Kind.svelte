<script lang="ts">
  // The generated default table of a kind. "Save as screen" makes a
  // personal copy. In a branch or change set context, the rows carry the
  // marks against main. Operation: `records.query`.
  import { onMount } from 'svelte';
  import Dialog from '../components/Dialog.svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, type Record, type WordUse } from '../lib/api/ops';
  import { compareIn, NO_COMPARE, removedRecords } from '../lib/compare';
  import { readParams } from '../lib/context';
  import { editor } from '../lib/edit.svelte';
  import { thingHref } from '../lib/links';
  import { live } from '../lib/live.svelte';
  import { Load } from '../lib/load.svelte';
  import { refNames } from '../lib/refnames';
  import { router, routeParams } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';
  import { alias, aspectsOf, defaultColumns, lifeCycleOf, listValues } from '../lib/words';
  import FormView from '../views/FormView.svelte';
  import TableView from '../views/TableView.svelte';

  const params = routeParams();
  const space = params.space;
  const kindName = `${params.team}/${params.name}`;
  title.set(`${kindName} in ${space}`);

  const page = new Load(async () => {
    const readAt = router.readAt.readAt;
    const read = readParams(readAt);
    const [kind, words, records, compare] = await Promise.all([
      api.word(space, kindName, read.context),
      api.words(space, { context: read.context }),
      api.queryAll(space, { of: kindName, ...read }),
      compareIn(readAt, space).catch(() => NO_COMPARE),
      session.loadPermissions(space),
    ]);
    const decls = words.map((w) => w.declaration);
    const aspects = aspectsOf(kindName, decls);
    const uses = await Promise.all(
      [kind.declaration, ...aspects].map((d) => api.wordUse(space, d.name).catch(() => undefined as WordUse | undefined)),
    );
    const use = Object.fromEntries([kind.declaration, ...aspects].map((d, i) => [d.name, uses[i]]));
    const all = [...records, ...(await removedRecords(space, { of: kindName }, compare.diff))];
    const names = await refNames(all, defaultColumns(kind.declaration, aspects, use), read, async (s) =>
      s === space ? decls : (await api.words(s, { context: read.context })).map((w) => w.declaration),
    );
    return { kind, aspects, use, records: all, marks: compare.marks, names, lists: listValues(decls) };
  });

  const edit = editor({ after: () => page.run() });
  const columns = $derived(
    page.data ? defaultColumns(page.data.kind.declaration, page.data.aspects, page.data.use) : [],
  );

  onMount(() => {
    page.run();
  });

  let creating = $state(false);
  let saving = $state(false);
  let screenName = $state(`${space}-${params.name}`);
  let screenTitle = $state(`${params.name} in ${space}`);
  let saveProblem = $state<ApiProblem | null>(null);

  async function saveScreen(event: SubmitEvent) {
    event.preventDefault();
    if (!page.data) return;
    saveProblem = null;
    try {
      const k = page.data.kind;
      await api.putScreen(screenName, {
        screen: screenName,
        title: screenTitle,
        reach: 'me',
        layout: { panel: 'main' },
        panels: [
          {
            id: 'main',
            view: 'table',
            of: `${space}:${kindName}@${k.release}`,
            columns: columns.map((c) => (c.source === 'field' && c.field ? `${alias(c.field.word)}.${c.field.name}` : c.id)),
          },
        ],
      });
      saving = false;
      live.say(`Saved the screen ${screenName}.`);
      router.navigate(router.href(`/screens/${encodeURIComponent(screenName)}`));
    } catch (error) {
      if (error instanceof ApiProblem) saveProblem = error;
      else throw error;
    }
  }

  const hrefOf = (r: Record) => thingHref(r.id);
</script>

<h1 tabindex="-1">{params.name} <span class="muted">{kindName} in {space}</span></h1>
{#if page.loading && !page.data}
  <Loading what="the records" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {@const kind = page.data.kind}
  <p>{kind.declaration.description}</p>
  <div class="row actions">
    <button type="button" onclick={() => (creating = true)}>New {params.name}</button>
    <button type="button" onclick={() => (saving = true)}>Save as screen</button>
  </div>
  <TableView
    records={page.data.records}
    {columns}
    label="{kindName} records"
    {space}
    editor={edit}
    transitions={lifeCycleOf(kind.declaration)?.transitions}
    lists={page.data.lists}
    marks={page.data.marks}
    names={(id) => page.data?.names.get(id)}
    {hrefOf}
  />

  <Dialog bind:open={creating} title="New {params.name}">
    <FormView
      record={null}
      kind={kind.declaration}
      aspects={page.data.aspects}
      use={page.data.use}
      {space}
      editor={edit}
      lists={page.data.lists}
      onsaved={() => (creating = false)}
    />
  </Dialog>

  <Dialog bind:open={saving} title="Save as screen">
    <form id="save-screen" onsubmit={saveScreen}>
      {#if saveProblem}<ProblemNotice problem={saveProblem} />{/if}
      <p>The screen is a personal copy of this table. Only you see it.</p>
      <div class="field">
        <label for="screen-name">Name</label>
        <input id="screen-name" bind:value={screenName} required pattern="[a-z0-9][a-z0-9-]*" />
      </div>
      <div class="field">
        <label for="screen-title">Title</label>
        <input id="screen-title" bind:value={screenTitle} required />
      </div>
    </form>
    {#snippet actions()}
      <button type="button" onclick={() => (saving = false)}>Cancel</button>
      <button type="submit" class="primary" form="save-screen">Save</button>
    {/snippet}
  </Dialog>
{/if}

<style>
  .actions {
    margin-bottom: 0.75rem;
  }
</style>
