<script lang="ts">
  // Warns 2 minutes before the idle session ends.
  import { loginHref, session } from '../lib/session.svelte';
  import { router } from '../lib/router.svelte';
  import Dialog from './Dialog.svelte';

  // The dialog opens again each time the state of the session changes.
  let open = $derived(session.idle !== 'ok');

  async function stay() {
    try {
      await session.stay();
    } catch {
      session.idle = 'ended';
    }
  }

  const login = $derived(loginHref(router.url.pathname + router.url.search));
</script>

<Dialog bind:open role="alertdialog" title={session.idle === 'ended' ? 'Your session ended' : 'Your session ends soon'}>
  {#if session.idle === 'ended'}
    <p>Sign in again to go on. Changes that you did not save are lost.</p>
  {:else}
    <p>Your session ends in 2 minutes without activity. Stay signed in to keep it.</p>
  {/if}
  {#snippet actions()}
    {#if session.idle === 'ended'}
      <a class="button primary" href={login} data-reload>Sign in</a>
    {:else}
      <button type="button" class="primary" onclick={stay}>Stay signed in</button>
    {/if}
  {/snippet}
</Dialog>
