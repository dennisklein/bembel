<script lang="ts">
  // An error summary. Each `errors[]` pointer links to its field.
  import { autofocus } from '../lib/actions';

  interface Props {
    errors: { pointer: string; message: string }[];
    /** The id and the label of the input for a pointer, if the form has it. */
    target: (pointer: string) => { id: string; label: string } | null;
    title?: string;
  }

  let { errors, target, title = 'There is a problem' }: Props = $props();

  function go(event: MouseEvent, id: string) {
    event.preventDefault();
    document.getElementById(id)?.focus();
  }
</script>

<div class="summary tok-stop" tabindex="-1" use:autofocus aria-labelledby="error-summary-title">
  <h2 id="error-summary-title">{title}</h2>
  <ul>
    {#each errors as error, i (i)}
      {@const field = target(error.pointer)}
      <li>
        {#if field}
          <a href="#{field.id}" onclick={(e) => go(e, field.id)}>{field.label}: {error.message}</a>
        {:else}
          {error.message} <code>{error.pointer}</code>
        {/if}
      </li>
    {/each}
  </ul>
</div>

<style>
  .summary {
    border: 2px solid;
    border-radius: 4px;
    padding: 0.5rem 1rem;
    margin-bottom: 1rem;
  }

  h2 {
    margin-top: 0;
    font-size: 1.125rem;
  }

  a {
    color: inherit;
    font-weight: 600;
  }
</style>
