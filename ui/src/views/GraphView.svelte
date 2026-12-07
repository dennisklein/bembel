<script lang="ts">
  // View type `graph` of the Physical pack: nodes and edges, for example
  // ports and cables. The edge table (end a, end b, fields) is the main
  // view; the drawing is an extra. See `design/screens#accessibility`.
  import { onMount } from 'svelte';
  import Dialog from '../components/Dialog.svelte';
  import { partStyle } from '../lib/actions';
  import { ApiProblem } from '../lib/api/client';
  import type { Command, Declaration, Record } from '../lib/api/ops';
  import type { Editor } from '../lib/edit.svelte';
  import { live } from '../lib/live.svelte';
  import { formatValue } from '../lib/values';
  import type { PartStyle } from '../lib/viewtypes';
  import { edgeEnds, fieldLabel, fieldsOf, titleField } from '../lib/words';

  interface Props {
    nodes: Record[];
    edges: Record[];
    edgeKind: Declaration;
    label: string;
    space: string;
    editor: Editor;
    nodeLabel?: (node: Record) => string;
    hide?: string[];
    hrefOf?: (record: Record) => string;
    styles?: { [part: string]: PartStyle };
  }

  let { nodes, edges, edgeKind, label, space, editor, nodeLabel, hide = [], hrefOf, styles = {} }: Props = $props();

  const viewId = `graph-${Math.random().toString(36).slice(2, 9)}`;
  let small = $state(false);

  onMount(() => {
    const query = window.matchMedia('(max-width: 639.98px)');
    small = query.matches;
    const change = () => (small = query.matches);
    query.addEventListener('change', change);
    return () => query.removeEventListener('change', change);
  });

  const ends = $derived(edgeEnds(edgeKind));
  const extra = $derived(fieldsOf(edgeKind).filter((f) => f.path !== ends.a?.path && f.path !== ends.b?.path));
  const byId = $derived(new Map(nodes.map((n) => [n.id, n])));
  const edgeTitle = $derived(titleField(edgeKind));

  function nameOf(id: unknown): string {
    if (typeof id !== 'string') return '—';
    const node = byId.get(id);
    if (!node) return formatValue(id, { type: 'ref' });
    return nodeLabel?.(node) ?? node.id;
  }

  function endOf(edge: Record, end: 'a' | 'b'): string | undefined {
    const field = end === 'a' ? ends.a : ends.b;
    const value = field ? edge.values[field.path] : undefined;
    return typeof value === 'string' ? value : undefined;
  }

  const used = $derived(new Set(edges.flatMap((e) => [endOf(e, 'a'), endOf(e, 'b')]).filter(Boolean)));
  const free = $derived(nodes.filter((n) => !used.has(n.id)));

  // The drawing: nodes on a circle, edges as lines.
  const layout = $derived.by(() => {
    const n = Math.max(nodes.length, 1);
    const r = 40 + n * 6;
    const size = 2 * r + 160;
    const pos = new Map(
      nodes.map((node, i) => {
        const a = (2 * Math.PI * i) / n - Math.PI / 2;
        return [node.id, { x: size / 2 + r * Math.cos(a), y: size / 2 + r * Math.sin(a), left: Math.cos(a) < 0 }];
      }),
    );
    return { size, pos };
  });

  // Connect dialog.
  let open = $state(false);
  let a = $state('');
  let b = $state('');
  let edgeLabel = $state('');
  let error = $state<string | null>(null);
  let busy = $state(false);

  function decision() {
    return editor.decide(space, { writable: true });
  }

  function openConnect() {
    const d = decision();
    if (d.mode === 'read-only') {
      live.say(d.hint);
      return;
    }
    a = '';
    b = '';
    edgeLabel = '';
    error = null;
    open = true;
  }

  async function send(commands: Command[]): Promise<boolean> {
    busy = true;
    try {
      return await editor.submit(decision(), commands);
    } finally {
      busy = false;
    }
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (!a || !b || a === b) {
      error = 'Choose two different ends.';
      return;
    }
    const command: Command = { op: 'edge.connect', kind: edgeKind.name, a, b };
    const labelField = extra.find((f) => f.name === 'label');
    if (edgeLabel.trim() && labelField) command.set = { [labelField.path]: edgeLabel.trim() };
    try {
      if (await send([command])) open = false;
    } catch (e) {
      error = e instanceof ApiProblem ? (e.problem.detail ?? e.problem.title) : String(e);
    }
  }

  async function disconnect(edge: Record) {
    const d = decision();
    if (d.mode === 'read-only') {
      live.say(d.hint);
      return;
    }
    try {
      await send([{ op: 'edge.disconnect', edge: edge.id }]);
    } catch (e) {
      live.say(e instanceof ApiProblem ? (e.problem.detail ?? e.problem.title) : String(e));
    }
  }
</script>

<div class="graph-view">
  <div class="row no-print">
    <button type="button" onclick={openConnect}>Connect…</button>
    <span class="muted">{edges.length} edges, {free.length} free ends</span>
  </div>
  {#if !hide.includes('graph.edge-table')}
    <table class="edges" use:partStyle={styles['graph.edge-table']}>
      <caption>{label}: edges</caption>
      <thead>
        <tr>
          <th scope="col">{edgeTitle && edgeTitle.name !== ends.a?.name ? fieldLabel(edgeTitle) : 'Edge'}</th>
          <th scope="col">{ends.a ? fieldLabel(ends.a) : 'End a'} (end a)</th>
          <th scope="col">{ends.b ? fieldLabel(ends.b) : 'End b'} (end b)</th>
          {#each extra.filter((f) => f.path !== edgeTitle?.path) as field (field.path)}<th scope="col">{fieldLabel(field)}</th>{/each}
          <th scope="col">State</th>
          <th scope="col"><span class="visually-hidden">Actions</span></th>
        </tr>
      </thead>
      <tbody>
        {#each edges as edge (edge.id)}
          {@const name = edgeTitle ? formatValue(edge.values[edgeTitle.path], edgeTitle.def) : ''}
          <tr use:partStyle={styles['graph.edge']}>
            <th scope="row">
              {#if hrefOf}<a href={hrefOf(edge)}>{name || edge.id.slice(-6)}</a>{:else}{name || edge.id.slice(-6)}{/if}
            </th>
            <td>{nameOf(endOf(edge, 'a'))}</td>
            <td>{nameOf(endOf(edge, 'b'))}</td>
            {#each extra.filter((f) => f.path !== edgeTitle?.path) as field (field.path)}
              <td>{formatValue(edge.values[field.path], field.def)}</td>
            {/each}
            <td>{edge.state ?? ''}</td>
            <td>
              <button type="button" onclick={() => disconnect(edge)}>
                Disconnect&#32;<span class="visually-hidden">{name || 'edge'} between {nameOf(endOf(edge, 'a'))} and {nameOf(endOf(edge, 'b'))}</span>
              </button>
            </td>
          </tr>
        {:else}
          <tr><td colspan={5 + extra.length} class="muted">No edges.</td></tr>
        {/each}
      </tbody>
    </table>
  {/if}
  {#if !small && nodes.length}
    <svg
      class="drawing"
      aria-hidden="true"
      viewBox="0 0 {layout.size} {layout.size}"
      width={Math.min(layout.size, 640)}
      height={Math.min(layout.size, 640)}
    >
      {#each edges as edge (edge.id)}
        {@const p = layout.pos.get(endOf(edge, 'a') ?? '')}
        {@const q = layout.pos.get(endOf(edge, 'b') ?? '')}
        {#if p && q}<line x1={p.x} y1={p.y} x2={q.x} y2={q.y} class="edge-line" />{/if}
      {/each}
      {#each nodes as node (node.id)}
        {@const p = layout.pos.get(node.id)!}
        <circle cx={p.x} cy={p.y} r="5" class="node-dot" class:free={!used.has(node.id)} />
        <text x={p.left ? p.x - 9 : p.x + 9} y={p.y + 4} text-anchor={p.left ? 'end' : 'start'} class="node-text">{nameOf(node.id)}</text>
      {/each}
    </svg>
  {/if}
</div>

<Dialog bind:open title="Connect two ends">
  <form id="{viewId}-connect" onsubmit={connect} novalidate>
    {#if error}<p class="notice tok-stop" role="alert">{error}</p>{/if}
    <div class="field">
      <label for="{viewId}-a">End a</label>
      <select id="{viewId}-a" bind:value={a}>
        <option value="">Choose a free end</option>
        {#each free as n (n.id)}<option value={n.id}>{nameOf(n.id)}</option>{/each}
      </select>
    </div>
    <div class="field">
      <label for="{viewId}-b">End b</label>
      <select id="{viewId}-b" bind:value={b}>
        <option value="">Choose a free end</option>
        {#each free.filter((n) => n.id !== a) as n (n.id)}<option value={n.id}>{nameOf(n.id)}</option>{/each}
      </select>
    </div>
    {#if extra.some((f) => f.name === 'label')}
      <div class="field">
        <label for="{viewId}-label">Label</label>
        <input id="{viewId}-label" bind:value={edgeLabel} />
      </div>
    {/if}
  </form>
  {#snippet actions()}
    <button type="button" onclick={() => (open = false)}>Cancel</button>
    <button type="submit" class="primary" form="{viewId}-connect" disabled={busy}>Connect</button>
  {/snippet}
</Dialog>

<style>
  .edges {
    width: 100%;
    margin: 0.5rem 0;
  }

  caption {
    text-align: left;
    font-weight: 700;
    padding-bottom: 0.25rem;
  }

  .drawing {
    max-width: 100%;
    height: auto;
    border: 1px solid var(--border);
    border-radius: 4px;
  }

  .edge-line {
    stroke: var(--tok-info-fg);
    stroke-width: 2;
  }

  .node-dot {
    fill: var(--fg);
  }

  .node-dot.free {
    fill: var(--bg);
    stroke: var(--fg);
    stroke-width: 1.5;
  }

  .node-text {
    fill: var(--fg);
    font-size: 12px;
  }
</style>
