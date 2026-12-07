<script lang="ts">
  // View type `card`: one record as an `article` with a heading: title
  // field, kind, state, home space, keys, finding counts, last change.
  import TokenBadge from '../components/TokenBadge.svelte';
  import { partStyle } from '../lib/actions';
  import type { Declaration, Finding, Record, Thing } from '../lib/api/ops';
  import { levelToken } from '../lib/tokens';
  import { formatValue } from '../lib/values';
  import type { PartStyle } from '../lib/viewtypes';
  import { titleField } from '../lib/words';

  interface Props {
    record: Record;
    kind?: Declaration;
    thing?: Thing | null;
    findings?: Finding[];
    lastChange?: { seq: number; time?: string; type?: string } | null;
    href?: string;
    /** The level of the heading. */
    level?: 2 | 3;
    styles?: { [part: string]: PartStyle };
  }

  let { record, kind, thing = null, findings = [], lastChange = null, href, level = 2, styles = {} }: Props = $props();

  const headingId = `card-${Math.random().toString(36).slice(2, 9)}`;
  const title = $derived.by(() => {
    const field = kind ? titleField(kind) : undefined;
    const value = field ? record.values[field.path] : undefined;
    return value !== undefined ? formatValue(value, field?.def) : record.id;
  });
  const counts = $derived(
    (['stop', 'warning', 'info'] as const)
      .map((level) => ({ level, n: findings.filter((f) => f.level === level).length }))
      .filter((c) => c.n > 0),
  );
  const keys = $derived(Object.entries(thing?.keys ?? {}));
</script>

<article class="card panel" aria-labelledby={headingId}>
  <svelte:element this={`h${level}`} id={headingId} class="title" use:partStyle={styles['card.title']}>
    {#if href}<a {href}>{title}</a>{:else}{title}{/if}
  </svelte:element>
  <dl use:partStyle={styles['card.body']}>
    <dt>Kind</dt>
    <dd>{record.kind}&#32;{#if record.sketch}<span class="badge tok-muted">sketch</span>{/if}</dd>
    {#if record.state}
      <dt>State</dt>
      <dd>{record.state}</dd>
    {/if}
    <dt>Home space</dt>
    <dd>{thing?.home_space ?? record.space}&#32;{#if !record.is_home}<span class="muted">(facet in {record.space})</span>{/if}</dd>
    {#if keys.length}
      <dt>Keys</dt>
      <dd>
        {#each keys as [name, value] (name)}<span class="key"><code>{name}:{value}</code></span>{/each}
      </dd>
    {/if}
    <dt>Findings</dt>
    <dd>
      {#if counts.length}
        <span class="badges">{#each counts as c (c.level)}<TokenBadge token={levelToken(c.level)} text={String(c.n)} />{/each}</span>
      {:else}
        None
      {/if}
    </dd>
    <dt>Last change</dt>
    <dd>
      {#if lastChange}
        seq {lastChange.seq}{#if lastChange.type}, {lastChange.type}{/if}{#if lastChange.time}, <time datetime={lastChange.time}>{lastChange.time}</time>{/if}
      {:else}
        seq {record.seq}
      {/if}
    </dd>
  </dl>
</article>

<style>
  .badges {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 0.25rem;
  }

  .title {
    margin-top: 0;
    word-break: break-word;
  }

  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.25rem 1rem;
    margin: 0;
  }

  dt {
    color: var(--fg-muted);
  }

  dd {
    margin: 0;
  }

  .key + .key {
    margin-left: 0.5rem;
  }
</style>
