<script lang="ts">
  // View type `tree`: an ARIA tree view of a tree primitive, with counts per
  // node. "Move to…" (key M) opens a parent picker and sends `record.update`
  // of the parent field. In a branch or change set context, nodes carry the
  // marks against main. See `design/screens#accessibility`.
  import { tick } from 'svelte';
  import Dialog from '../components/Dialog.svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { css, partStyle } from '../lib/actions';
  import { ApiProblem } from '../lib/api/client';
  import type { Declaration, Record } from '../lib/api/ops';
  import type { Editor } from '../lib/edit.svelte';
  import { live } from '../lib/live.svelte';
  import { MARK_TEXT, MARK_TOKEN, type Marks } from '../lib/marks';
  import type { PartStyle } from '../lib/viewtypes';
  import { parentField, titleField, wordOf } from '../lib/words';

  interface Props {
    records: Record[];
    /** The kinds of the records, with their parent fields. */
    kinds: Declaration[];
    label: string;
    space: string;
    editor: Editor;
    selected?: string | null;
    onselect?: (record: Record) => void;
    hrefOf?: (record: Record) => string;
    /** Named parts to hide: `tree.count`. */
    hide?: string[];
    /** The setting `label`: field, width and cut of the node labels. */
    labelSetting?: { field?: string; width?: number; cut?: 'end' | 'middle' };
    styles?: { [part: string]: PartStyle };
    /** Marks against main, by thing id. `records` also holds the removed records. */
    marks?: Marks;
  }

  let {
    records,
    kinds,
    label,
    space,
    editor,
    selected = null,
    onselect,
    hrefOf,
    hide = [],
    labelSetting,
    styles = {},
    marks = {},
  }: Props = $props();

  const treeId = `tree-${Math.random().toString(36).slice(2, 9)}`;
  let expanded = $state<Set<string>>(new Set());
  let focused = $state<string | null>(null);
  let tree: HTMLElement | undefined = $state();
  let moving = $state<Record | null>(null);
  let moveOpen = $state(false);
  let moveTo = $state('');
  let moveError = $state<string | null>(null);

  const kindOf = (r: Record) => kinds.find((k) => k.name === r.kind);

  function parentLink(r: Record): { path: string; target: string; value: string | null } | null {
    const kind = kindOf(r);
    const field = kind ? parentField(kind) : undefined;
    if (!field) return null;
    const value = r.values[field.path];
    return { path: field.path, target: wordOf(field.def.target ?? ''), value: typeof value === 'string' ? value : null };
  }

  function cut(text: string): string {
    const width = labelSetting?.width;
    if (!width || text.length <= width) return text;
    if (labelSetting?.cut === 'middle') {
      const half = Math.floor((width - 1) / 2);
      return `${text.slice(0, half)}…${text.slice(text.length - (width - 1 - half))}`;
    }
    return `${text.slice(0, width - 1)}…`;
  }

  function nameOf(r: Record): string {
    const path = labelSetting?.field;
    if (path && r.values[path] !== undefined) return cut(String(r.values[path]));
    const kind = kindOf(r);
    const field = kind ? titleField(kind) : undefined;
    const value = field ? r.values[field.path] : undefined;
    return cut(value !== undefined ? String(value) : r.id);
  }

  const byId = $derived(new Map(records.map((r) => [r.id, r])));
  const children = $derived.by(() => {
    const map = new Map<string | null, Record[]>();
    for (const r of records) {
      const parent = parentLink(r)?.value ?? null;
      const key = parent && byId.has(parent) ? parent : null;
      if (!map.has(key)) map.set(key, []);
      map.get(key)!.push(r);
    }
    for (const list of map.values()) list.sort((a, b) => nameOf(a).localeCompare(nameOf(b), undefined, { numeric: true }));
    return map;
  });

  interface Node {
    record: Record;
    level: number;
    setsize: number;
    posinset: number;
    count: number;
  }

  const visible = $derived.by(() => {
    const out: Node[] = [];
    const walk = (parent: string | null, level: number) => {
      const list = children.get(parent) ?? [];
      list.forEach((record, i) => {
        const count = children.get(record.id)?.length ?? 0;
        out.push({ record, level, setsize: list.length, posinset: i + 1, count });
        if (count && expanded.has(record.id)) walk(record.id, level + 1);
      });
    };
    walk(null, 1);
    return out;
  });

  const active = $derived(focused && visible.some((n) => n.record.id === focused) ? focused : (visible[0]?.record.id ?? null));

  async function focusNode(id: string) {
    focused = id;
    await tick();
    tree?.querySelector<HTMLElement>(`[data-node="${CSS.escape(id)}"]`)?.focus();
  }

  function toggle(id: string, open?: boolean) {
    const next = new Set(expanded);
    if (open ?? !next.has(id)) next.add(id);
    else next.delete(id);
    expanded = next;
  }

  function descendants(id: string): Set<string> {
    const out = new Set<string>();
    const walk = (p: string) => {
      for (const c of children.get(p) ?? []) {
        out.add(c.id);
        walk(c.id);
      }
    };
    walk(id);
    return out;
  }

  const candidates = $derived.by(() => {
    if (!moving) return [];
    const link = parentLink(moving);
    if (!link) return [];
    const blocked = descendants(moving.id);
    return records.filter((r) => r.kind === link.target && r.id !== moving!.id && !blocked.has(r.id));
  });

  function openMove(record: Record) {
    if (marks[record.id] === 'removed') {
      live.say(`${nameOf(record)} is removed in this context.`);
      return;
    }
    const link = parentLink(record);
    if (!link) {
      live.say(`${nameOf(record)} has no parent field.`);
      return;
    }
    const d = editor.decide(space, { writable: true });
    if (d.mode === 'read-only') {
      live.say(d.hint);
      return;
    }
    moving = record;
    moveTo = link.value ?? '';
    moveError = null;
    moveOpen = true;
  }

  async function move(event: SubmitEvent) {
    event.preventDefault();
    if (!moving) return;
    const link = parentLink(moving)!;
    if (!moveTo || moveTo === link.value) {
      moveOpen = false;
      return;
    }
    try {
      const sent = await editor.submit(editor.decide(space, { writable: true }), [
        { op: 'record.update', thing: moving.id, set: { [link.path]: moveTo }, expect_seq: moving.seq },
      ]);
      if (sent) {
        moveOpen = false;
        toggle(moveTo, true);
      }
    } catch (error) {
      moveError = error instanceof ApiProblem ? (error.problem.detail ?? error.problem.title) : String(error);
    }
  }

  function keydown(event: KeyboardEvent, node: Node) {
    const i = visible.findIndex((n) => n.record.id === node.record.id);
    const id = node.record.id;
    switch (event.key) {
      case 'ArrowDown':
        if (i < visible.length - 1) focusNode(visible[i + 1].record.id);
        break;
      case 'ArrowUp':
        if (i > 0) focusNode(visible[i - 1].record.id);
        break;
      case 'ArrowRight':
        if (node.count && !expanded.has(id)) toggle(id, true);
        else if (node.count) focusNode(children.get(id)![0].id);
        break;
      case 'ArrowLeft': {
        if (node.count && expanded.has(id)) toggle(id, false);
        else {
          const parent = parentLink(node.record)?.value;
          if (parent && byId.has(parent)) focusNode(parent);
        }
        break;
      }
      case 'Home':
        if (visible.length) focusNode(visible[0].record.id);
        break;
      case 'End':
        if (visible.length) focusNode(visible[visible.length - 1].record.id);
        break;
      case 'Enter':
      case ' ':
        onselect?.(node.record);
        if (!onselect && hrefOf) tree?.querySelector<HTMLAnchorElement>(`[data-node="${CSS.escape(id)}"] a`)?.click();
        break;
      case 'm':
      case 'M':
        if (event.ctrlKey || event.metaKey || event.altKey) return;
        openMove(node.record);
        break;
      default:
        return;
    }
    event.preventDefault();
    event.stopPropagation();
  }
</script>

<div class="tree-view">
  <p class="muted hint" id="{treeId}-help">Arrow keys move and open nodes. M moves the node to another parent.</p>
  {#if !visible.length}<p class="muted">No records.</p>{/if}
  <ul role="tree" aria-label={label} aria-describedby="{treeId}-help" bind:this={tree} class="list-plain" hidden={!visible.length}>
    {#each visible as node (node.record.id)}
      <li
        role="treeitem"
        data-node={node.record.id}
        aria-level={node.level}
        aria-setsize={node.setsize}
        aria-posinset={node.posinset}
        aria-expanded={node.count ? expanded.has(node.record.id) : undefined}
        aria-selected={onselect ? selected === node.record.id : undefined}
        tabindex={active === node.record.id ? 0 : -1}
        onkeydown={(e) => keydown(e, node)}
        onfocus={() => (focused = node.record.id)}
        class={marks[node.record.id] ? `mark-${marks[node.record.id]}` : undefined}
        use:css={{ '--level': node.level - 1 }}
        use:partStyle={styles['tree.node']}
      >
        <span class="node">
          {#if node.count}
            <span class="twisty" aria-hidden="true" onclick={() => toggle(node.record.id)} role="presentation">{expanded.has(node.record.id) ? '▾' : '▸'}</span>
          {:else}
            <span class="twisty" aria-hidden="true"></span>
          {/if}
          {#if hrefOf}<a href={hrefOf(node.record)} tabindex="-1" class="name">{nameOf(node.record)}</a>{:else}<span class="name">{nameOf(node.record)}</span>{/if}
          <span class="muted kind">{node.record.kind.split('/')[1]}</span>
          {#if marks[node.record.id]}
            <TokenBadge token={MARK_TOKEN[marks[node.record.id]]} label={MARK_TEXT[marks[node.record.id]]} />
          {/if}
          {#if node.count && !hide.includes('tree.count')}
            <span class="count badge tok-muted">{node.count}&#32;<span class="visually-hidden">children</span></span>
          {/if}
          <button type="button" class="link move" tabindex="-1" onclick={() => openMove(node.record)}>
            Move…&#32;<span class="visually-hidden">{nameOf(node.record)}</span>
          </button>
        </span>
      </li>
    {/each}
  </ul>
</div>

<Dialog bind:open={moveOpen} title="Move {moving ? nameOf(moving) : ''} to…">
  <form id="{treeId}-move" onsubmit={move}>
    {#if moveError}<p class="notice tok-stop" role="alert">{moveError}</p>{/if}
    <div class="field">
      <label for="{treeId}-parent">New parent</label>
      <select id="{treeId}-parent" bind:value={moveTo}>
        {#each candidates as c (c.id)}<option value={c.id}>{nameOf(c)}</option>{/each}
      </select>
    </div>
  </form>
  {#snippet actions()}
    <button type="button" onclick={() => (moveOpen = false)}>Cancel</button>
    <button type="submit" class="primary" form="{treeId}-move">Move</button>
  {/snippet}
</Dialog>

<style>
  .hint {
    font-size: 0.875rem;
    margin: 0 0 0.25rem;
  }

  [role='treeitem'] {
    padding-left: calc(var(--level, 0) * 1.25rem);
    border-radius: 4px;
  }

  [role='treeitem'][aria-selected='true'] > .node {
    box-shadow: inset 0 0 0 2px var(--link);
  }

  .node {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    min-height: 1.75rem;
    padding: 0 0.25rem;
  }

  .twisty {
    display: inline-block;
    width: 1.5rem;
    min-height: 1.5rem;
    text-align: center;
    cursor: pointer;
  }

  .kind {
    font-size: 0.8125rem;
  }

  .mark-removed .name {
    text-decoration: line-through;
  }

  .move {
    margin-left: auto;
    font-size: 0.875rem;
  }
</style>
