<script lang="ts">
  // The one polite live region, and the alert region for new stop findings.
  import { live } from '../lib/live.svelte';
</script>

<div class="visually-hidden" aria-live="polite" role="status" data-testid="live">{live.polite}</div>
<div class="visually-hidden" role="alert" data-testid="alert">{live.alert}</div>
