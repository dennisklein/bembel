<script lang="ts">
  // The context bar: it always shows the context of the page, with a Switch
  // control. With `as_of`, all edit controls are off.
  // See `design/screens#context`.
  import {
    contextLabel,
    isTime,
    MAIN,
    type BranchInfo,
    type ChangeSetInfo,
    type ContextInfo,
    type ReadAt,
  } from '../lib/context';
  import Dialog from './Dialog.svelte';
  import TokenBadge from './TokenBadge.svelte';

  interface Props {
    info: ContextInfo;
    notice?: string | null;
    ondismiss?: () => void;
    /** Reads the branches and change sets that the Switch dialog offers. */
    options: () => Promise<{ branches: BranchInfo[]; changeSets: ChangeSetInfo[] }>;
    onswitch: (readAt: ReadAt) => void;
  }

  let { info, notice = null, ondismiss, options, onswitch }: Props = $props();

  let open = $state(false);
  let choice = $state('main');
  let asOf = $state('');
  let error = $state<string | null>(null);
  let offered = $state<{ branches: BranchInfo[]; changeSets: ChangeSetInfo[] } | null>(null);
  let failed = $state(false);

  const ctx = $derived(info.readAt.context);
  const kindText = $derived(ctx.kind === 'main' ? 'Main' : ctx.kind === 'branch' ? 'Branch' : 'Change set');
  const name = $derived(
    ctx.kind === 'branch'
      ? (info.branch?.name ?? ctx.id)
      : ctx.kind === 'changeset'
        ? (info.changeSet?.title ?? ctx.id)
        : '',
  );
  const ctxState = $derived(ctx.kind === 'branch' ? info.branch?.state : ctx.kind === 'changeset' ? info.changeSet?.state : undefined);

  async function openSwitch() {
    choice = ctx.kind === 'main' ? 'main' : `${ctx.kind}:${ctx.id}`;
    asOf = info.readAt.asOf ? info.readAt.asOf.replace(/Z$/, '').slice(0, 16) : '';
    error = null;
    failed = false;
    open = true;
    try {
      offered = await options();
    } catch {
      failed = true;
      offered = { branches: [], changeSets: [] };
    }
  }

  function apply(event: SubmitEvent) {
    event.preventDefault();
    let readAt: ReadAt = { context: MAIN, asOf: null };
    if (choice.startsWith('branch:')) readAt = { context: { kind: 'branch', id: choice.slice(7) }, asOf: null };
    else if (choice.startsWith('changeset:')) readAt = { context: { kind: 'changeset', id: choice.slice(10) }, asOf: null };
    if (asOf.trim()) {
      if (readAt.context.kind !== 'main') {
        error = 'As of works on main only.';
        return;
      }
      const text = `${asOf.length === 16 ? `${asOf}:00` : asOf}Z`;
      if (!isTime(text)) {
        error = 'Enter a date and a time in UTC.';
        return;
      }
      readAt = { ...readAt, asOf: new Date(text).toISOString().replace('.000Z', 'Z') };
    }
    open = false;
    onswitch(readAt);
  }
</script>

<section class="context-bar no-print" aria-label="Context">
  <div class="current">
    <span class="label">Context:</span>
    <strong data-testid="context-kind">{kindText}</strong>
    {#if name}<span class="name">{name}</span>{/if}
    {#if ctxState}<span class="badge tok-muted">{ctxState}</span>{/if}
    {#if info.readAt.asOf}
      <span>as of <time datetime={info.readAt.asOf}>{info.readAt.asOf}</time></span>
      <TokenBadge token="info" text="read only" />
    {/if}
  </div>
  <button type="button" onclick={openSwitch} aria-haspopup="dialog">
    Switch&#32;<span class="visually-hidden">context, now {contextLabel(info)}</span>
  </button>
</section>
{#if notice}
  <div class="notice tok-info context-notice" role="status">
    <span>{notice}</span>
    {#if ondismiss}<button type="button" class="link" onclick={ondismiss}>Dismiss</button>{/if}
  </div>
{/if}

<Dialog bind:open title="Switch the context">
  <form id="context-switch" onsubmit={apply}>
    <fieldset>
      <legend>Read and edit in</legend>
      <label class="option"><input type="radio" name="ctx" value="main" bind:group={choice} /> Main</label>
      {#if !offered}
        <p class="muted" aria-busy="true">Loading branches and change sets…</p>
      {:else}
        {#if failed}<p class="muted">The branches and change sets cannot be read.</p>{/if}
        {#if offered.branches.length}
          <h3>Branches</h3>
          {#each offered.branches as b (b.id)}
            <label class="option">
              <input type="radio" name="ctx" value="branch:{b.id}" bind:group={choice} />
              {b.name} <span class="muted">in {b.space}, {b.state}</span>
            </label>
          {/each}
        {/if}
        {#if offered.changeSets.length}
          <h3>Change sets</h3>
          {#each offered.changeSets as cs (cs.id)}
            <label class="option">
              <input type="radio" name="ctx" value="changeset:{cs.id}" bind:group={choice} />
              {cs.title} <span class="muted">{cs.state}</span>
            </label>
          {/each}
        {/if}
      {/if}
    </fieldset>
    <div class="field">
      <label for="context-as-of">As of (UTC, main only)</label>
      <input
        id="context-as-of"
        type="datetime-local"
        bind:value={asOf}
        aria-describedby="context-as-of-hint{error ? ' context-as-of-error' : ''}"
        aria-invalid={error ? 'true' : undefined}
      />
      <span class="hint" id="context-as-of-hint">Empty: now. With a time, all edit controls are off.</span>
      {#if error}<span class="error" id="context-as-of-error">{error}</span>{/if}
    </div>
  </form>
  {#snippet actions()}
    <button type="button" onclick={() => (open = false)}>Cancel</button>
    <button type="submit" form="context-switch" class="primary">Switch</button>
  {/snippet}
</Dialog>

<style>
  .context-bar {
    position: sticky;
    top: 3rem;
    z-index: 9;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    padding: 0.25rem 1rem;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }

  /* The header can take two lines on a narrow screen: it does not stay. */
  @media (max-width: 639.98px) {
    .context-bar {
      top: 0;
    }
  }

  .current {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
  }

  .label {
    color: var(--fg-muted);
  }

  .context-notice {
    display: flex;
    gap: 1rem;
    justify-content: space-between;
    margin: 0;
  }

  fieldset {
    border: none;
    padding: 0;
    margin: 0 0 0.75rem;
  }

  legend {
    font-weight: 600;
  }

  .option {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    font-weight: 400;
    min-height: 1.75rem;
  }
</style>
