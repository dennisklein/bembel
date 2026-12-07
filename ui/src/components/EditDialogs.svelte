<script lang="ts">
  // The dialogs of the edit flow: "Open a branch in <space>", "Open a change
  // set" and "Add the space to the change set".
  import { ApiProblem } from '../lib/api/client';
  import { api } from '../lib/api/ops';
  import { editFlow } from '../lib/edit.svelte';
  import Dialog from './Dialog.svelte';
  import ProblemNotice from './ProblemNotice.svelte';

  const BRANCH_NAME = /^[a-z0-9][a-z0-9._/-]{0,63}$/;

  let open = $state(false);
  let name = $state('');
  let visibility = $state<'space' | 'private'>('space');
  let title = $state('');
  let error = $state<string | null>(null);
  let problem = $state<ApiProblem | null>(null);
  let busy = $state(false);

  const request = $derived(editFlow.request);

  function stamp(): string {
    const d = new Date();
    const pad = (n: number) => String(n).padStart(2, '0');
    return `${d.getUTCFullYear()}${pad(d.getUTCMonth() + 1)}${pad(d.getUTCDate())}-${pad(d.getUTCHours())}${pad(d.getUTCMinutes())}`;
  }

  $effect(() => {
    if (request) {
      name = `edit-${stamp()}`;
      visibility = 'space';
      title = '';
      error = null;
      problem = null;
      busy = false;
      open = true;
    } else {
      open = false;
    }
  });

  const heading = $derived(
    !request
      ? ''
      : request.kind === 'open-branch'
        ? `Open a branch in ${request.space}`
        : request.kind === 'open-change-set'
          ? 'Open a change set'
          : `Add ${request.space} to the change set`,
  );

  async function confirm(event: SubmitEvent) {
    event.preventDefault();
    if (!request || busy) return;
    error = null;
    problem = null;
    busy = true;
    try {
      if (request.kind === 'open-branch') {
        if (!BRANCH_NAME.test(name)) {
          error = 'Use lower-case letters, digits and . _ / - ; start with a letter or a digit.';
          return;
        }
        const branch = await api.createBranch(request.space, { name, visibility });
        editFlow.answer({ branch: branch.id, context: `branch:${branch.id}` });
      } else if (request.kind === 'open-change-set') {
        if (!title.trim()) {
          error = 'Enter a title.';
          return;
        }
        const set = await api.createChangeSet({
          title: title.trim(),
          spaces: request.branch ? undefined : [request.space],
          branches: request.branch ? [request.branch] : undefined,
        });
        const branch = set.branches.find((b) => b.space === request.space);
        editFlow.answer({ branch: branch?.id ?? '', context: `changeset:${set.id}` });
      } else {
        const branch = await api.addSpace(request.changeSet, request.space);
        editFlow.answer({ branch: branch.id, context: `changeset:${request.changeSet}` });
      }
    } catch (e) {
      if (e instanceof ApiProblem) problem = e;
      else throw e;
    } finally {
      busy = false;
    }
  }

  function cancel() {
    editFlow.answer(null);
  }
</script>

<Dialog bind:open title={heading} onclose={cancel} role={request?.kind === 'add-space' ? 'alertdialog' : 'dialog'}>
  {#if request}
    <form id="edit-flow-form" onsubmit={confirm} novalidate>
      {#if problem}<ProblemNotice {problem} />{/if}
      {#if request.kind === 'open-branch'}
        <p>Main takes no direct edits. A branch holds your change until an owner of {request.space} joins it.</p>
        <div class="field">
          <label for="edit-branch-name">Branch name</label>
          <input
            id="edit-branch-name"
            bind:value={name}
            required
            aria-invalid={error ? 'true' : undefined}
            aria-describedby="edit-branch-name-hint{error ? ' edit-branch-name-error' : ''}"
          />
          <span class="hint" id="edit-branch-name-hint">For example rack-b01-refresh.</span>
          {#if error}<span class="error" id="edit-branch-name-error">{error}</span>{/if}
        </div>
        <div class="field">
          <label for="edit-branch-visibility">Who sees the branch</label>
          <select id="edit-branch-visibility" bind:value={visibility}>
            <option value="space">All readers of the space</option>
            <option value="private">Only me, until I ask for a review</option>
          </select>
        </div>
      {:else if request.kind === 'open-change-set'}
        <p>
          {#if request.branch}
            A change set holds one branch in each space. Your branch joins the set; then you can edit fields of
            {request.space}.
          {:else}
            This page shows fields of more than one space. A change set holds one branch in each space.
          {/if}
        </p>
        <div class="field">
          <label for="edit-set-title">Title</label>
          <input
            id="edit-set-title"
            bind:value={title}
            required
            aria-invalid={error ? 'true' : undefined}
            aria-describedby={error ? 'edit-set-title-error' : undefined}
          />
          {#if error}<span class="error" id="edit-set-title-error">{error}</span>{/if}
        </div>
      {:else}
        <p>The change set {request.title} has no branch in {request.space}. Bembel opens one and adds it to the set.</p>
      {/if}
    </form>
  {/if}
  {#snippet actions()}
    <button type="button" onclick={cancel}>Cancel</button>
    <button type="submit" form="edit-flow-form" class="primary" disabled={busy}>
      {request?.kind === 'open-branch'
        ? 'Open the branch'
        : request?.kind === 'open-change-set'
          ? 'Open the change set'
          : 'Add the space'}
    </button>
  {/snippet}
</Dialog>
