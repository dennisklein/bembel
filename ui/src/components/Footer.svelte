<script lang="ts">
  import { session } from '../lib/session.svelte';

  const ui = $derived(session.me?.ui);
</script>

<footer class="no-print">
  <ul class="list-plain row">
    {#if ui?.accessibility_statement_url}
      <li><a href={ui.accessibility_statement_url} data-reload>Accessibility statement</a></li>
    {/if}
    {#if ui?.feedback_url}<li><a href={ui.feedback_url} data-reload>Feedback</a></li>{/if}
    {#if ui?.help_url}<li><a href={ui.help_url} data-reload>Help</a></li>{/if}
    <li><a href="/v1/openapi.json" data-reload>API</a></li>
  </ul>
</footer>

<style>
  footer {
    margin-top: 2rem;
    padding: 1rem;
    border-top: 1px solid var(--border);
    font-size: 0.875rem;
  }

  ul {
    gap: 1rem;
  }
</style>
