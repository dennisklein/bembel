<script lang="ts">
  // A modal dialog. The native element traps the focus; Esc closes it.
  import type { Snippet } from 'svelte';

  interface Props {
    open: boolean;
    title: string;
    onclose?: () => void;
    children: Snippet;
    actions?: Snippet;
    /** `alertdialog` for a warning that needs an answer. */
    role?: 'dialog' | 'alertdialog';
  }

  let { open = $bindable(), title, onclose, children, actions, role = 'dialog' }: Props = $props();
  let dialog: HTMLDialogElement | undefined = $state();
  let opener: Element | null = null;
  const id = `dialog-${Math.random().toString(36).slice(2, 9)}`;

  $effect(() => {
    if (!dialog) return;
    if (open && !dialog.open) {
      opener = document.activeElement;
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  });

  function closed() {
    if (open) {
      open = false;
      onclose?.();
    }
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
  }
</script>

<dialog bind:this={dialog} aria-labelledby={id} {role} onclose={closed}>
  {#if open}
    <h2 {id}>{title}</h2>
    <div class="body">{@render children()}</div>
    {#if actions}
      <div class="actions row">{@render actions()}</div>
    {/if}
  {/if}
</dialog>

<style>
  dialog {
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg);
    color: var(--fg);
    padding: 1rem 1.25rem;
    width: min(36rem, calc(100vw - 2rem));
    max-height: calc(100vh - 2rem);
    overflow: auto;
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 0.45);
  }

  h2 {
    margin-top: 0;
  }

  .actions {
    justify-content: flex-end;
    margin-top: 1rem;
  }
</style>
