<script lang="ts">
  // A person with no readable space. See `design/screens#built-in-pages`.
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';

  title.set('No access yet');
  const me = $derived(session.me);
</script>

<h1 tabindex="-1">No access yet</h1>
{#if me}
  <p>You are signed in as <strong>{me.subject.handle}</strong>.</p>
  <p>
    Your teams:
    {#if me.teams.length}{me.teams.map((t) => t.handle).join(', ')}{:else}none{/if}.
  </p>
{/if}
<p>Ask the owner team of a space for the role viewer.</p>
{#if me?.ui?.help_url}
  <p><a href={me.ui.help_url} data-reload>Help</a></p>
{/if}
