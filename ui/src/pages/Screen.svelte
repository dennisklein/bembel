<script lang="ts">
  // A screen: the layout of its panels, its parameters as inputs and the
  // links between panels. Operation: `screens.get`.
  // See `design/screens#screen-declaration`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import ScreenLayout, { type LayoutNode } from '../components/ScreenLayout.svelte';
  import ScreenPanel from '../components/ScreenPanel.svelte';
  import { api, type Panel, type Record } from '../lib/api/ops';
  import { parseContext, readParams } from '../lib/context';
  import { editor } from '../lib/edit.svelte';
  import { Load } from '../lib/load.svelte';
  import { router, screenParams, routeParams } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';
  import { checkPanel } from '../lib/viewtypes';
  import { WordCache } from '../lib/wordcache';
  import { pinSpace } from '../lib/words';

  const route = routeParams();
  const name = route.name;
  title.set(`Screen ${name}`);

  const page = new Load(async () => {
    const { data } = await api.screen(name);
    title.set(data.body.title ?? data.name);
    return data;
  });
  const words = new WordCache(readParams(router.readAt.readAt).context, () => session.spaces.map((s) => s.name));

  let values = $state<{ [name: string]: string }>(screenParams(router.url.searchParams));
  let applied = $state<{ [name: string]: string }>(screenParams(router.url.searchParams));
  let selection = $state<{ [panel: string]: Record | null }>({});
  let revision = $state(0);

  const edit = editor({
    screenSpaces: () => [
      ...new Set(
        (page.data?.body.panels ?? [])
          .map((p) => pinSpace(p.of))
          .filter((s): s is string => !!s),
      ),
    ],
    after: () => {
      revision++;
    },
  });

  onMount(async () => {
    await page.run();
    const decl = page.data?.body;
    // The default context of the screen applies when the URL names none.
    if (decl?.context && !router.url.searchParams.has('context') && parseContext(decl.context)) {
      router.navigate(router.withContext({ context: parseContext(decl.context)!, asOf: null }), { replace: true });
    }
  });

  const decl = $derived(page.data?.body);
  const panels = $derived(decl?.panels ?? []);
  const errors = $derived(panels.flatMap((p, i) => checkPanel(p as unknown as { [key: string]: unknown }, i)));
  const layout = $derived<LayoutNode>(
    (decl?.layout as LayoutNode | undefined) ?? { split: 'vertical', items: panels.map((p) => ({ panel: p.id })) },
  );

  /** Typed parameter values: the server binds them as `params`. */
  const typed = $derived.by(() => {
    const out: { [name: string]: unknown } = {};
    for (const [key, spec] of Object.entries(decl?.params ?? {})) {
      const text = applied[key];
      if (text === undefined || text === '') continue;
      out[key] = spec.type === 'integer' ? Number(text) : spec.type === 'boolean' ? text === 'true' : text;
    }
    return out;
  });

  function writeUrl(next: { [name: string]: string }) {
    const url = new URL(window.location.href);
    for (const key of [...url.searchParams.keys()]) if (key.startsWith('p.')) url.searchParams.delete(key);
    for (const [key, value] of Object.entries(next)) if (value !== '') url.searchParams.set(`p.${key}`, value);
    // The panels read again; the page keeps its state.
    window.history.replaceState({}, '', url.href);
  }

  function apply(event: SubmitEvent) {
    event.preventDefault();
    applied = { ...values };
    writeUrl(applied);
  }

  function select(panel: Panel, record: Record) {
    selection = { ...selection, [panel.id]: record };
    for (const link of decl?.links ?? []) {
      if (link.from !== panel.id) continue;
      if (link.selection.startsWith('params.')) {
        const key = link.selection.slice('params.'.length);
        values = { ...values, [key]: record.id };
        applied = { ...applied, [key]: record.id };
        writeUrl(applied);
      }
    }
  }

  function sourceOf(panel: Panel): Record | null {
    const from = /^selection\(([a-z0-9_-]+)\)$/i.exec(panel.of)?.[1];
    if (from) return selection[from] ?? null;
    const link = decl?.links?.find((l) => l.selection === panel.id);
    return link ? (selection[link.from] ?? null) : null;
  }

  /** The selected record of a panel: its own selection or the parameter it sets. */
  function selectedOf(panel: Panel): string | null {
    const own = selection[panel.id]?.id;
    if (own) return own;
    const link = decl?.links?.find((l) => l.from === panel.id && l.selection.startsWith('params.'));
    return link ? (applied[link.selection.slice('params.'.length)] ?? null) : null;
  }

  const titleOf = (id: string) => panels.find((p) => p.id === id)?.title ?? id;
</script>

<h1 tabindex="-1">{decl?.title ?? name}</h1>
{#if page.loading && !page.data}
  <Loading what="the screen" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if decl}
  {#if errors.length}
    <div class="notice tok-warning" role="status">
      <strong>The screen has settings that this release does not show.</strong>
      <ul>{#each errors as e (e.pointer + e.message)}<li><code>{e.pointer}</code>: {e.message}</li>{/each}</ul>
    </div>
  {/if}
  {#if Object.keys(decl.params ?? {}).length}
    <form class="row params" onsubmit={apply} aria-label="Screen parameters">
      {#each Object.entries(decl.params ?? {}) as [key, spec] (key)}
        <div class="field">
          <label for="param-{key}">{key}</label>
          <input id="param-{key}" bind:value={values[key]} aria-describedby="param-{key}-hint" />
          <span class="hint" id="param-{key}-hint">{spec.type}{spec.target ? ` of ${spec.target}` : ''}</span>
        </div>
      {/each}
      <button type="submit">Apply</button>
    </form>
  {/if}
  <ScreenLayout node={layout} {titleOf}>
    {#snippet panel(id)}
      {@const p = panels.find((x) => x.id === id)}
      {#if p}
        <ScreenPanel
          panel={p}
          params={typed}
          source={sourceOf(p)}
          selected={selectedOf(p)}
          onselect={(r) => select(p, r)}
          editor={edit}
          {words}
          {revision}
        />
      {:else}
        <p class="notice tok-warning">The layout names the panel {id}, which the screen does not have.</p>
      {/if}
    {/snippet}
  </ScreenLayout>
{/if}

<style>
  .params {
    align-items: flex-end;
    margin-bottom: 1rem;
  }
</style>
