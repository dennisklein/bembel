<script lang="ts">
  // Shows a problem answer: title, detail, code and call id.
  import type { ApiProblem } from '../lib/api/client';

  interface Props {
    problem: ApiProblem;
  }

  let { problem }: Props = $props();
  const p = $derived(problem.problem);
</script>

<div class="notice tok-stop" role="alert">
  <strong>{p.title}</strong>
  {#if p.detail}<span>{p.detail}</span>{/if}
  <span class="meta">
    Code <code>{p.code}</code>{#if p.call_id}, call <code>{p.call_id}</code>{/if}.
    {#if p.required_permission}The permission <code>{p.required_permission}</code> is missing.{/if}
  </span>
</div>

<style>
  .notice {
    display: flex;
    flex-direction: column;
    gap: 0.125rem;
  }

  .meta {
    font-size: 0.875rem;
  }
</style>
