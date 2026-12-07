<script lang="ts">
  // View type `table`: records as rows in an ARIA grid. Arrow keys move;
  // Enter or F2 edits; Esc cancels; Enter sends one `record.update`.
  // Headers are buttons with `aria-sort`. In a branch or change set context,
  // rows carry the marks against main. See `design/screens#accessibility`.
  import { tick } from 'svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { partStyle } from '../lib/actions';
  import { ApiProblem } from '../lib/api/client';
  import type { Command, Record } from '../lib/api/ops';
  import type { EditDecision } from '../lib/context';
  import type { Editor } from '../lib/edit.svelte';
  import { live } from '../lib/live.svelte';
  import { MARK_TEXT, MARK_TOKEN, type Marks } from '../lib/marks';
  import { colourToken } from '../lib/tokens';
  import { formatValue, inputText, parseInput, sameValue } from '../lib/values';
  import type { PartStyle } from '../lib/viewtypes';
  import { wordOf, type Column } from '../lib/words';

  interface Props {
    records: Record[];
    columns: Column[];
    /** The accessible name of the grid. */
    label: string;
    /** The space of the records. A column can name another space. */
    space: string;
    editor: Editor;
    /** The allowed transitions of the life cycle, by state. */
    transitions?: { [state: string]: string[] };
    /** List values of `enum` fields, by list name. */
    lists?: { [list: string]: string[] };
    colour?: { value: string; map: { [key: string]: string } };
    sort?: string[];
    names?: (id: string) => string | undefined;
    hrefOf?: (record: Record) => string;
    selected?: string | null;
    onselect?: (record: Record) => void;
    styles?: { [part: string]: PartStyle };
    /** Marks against main, by thing id. `records` also holds the removed records. */
    marks?: Marks;
  }

  let {
    records,
    columns,
    label,
    space,
    editor,
    transitions = {},
    lists = {},
    colour,
    sort = [],
    names,
    hrefOf,
    selected = null,
    onselect,
    styles = {},
    marks = {},
  }: Props = $props();

  const gridId = `grid-${Math.random().toString(36).slice(2, 9)}`;
  let filter = $state('');
  let sortBy = $state<{ id: string; dir: 'ascending' | 'descending' } | null>(null);
  let active = $state({ row: 1, col: 0 });
  let editing = $state<{ row: number; col: number; text: string; error: string | null; busy: boolean } | null>(null);
  let grid: HTMLTableElement | undefined = $state();

  $effect(() => {
    if (sortBy === null && sort.length) {
      const first = sort[0].replace(/^-/, '');
      const col = columns.find((c) => c.id === first || c.id.endsWith(`.${first.split('.').pop()}`));
      if (col) sortBy = { id: col.id, dir: sort[0].startsWith('-') ? 'descending' : 'ascending' };
    }
  });

  function raw(record: Record, column: Column): unknown {
    if (column.source === 'state') return record.state;
    if (column.source === 'computed') return record.fields?.[column.id];
    return record.values[column.id];
  }

  function denied(record: Record, column: Column): boolean {
    return record.denied?.includes(column.id) ?? false;
  }

  function text(record: Record, column: Column): string {
    if (denied(record, column)) return 'no access';
    return formatValue(raw(record, column), column.field?.def, names);
  }

  function columnSpace(column: Column): string {
    return column.space ?? space;
  }

  const rows = $derived.by(() => {
    const needle = filter.trim().toLowerCase();
    let list = needle
      ? records.filter((r) => columns.some((c) => text(r, c).toLowerCase().includes(needle)))
      : [...records];
    if (sortBy) {
      const col = columns.find((c) => c.id === sortBy!.id);
      if (col) {
        const dir = sortBy.dir === 'ascending' ? 1 : -1;
        list = list.sort((a, b) => {
          const x = raw(a, col);
          const y = raw(b, col);
          if (typeof x === 'number' && typeof y === 'number') return (x - y) * dir;
          return text(a, col).localeCompare(text(b, col), undefined, { numeric: true }) * dir;
        });
      }
    }
    return list;
  });

  function decision(record: Record, column: Column, index: number): EditDecision {
    if (index === 0 && hrefOf) {
      return { mode: 'read-only', reason: 'computed', hint: 'The first column opens the record.' };
    }
    if (marks[record.id] === 'removed') {
      return { mode: 'read-only', reason: 'computed', hint: 'Read only: the context removes this record.' };
    }
    const writable = column.source === 'state' || (column.source === 'field' && !!column.field && !column.field.def.compute && column.field.def.mode !== 'observed');
    return editor.decide(columnSpace(column), { writable, denied: denied(record, column) });
  }

  const otherSpaceAction = $derived.by(() => {
    for (const column of columns) {
      if (!rows.length) break;
      const d = editor.decide(columnSpace(column), { writable: true });
      if (d.mode === 'read-only' && d.action) return d.action;
    }
    return null;
  });

  function cell(row: number, col: number): HTMLElement | null {
    return grid?.querySelector<HTMLElement>(`[data-cell="${row}:${col}"]`) ?? null;
  }

  async function focusCell(row: number, col: number) {
    active = { row, col };
    await tick();
    cell(row, col)?.focus();
  }

  function toggleSort(column: Column) {
    sortBy =
      sortBy?.id === column.id
        ? { id: column.id, dir: sortBy.dir === 'ascending' ? 'descending' : 'ascending' }
        : { id: column.id, dir: 'ascending' };
  }

  function startEdit(row: number, col: number) {
    const record = rows[row - 1];
    const column = columns[col];
    if (!record || !column) return;
    const d = decision(record, column, col);
    if (d.mode === 'read-only') {
      if (col === 0 && hrefOf) cell(row, col)?.querySelector('a')?.click();
      else live.say(d.hint);
      return;
    }
    const value = raw(record, column);
    editing = {
      row,
      col,
      text: column.field ? inputText(value, column.field.def) : String(value ?? ''),
      error: null,
      busy: false,
    };
    tick().then(() => document.getElementById(`${gridId}-edit`)?.focus());
  }

  async function cancelEdit() {
    if (!editing) return;
    const { row, col } = editing;
    editing = null;
    await focusCell(row, col);
  }

  async function commit() {
    if (!editing || editing.busy) return;
    const record = rows[editing.row - 1];
    const column = columns[editing.col];
    const d = decision(record, column, editing.col);
    let command: Command;
    if (column.source === 'state') {
      if (!editing.text || editing.text === record.state) return cancelEdit();
      command = { op: 'record.set-state', thing: record.id, state: editing.text };
    } else if (column.field) {
      const parsed = parseInput(editing.text, column.field.def);
      if (!parsed.ok) {
        editing.error = parsed.message;
        return;
      }
      if (sameValue(parsed.value, record.values[column.id])) return cancelEdit();
      command =
        parsed.value === undefined
          ? { op: 'record.update', thing: record.id, unset: [column.id], expect_seq: record.seq }
          : { op: 'record.update', thing: record.id, set: { [column.id]: parsed.value }, expect_seq: record.seq };
    } else return cancelEdit();
    editing.busy = true;
    try {
      const sent = await editor.submit(d, [command]);
      if (sent) await cancelEdit();
      else if (editing) editing.busy = false;
    } catch (error) {
      if (!editing) return;
      editing.busy = false;
      editing.error = error instanceof ApiProblem ? (error.problem.detail ?? error.problem.title) : String(error);
    }
  }

  function editKey(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.key === 'Escape') {
      event.preventDefault();
      cancelEdit();
    } else if (event.key === 'Enter') {
      event.preventDefault();
      commit();
    }
  }

  function keydown(event: KeyboardEvent) {
    if (editing) return;
    const lastRow = rows.length;
    const lastCol = columns.length - 1;
    let { row, col } = active;
    switch (event.key) {
      case 'ArrowDown':
        row = Math.min(lastRow, row + 1);
        break;
      case 'ArrowUp':
        row = Math.max(0, row - 1);
        break;
      case 'ArrowRight':
        col = Math.min(lastCol, col + 1);
        break;
      case 'ArrowLeft':
        col = Math.max(0, col - 1);
        break;
      case 'Home':
        col = 0;
        if (event.ctrlKey) row = rows.length ? 1 : 0;
        break;
      case 'End':
        col = lastCol;
        if (event.ctrlKey) row = lastRow;
        break;
      case 'PageDown':
        row = Math.min(lastRow, row + 10);
        break;
      case 'PageUp':
        row = Math.max(rows.length ? 1 : 0, row - 10);
        break;
      case 'Enter':
      case 'F2':
        if (row > 0) {
          event.preventDefault();
          startEdit(row, col);
        }
        return;
      case ' ':
        if (row > 0 && onselect) {
          event.preventDefault();
          onselect(rows[row - 1]);
        }
        return;
      default:
        return;
    }
    event.preventDefault();
    focusCell(row, col);
  }

  /** Keeps the tab stop on the cell that has the focus. */
  function focusIn(event: FocusEvent) {
    const at = (event.target as HTMLElement).closest('[data-cell]')?.getAttribute('data-cell');
    if (!at || editing) return;
    const [row, col] = at.split(':').map(Number);
    if (row !== active.row || col !== active.col) active = { row, col };
  }

  function rowToken(record: Record) {
    return colour ? colourToken(record.fields?.[colour.value], colour.map) : null;
  }

  function observedDiffers(record: Record, column: Column): boolean {
    if (column.field?.def.mode !== 'both') return false;
    const first = record.observed?.[column.id]?.[0];
    return !!first && !sameValue(first.value, record.values[column.id]);
  }

  const activeRow = $derived(Math.min(active.row, rows.length));
</script>

<div class="table-view">
  <div class="toolbar row no-print">
    <label for="{gridId}-filter" class="visually-hidden">Filter the rows of {label}</label>
    <input id="{gridId}-filter" type="search" placeholder="Filter rows" bind:value={filter} />
    <span class="muted" aria-live="off">{rows.length} of {records.length} rows</span>
    {#if otherSpaceAction}
      <button type="button" onclick={() => editor.openChangeSet(otherSpaceAction.branch, otherSpaceAction.space)}>
        Open a change set to edit {otherSpaceAction.space}
      </button>
    {/if}
  </div>
  <div class="scroll" role="region" aria-label="{label}, scrolls" tabindex="-1">
    <table
      role="grid"
      aria-label={label}
      aria-rowcount={rows.length + 1}
      bind:this={grid}
      onkeydown={keydown}
      onfocusin={focusIn}
    >
      <thead>
        <tr aria-rowindex={1} use:partStyle={styles['table.header']}>
          {#each columns as column, c (column.id)}
            <th
              role="columnheader"
              scope="col"
              aria-sort={sortBy?.id === column.id ? sortBy.dir : 'none'}
              class:key={c === 0}
            >
              <button
                type="button"
                data-cell="0:{c}"
                tabindex={activeRow === 0 && active.col === c ? 0 : -1}
                onclick={() => {
                  active = { row: 0, col: c };
                  toggleSort(column);
                }}
              >
                {column.label}
                <span aria-hidden="true" class="sort">
                  {sortBy?.id === column.id ? (sortBy.dir === 'ascending' ? '▲' : '▼') : ''}
                </span>
              </button>
            </th>
          {/each}
        </tr>
      </thead>
      <tbody>
        {#each rows as record, r (record.id)}
          {@const token = rowToken(record)}
          <tr
            aria-rowindex={r + 2}
            aria-selected={onselect ? selected === record.id : undefined}
            class={[token ? `tok-${token}` : undefined, marks[record.id] ? `mark-${marks[record.id]}` : undefined]}
            use:partStyle={styles['table.row']}
          >
            {#each columns as column, c (column.id)}
              {@const d = decision(record, column, c)}
              {@const isEditing = editing?.row === r + 1 && editing?.col === c}
              <td
                role="gridcell"
                data-cell="{r + 1}:{c}"
                tabindex={activeRow === r + 1 && active.col === c && !isEditing ? 0 : -1}
                aria-readonly={d.mode === 'read-only' ? 'true' : undefined}
                title={d.mode === 'read-only' && !(c === 0 && hrefOf) ? d.hint : undefined}
                class:key={c === 0}
                class:no-access={denied(record, column)}
                onclick={() => (active = { row: r + 1, col: c })}
                ondblclick={() => startEdit(r + 1, c)}
              >
                {#if isEditing && editing}
                  {@const def = column.field?.def}
                  {#if column.source === 'state'}
                    <select
                      id="{gridId}-edit"
                      aria-label="New state of {text(record, columns[0])}"
                      bind:value={editing.text}
                      onkeydown={editKey}
                    >
                      <option value={record.state}>{record.state}</option>
                      {#each transitions[record.state ?? ''] ?? [] as next (next)}
                        <option value={next}>{next}</option>
                      {/each}
                    </select>
                  {:else if def?.type === 'enum' && def.list && lists[wordOf(def.list)]}
                    <select id="{gridId}-edit" aria-label={column.label} bind:value={editing.text} onkeydown={editKey}>
                      <option value="">(none)</option>
                      {#each lists[wordOf(def.list)] as value (value)}<option {value}>{value}</option>{/each}
                    </select>
                  {:else if def?.type === 'boolean'}
                    <select id="{gridId}-edit" aria-label={column.label} bind:value={editing.text} onkeydown={editKey}>
                      <option value="">(none)</option>
                      <option value="true">Yes</option>
                      <option value="false">No</option>
                    </select>
                  {:else}
                    <input
                      id="{gridId}-edit"
                      aria-label={column.label}
                      bind:value={editing.text}
                      onkeydown={editKey}
                      aria-invalid={editing.error ? 'true' : undefined}
                      aria-describedby={editing.error ? `${gridId}-edit-error` : undefined}
                    />
                  {/if}
                  {#if editing.error}<span class="error" id="{gridId}-edit-error">{editing.error}</span>{/if}
                {:else}
                  {#if c === 0 && token}<TokenBadge {token} compact />{/if}
                  {#if c === 0 && marks[record.id]}
                    <TokenBadge token={MARK_TOKEN[marks[record.id]]} label={MARK_TEXT[marks[record.id]]} />
                  {/if}
                  {#if c === 0 && hrefOf}
                    <a href={hrefOf(record)} tabindex="-1">{text(record, column) || record.id}</a>
                    {#if record.sketch}<span class="badge tok-muted">sketch</span>{/if}
                  {:else}
                    {#if record.estimates.includes(column.id)}<span aria-hidden="true">≈</span><span class="visually-hidden">estimate:</span>{/if}
                    <span>{text(record, column)}</span>
                    {#if observedDiffers(record, column)}
                      <TokenBadge token="warning" compact text="observed {formatValue(record.observed?.[column.id]?.[0]?.value, column.field?.def)}" />
                    {/if}
                  {/if}
                {/if}
              </td>
            {/each}
          </tr>
        {:else}
          <tr aria-rowindex={2}>
            <td role="gridcell" colspan={columns.length} class="muted">No records.</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
</div>

<style>
  .toolbar {
    margin-bottom: 0.5rem;
  }

  .scroll {
    overflow: auto;
    max-height: 70vh;
    border: 1px solid var(--border);
    border-radius: 4px;
  }

  table {
    width: 100%;
    font-size: 0.9375rem;
  }

  th {
    position: sticky;
    top: 0;
    z-index: 2;
    background: var(--surface);
    padding: 0;
    white-space: nowrap;
  }

  th button {
    width: 100%;
    border: none;
    border-radius: 0;
    background: none;
    font-weight: 700;
    justify-content: space-between;
  }

  .sort {
    min-width: 1ch;
  }

  td {
    min-width: 6rem;
    white-space: nowrap;
  }

  td:focus-visible,
  th button:focus-visible {
    outline-offset: -3px;
  }

  /* The key column stays in view when the table scrolls. */
  .key {
    position: sticky;
    left: 0;
    z-index: 1;
    background: var(--bg);
  }

  th.key {
    z-index: 3;
    background: var(--surface);
  }

  tr[aria-selected='true'] td {
    box-shadow: inset 0 0 0 2px var(--link);
  }

  /* A mark shows as a bar at the start of the row and as the icon and
     text of its token in the key cell. */
  tr[class*='mark-'] td.key {
    box-shadow: inset 4px 0 0 var(--mark);
  }

  tr.mark-added {
    --mark: var(--tok-added-fg);
  }

  tr.mark-changed,
  tr.mark-moved {
    --mark: var(--tok-changed-fg);
  }

  tr.mark-removed {
    --mark: var(--tok-removed-fg);
  }

  tr.mark-removed td span,
  tr.mark-removed td a {
    text-decoration: line-through;
  }

  tr.mark-conflict {
    --mark: var(--tok-conflict-fg);
  }

  .no-access {
    color: var(--fg-muted);
    font-style: italic;
  }

  .error {
    display: block;
    color: var(--tok-stop-fg);
    white-space: normal;
  }

  td input,
  td select {
    width: 100%;
    min-width: 8rem;
  }
</style>
