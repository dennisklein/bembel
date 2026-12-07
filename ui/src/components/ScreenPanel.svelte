<script lang="ts">
  // One panel of a screen: a view type with its settings. It reads its
  // records in the context of the page. See `design/screens#settings`.
  import { untrack } from 'svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, type Declaration, type Hold, type Panel, type ProfileGap, type Record, type RecordQuery, type Word } from '../lib/api/ops';
  import { compareIn, NO_COMPARE, removedRecords, type Compare } from '../lib/compare';
  import { readParams } from '../lib/context';
  import { current } from '../lib/current.svelte';
  import type { Editor } from '../lib/edit.svelte';
  import { thingHref } from '../lib/links';
  import { RACK_PLACE_FIELDS } from '../lib/marks';
  import { refNames } from '../lib/refnames';
  import { router } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { checkStyle, RACK_DEVICE_FIELDS, type PartStyle, type StyleDecl, type ViewType } from '../lib/viewtypes';
  import type { WordCache } from '../lib/wordcache';
  import { aspectsOf, edgeEnds, lifeCycleOf, listValues, parentField, resolveColumn, titleField, wordOf, type Column } from '../lib/words';
  import CardView from '../views/CardView.svelte';
  import FormView from '../views/FormView.svelte';
  import GraphView from '../views/GraphView.svelte';
  import RackView from '../views/RackView.svelte';
  import TableView from '../views/TableView.svelte';
  import TreeView from '../views/TreeView.svelte';
  import Loading from './Loading.svelte';
  import ProblemNotice from './ProblemNotice.svelte';

  interface Props {
    panel: Panel;
    params: { [name: string]: unknown };
    /** The record that a panel `of: selection(x)` shows. */
    source: Record | null;
    selected: string | null;
    onselect: (record: Record) => void;
    editor: Editor;
    words: WordCache;
    /** Goes up after each sent batch; the panel reads again. */
    revision: number;
  }

  let { panel, params, source, selected, onselect, editor, words, revision }: Props = $props();

  const fromSelection = $derived(/^selection\(([a-z0-9_-]+)\)$/i.exec(panel.of)?.[1] ?? null);

  interface Data {
    space: string;
    decls: Declaration[];
    records: Record[];
    kind?: Declaration;
    columns?: Column[];
    devices?: Record[];
    holds?: Hold[];
    nodes?: Record[];
    gap?: ProfileGap | null;
    /** Parameters that the filter names and the screen has not set. */
    missing?: string[];
    /** The marks against main in a branch or change set context. */
    compare?: Compare;
    /** The titles of the records that `ref` columns point to. */
    names?: Map<string, string>;
  }

  let data = $state<Data | null>(null);
  let problem = $state<ApiProblem | null>(null);
  let loading = $state(false);
  let run = 0;

  const styles = $derived<{ [part: string]: PartStyle }>(
    panel.style ? checkStyle(panel.view as ViewType, panel.style as StyleDecl).parts : {},
  );

  function kindQuery(kind: string, where?: string): RecordQuery {
    return { of: kind, ...(where ? { where, params } : {}) };
  }

  /** The records of a kind in the context, then the records that the context removed. */
  async function readKind(space: string, query: RecordQuery, compare: Compare = NO_COMPARE): Promise<Record[]> {
    const read = readParams(router.readAt.readAt);
    const records = await api.queryAll(space, { ...query, ...read });
    return [...records, ...(await removedRecords(space, query, compare.diff))];
  }

  function compare(space: string, moveFields: string[] = []): Promise<Compare> {
    return compareIn(router.readAt.readAt, space, moveFields).catch(() => NO_COMPARE);
  }

  async function load(): Promise<Data | null> {
    const read = readParams(router.readAt.readAt);
    if (fromSelection) {
      if (!source) return null;
      const space = source.space;
      const decls = (await words.words(space)).map((w: Word) => w.declaration);
      await session.loadPermissions(space);
      const record = await api.record(space, source.id, read).catch(() => source);
      let gap: ProfileGap | null = null;
      const gapOf = typeof panel.fields === 'string' ? /^gap\(([^)]+)\)$/.exec(panel.fields)?.[1] : undefined;
      if (gapOf) gap = await api.profileGap(space, record.id, wordOf(gapOf), read.context);
      return { space, decls, records: [record], kind: decls.find((d) => d.name === record.kind), gap };
    }
    const space = await words.spaceOf(panel.of);
    const kindName = wordOf(panel.of);
    const decls = (await words.words(space)).map((w: Word) => w.declaration);
    const kind = decls.find((d) => d.name === kindName);
    await session.loadPermissions(space);
    const missing = [...(panel.where ?? '').matchAll(/params\.([a-z_][a-z0-9_]*)/gi)].map((m) => m[1]).filter((n) => !(n in params));
    if (missing.length) return { space, decls, records: [], kind, missing };
    const where = panel.where ?? undefined;
    switch (panel.view) {
      case 'table': {
        const columns = (panel.columns ?? []).map((text) => {
          const column = resolveColumn(text, decls, panel.uses ?? {});
          return { ...column, space };
        });
        const computed = columns.filter((c) => c.source === 'computed').map((c) => c.id);
        if (panel.colour) computed.push(panel.colour.value);
        const marks = await compare(space);
        const records = await readKind(
          space,
          {
            ...kindQuery(kindName, where),
            ...(computed.length ? { fields: computed } : {}),
            ...(panel.sort?.length ? { sort: panel.sort } : {}),
          },
          marks,
        );
        const names = await refNames(records, columns, read, async (s) => (await words.words(s)).map((w: Word) => w.declaration));
        return { space, decls, records, kind, columns, compare: marks, names };
      }
      case 'tree': {
        // The records of the kind and of each parent kind up the tree.
        const kinds: string[] = [kindName];
        for (let k = kind; k; ) {
          const parent = parentField(k);
          const target = parent?.def.target ? wordOf(parent.def.target) : undefined;
          if (!target || kinds.includes(target)) break;
          kinds.push(target);
          k = decls.find((d) => d.name === target);
        }
        const parents = kinds
          .map((k) => decls.find((d) => d.name === k))
          .map((d) => (d ? parentField(d)?.path : undefined))
          .filter((p): p is string => !!p);
        const marks = await compare(space, parents);
        const lists = await Promise.all(kinds.map((k, i) => readKind(space, kindQuery(k, i === 0 ? where : undefined), marks)));
        return { space, decls, records: lists.flat(), kind, compare: marks };
      }
      case 'rack': {
        const marks = await compare(space, RACK_PLACE_FIELDS);
        const racks = await readKind(space, kindQuery(kindName, where), marks);
        const devicesOf: RecordQuery = {
          of: 'physical/device',
          where: 'self.device.rack in params.racks',
          params: { racks: racks.map((r) => r.id) },
          fields: RACK_DEVICE_FIELDS,
        };
        const [devices, holds] = await Promise.all([
          racks.length ? readKind(space, devicesOf, marks) : Promise.resolve([] as Record[]),
          api.holds(space, { state: 'active' }).catch(() => [] as Hold[]),
        ]);
        return { space, decls, records: racks, kind, devices, holds, compare: marks };
      }
      case 'graph': {
        const edges = await readKind(space, kindQuery(kindName, where));
        const ends = kind ? edgeEnds(kind) : {};
        const targets = [...new Set([ends.a?.def.target, ends.b?.def.target].filter(Boolean).map((t) => wordOf(t!)))];
        const nodes = (await Promise.all(targets.map((t) => readKind(space, kindQuery(t))))).flat();
        return { space, decls, records: edges, kind, nodes };
      }
      default: {
        const records = await readKind(space, kindQuery(kindName, where));
        return { space, decls, records: records.slice(0, 1), kind };
      }
    }
  }

  async function reload() {
    const id = ++run;
    loading = true;
    problem = null;
    try {
      const result = await load();
      if (id === run) data = result;
    } catch (error) {
      if (id !== run) return;
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    } finally {
      if (id === run) loading = false;
    }
  }

  $effect(() => {
    // Reload when the parameters or the source record change.
    void JSON.stringify(params);
    void source?.id;
    void source?.seq;
    void revision;
    untrack(() => reload());
  });

  const title = $derived(panel.id);
  const hrefOf = (r: Record) => thingHref(r.id);
  const labelSetting = $derived(panel.label as { field?: string; width?: number; cut?: 'end' | 'middle' } | undefined);
  const hide = $derived((panel.hide as string[] | undefined) ?? []);
  const colour = $derived(panel.colour as { value: string; map: { [key: string]: string } } | undefined);

  function ownHold(hold: Hold): boolean {
    const ctx = current.info.readAt.context;
    return (ctx.kind === 'branch' && hold.branch === ctx.id) || (ctx.kind === 'changeset' && hold.change_set === ctx.id);
  }

  function nodeLabel(decls: Declaration[]) {
    return (r: Record) => {
      const kind = decls.find((d) => d.name === r.kind);
      const field = kind ? titleField(kind) : undefined;
      const value = field ? r.values[field.path] : undefined;
      return value !== undefined ? String(value) : r.id.slice(-6);
    };
  }
</script>

<section class="screen-panel panel" aria-labelledby="panel-{panel.id}" data-panel={panel.id}>
  <h2 id="panel-{panel.id}">{title}</h2>
  {#if problem}
    <ProblemNotice {problem} />
  {:else if loading && !data}
    <Loading what={title} />
  {:else if fromSelection && !source}
    <p class="muted">Select a record in {fromSelection}.</p>
  {:else if data?.missing}
    <p class="muted">Set the parameter {data.missing.join(', ')} of the screen.</p>
  {:else if data}
    {#if panel.view === 'table' && data.columns}
      <TableView
        records={data.records}
        columns={data.columns}
        label={title}
        space={data.space}
        {editor}
        transitions={data.kind ? lifeCycleOf(data.kind)?.transitions : undefined}
        lists={listValues(data.decls)}
        {colour}
        sort={panel.sort ?? []}
        names={(id) => data?.names?.get(id)}
        {hrefOf}
        {selected}
        {onselect}
        {styles}
        marks={data.compare?.marks}
      />
    {:else if panel.view === 'form' && data.kind && data.records[0]}
      <FormView
        record={data.records[0]}
        kind={data.kind}
        aspects={aspectsOf(data.kind.name, data.decls)}
        space={data.space}
        {editor}
        gap={data.gap ?? null}
        lists={listValues(data.decls)}
        fields={Array.isArray(panel.fields) ? panel.fields : undefined}
      />
    {:else if panel.view === 'card' && data.records[0]}
      <CardView record={data.records[0]} kind={data.kind} href={hrefOf(data.records[0])} level={3} {styles} />
    {:else if panel.view === 'tree'}
      <TreeView
        records={data.records}
        kinds={data.decls.filter((d) => d.word === 'kind')}
        label={title}
        space={data.space}
        {editor}
        {selected}
        {onselect}
        {hrefOf}
        {hide}
        {labelSetting}
        {styles}
        marks={data.compare?.marks}
      />
    {:else if panel.view === 'rack'}
      <RackView
        racks={data.records}
        devices={data.devices ?? []}
        holds={data.holds ?? []}
        {ownHold}
        marks={data.compare?.marks}
        was={data.compare?.was}
        faces="both"
        {hide}
        {labelSetting}
        space={data.space}
        {editor}
        {styles}
        {hrefOf}
      />
    {:else if panel.view === 'graph' && data.kind}
      <GraphView
        nodes={data.nodes ?? []}
        edges={data.records}
        edgeKind={data.kind}
        label={title}
        space={data.space}
        {editor}
        nodeLabel={nodeLabel(data.decls)}
        {hide}
        {hrefOf}
        {styles}
      />
    {:else}
      <p class="muted">Nothing to show.</p>
    {/if}
  {/if}
</section>

<style>
  h2 {
    margin-top: 0;
    font-size: 1.125rem;
  }
</style>
