<script lang="ts">
  // View type `form`: one record in sections, one per kind and aspect.
  // Rarely filled fields fold. Native inputs with labels; an error summary
  // links each `errors[]` pointer to its field. A `ref` field searches the
  // records of its target kind. See `design/screens#view-types`.
  import ErrorSummary from '../components/ErrorSummary.svelte';
  import RefPicker from '../components/RefPicker.svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { ApiProblem } from '../lib/api/client';
  import type { Command, Conflict, Declaration, ProfileGap, Record, WordUse } from '../lib/api/ops';
  import type { Editor } from '../lib/edit.svelte';
  import { formatValue, inputText, inputType, parseInput, sameValue } from '../lib/values';
  import { fieldLabel, formSections, isWritable, localText, wordOf, type Field } from '../lib/words';

  interface Props {
    /** The record; `null` for a new record of `kind`. */
    record: Record | null;
    kind: Declaration;
    aspects?: Declaration[];
    use?: { [word: string]: WordUse | undefined };
    space: string;
    editor: Editor;
    /** Show only the gap to a profile. */
    gap?: ProfileGap | null;
    conflicts?: Conflict[];
    languages?: string[];
    lists?: { [list: string]: string[] };
    names?: (id: string) => string | undefined;
    /** The setting `fields`: field paths in this order, and no others. */
    fields?: string[];
    onsaved?: () => void;
    heading?: string;
  }

  let {
    record,
    kind,
    aspects = [],
    use = {},
    space,
    editor,
    gap = null,
    conflicts = [],
    languages = ['en'],
    lists = {},
    names,
    fields,
    onsaved,
    heading,
  }: Props = $props();

  const formId = `form-${Math.random().toString(36).slice(2, 9)}`;
  const idOf = (path: string) => `${formId}-${path.replace(/[^a-z0-9-]/gi, '_')}`;

  let draft = $state<{ [path: string]: string }>({});
  let sketch = $state(false);
  let errors = $state<{ pointer: string; message: string }[]>([]);
  let problem = $state<ApiProblem | null>(null);
  let busy = $state(false);
  let lastRecord: Record | null | undefined;

  const sections = $derived.by(() => {
    let list = formSections(kind, aspects, use, languages);
    if (fields?.length) {
      const order = fields;
      list = list
        .map((s) => {
          const all = [...s.fields, ...s.folded];
          return { ...s, fields: order.map((p) => all.find((f) => f.path === p)).filter((f): f is Field => !!f), folded: [] };
        })
        .filter((s) => s.fields.length);
    }
    if (gap) {
      const wanted = new Set([...gap.missing, ...gap.estimates]);
      list = list
        .map((s) => ({ ...s, fields: [...s.fields, ...s.folded].filter((f) => wanted.has(f.path)), folded: [] }))
        .filter((s) => s.fields.length);
    }
    return list;
  });

  const allFields = $derived(sections.flatMap((s) => [...s.fields, ...s.folded]));

  function reset() {
    const next: { [path: string]: string } = {};
    for (const field of allFields) {
      next[field.path] = inputText(record?.values[field.path], field.def);
    }
    draft = next;
    sketch = false;
    errors = [];
    problem = null;
  }

  $effect(() => {
    if (record !== lastRecord) {
      lastRecord = record;
      reset();
    }
  });

  const decision = $derived(editor.decide(space, {}));
  const readOnly = $derived(decision.mode === 'read-only');

  function target(pointer: string) {
    const decoded = pointer.replace(/~1/g, '/').replace(/~0/g, '~');
    const field = allFields.find((f) => decoded.endsWith(`/${f.path}`) || decoded === f.path);
    return field ? { id: idOf(field.path), label: fieldLabel(field, languages) } : null;
  }

  function conflictOf(field: Field): Conflict | undefined {
    return conflicts.find((c) => c.path === field.path && (!record || c.thing === record.id));
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    errors = [];
    problem = null;
    const set: { [path: string]: unknown } = {};
    const unset: string[] = [];
    for (const field of allFields) {
      if (!isWritable(field.def)) continue;
      const parsed = parseInput(draft[field.path] ?? '', field.def);
      if (!parsed.ok) {
        errors.push({ pointer: `/set/${field.path.replace(/\//g, '~1')}`, message: parsed.message });
        continue;
      }
      const old = record?.values[field.path];
      if (parsed.value === undefined) {
        if (old !== undefined) unset.push(field.path);
      } else if (!sameValue(parsed.value, old)) set[field.path] = parsed.value;
    }
    if (errors.length) return;
    let command: Command;
    if (record) {
      if (!Object.keys(set).length && !unset.length) return;
      command = { op: 'record.update', thing: record.id, expect_seq: record.seq };
      if (Object.keys(set).length) command.set = set;
      if (unset.length) command.unset = unset;
    } else {
      command = { op: 'record.create', kind: kind.name, set };
      if (sketch) command.sketch = true;
    }
    busy = true;
    try {
      if (await editor.submit(decision, [command])) onsaved?.();
    } catch (error) {
      if (!(error instanceof ApiProblem)) throw error;
      const list = error.problem.errors;
      if (Array.isArray(list) && list.length) errors = list as typeof errors;
      else problem = error;
    } finally {
      busy = false;
    }
  }

  async function send(command: Command) {
    problem = null;
    try {
      if (await editor.submit(decision, [command])) onsaved?.();
    } catch (error) {
      if (error instanceof ApiProblem) problem = error;
      else throw error;
    }
  }

  function observedText(field: Field): string | null {
    const list = record?.observed?.[field.path];
    if (!list?.length) return null;
    return list.map((o) => `${formatValue(o.value, field.def, names)} (${o.source}, ${o.as_of})`).join('; ');
  }

  function canAdopt(field: Field): boolean {
    const first = record?.observed?.[field.path]?.[0];
    return field.def.mode === 'both' && !!first && !sameValue(first.value, record?.values[field.path]);
  }
</script>

{#snippet input(field: Field)}
  {@const id = idOf(field.path)}
  {@const writable = isWritable(field.def)}
  {@const type = inputType(field.def)}
  {@const describedBy = [`${id}-hint`, conflictOf(field) ? `${id}-conflict` : ''].filter(Boolean).join(' ')}
  {@const invalid = errors.some((e) => target(e.pointer)?.id === id)}
  {@const required = field.def.required && !record?.sketch && !sketch}
  <div class="field" data-field={field.path}>
    {#if !writable || readOnly}
      <span class="label" id="{id}-label">{fieldLabel(field, languages)}</span>
      <output {id} aria-labelledby="{id}-label" aria-describedby={describedBy}>
        {formatValue(record?.values[field.path], field.def, names) || '—'}
        {#if record?.estimates.includes(field.path)}<span class="badge tok-muted">estimate</span>{/if}
      </output>
    {:else}
      <label for={id}>
        {fieldLabel(field, languages)}&#32;{#if required}<span aria-hidden="true">*</span><span class="visually-hidden">(required)</span>{/if}
        {#if record?.estimates.includes(field.path)}<span class="badge tok-muted">estimate</span>{/if}
      </label>
      {#if type === 'select' && field.def.list && lists[wordOf(field.def.list)]}
        <select {id} bind:value={draft[field.path]} aria-describedby={describedBy} aria-invalid={invalid ? 'true' : undefined}>
          <option value="">(none)</option>
          {#each lists[wordOf(field.def.list)] as value (value)}<option {value}>{value}</option>{/each}
        </select>
      {:else if type === 'checkbox'}
        <select {id} bind:value={draft[field.path]} aria-describedby={describedBy} aria-invalid={invalid ? 'true' : undefined}>
          <option value="">(none)</option>
          <option value="true">Yes</option>
          <option value="false">No</option>
        </select>
      {:else if field.def.type === 'ref' && field.def.target}
        <RefPicker {id} bind:value={draft[field.path]} target={field.def.target} {describedBy} {invalid} {names} />
      {:else if type === 'textarea'}
        <textarea {id} rows="3" bind:value={draft[field.path]} aria-describedby={describedBy} aria-invalid={invalid ? 'true' : undefined}></textarea>
      {:else}
        <input
          {id}
          type={type === 'select' ? 'text' : type}
          bind:value={draft[field.path]}
          aria-describedby={describedBy}
          aria-invalid={invalid ? 'true' : undefined}
        />
      {/if}
    {/if}
    <span class="hint" id="{id}-hint">
      {localText(field.def.description, languages) ?? ''}
      {#if field.def.type === 'quantity'}Unit {field.def.unit}.{/if}
      {#if field.def.type === 'units'}For example 12-15 front.{/if}
      {#if field.def.type === 'ref' && writable && !readOnly}Type 2 or more letters to search the records of {wordOf(field.def.target ?? '')}, or paste a thing id.{/if}
      {#if !writable}{field.def.compute ? 'Computed.' : 'Observed.'}{/if}
    </span>
    {#if observedText(field)}
      <span class="observed">
        Observed: {observedText(field)}
        {#if canAdopt(field) && !readOnly}
          <button type="button" onclick={() => send({ op: 'record.adopt', thing: record!.id, field: field.path })}>
            Adopt the observed value&#32;<span class="visually-hidden">of {fieldLabel(field, languages)}</span>
          </button>
        {/if}
      </span>
    {/if}
    {#if conflictOf(field)}
      {@const c = conflictOf(field)!}
      <div class="conflict tok-conflict" id="{id}-conflict">
        <TokenBadge token="conflict" text={c.type} />
        <span>Ours: {formatValue(c.ours, field.def, names) || '—'}; theirs: {formatValue(c.theirs, field.def, names) || '—'}.</span>
        {#if !readOnly}
          <button type="button" onclick={() => send({ op: 'conflict.resolve', thing: record!.id, path: field.path, take: 'ours' })}>Take ours</button>
          <button type="button" onclick={() => send({ op: 'conflict.resolve', thing: record!.id, path: field.path, take: 'theirs' })}>Take theirs</button>
        {/if}
      </div>
    {/if}
  </div>
{/snippet}

<form class="form-view" onsubmit={save} novalidate aria-labelledby={heading ? `${formId}-heading` : undefined}>
  {#if heading}<h2 id="{formId}-heading">{heading}</h2>{/if}
  {#if errors.length}<ErrorSummary {errors} {target} />{/if}
  {#if problem}
    <div class="notice tok-stop" role="alert">{problem.problem.title}{problem.problem.detail ? `: ${problem.problem.detail}` : ''}</div>
  {/if}
  {#if readOnly && decision.mode === 'read-only'}
    <p class="notice tok-info">{decision.hint}</p>
  {/if}
  {#if gap}
    <p>
      {#if gap.passes}<TokenBadge token="ok" text="passes {gap.profile}" />{:else}<TokenBadge token="warning" text="gap to {gap.profile}" />{/if}
    </p>
    {#if gap.failing.length}
      <ul>
        {#each gap.failing as rule (rule.rule)}<li>{rule.message} <code>{rule.rule}</code></li>{/each}
      </ul>
    {/if}
  {/if}
  {#each sections as section (section.word)}
    <fieldset class="section">
      <legend>{section.title}</legend>
      {#each section.fields as field (field.path)}{@render input(field)}{/each}
      {#if section.folded.length}
        <details>
          <summary>Rarely filled fields ({section.folded.length})</summary>
          {#each section.folded as field (field.path)}{@render input(field)}{/each}
        </details>
      {/if}
    </fieldset>
  {/each}
  {#if !readOnly}
    <div class="row actions">
      {#if !record}
        <label class="inline"><input type="checkbox" bind:checked={sketch} /> Sketch: required fields can wait</label>
      {/if}
      <button type="submit" class="primary" disabled={busy}>{record ? 'Save' : 'Create'}</button>
      <button type="button" onclick={reset}>Reset</button>
    </div>
  {/if}
</form>

<style>
  .section {
    border: 1px solid var(--border);
    border-radius: 6px;
    margin: 0 0 1rem;
    padding: 0.5rem 1rem;
  }

  legend {
    font-weight: 700;
    padding: 0 0.25rem;
  }

  .label {
    font-weight: 600;
  }

  output {
    min-height: 1.5rem;
  }

  .observed {
    font-size: 0.875rem;
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
  }

  .conflict {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
    border: 1px solid;
    padding: 0.25rem 0.5rem;
    border-radius: 4px;
  }

  details summary {
    cursor: pointer;
    min-height: 1.5rem;
    margin-bottom: 0.5rem;
  }

  .inline {
    display: flex;
    gap: 0.375rem;
    align-items: center;
    font-weight: 400;
  }

  .actions {
    justify-content: flex-start;
  }
</style>
