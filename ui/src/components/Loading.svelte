<script lang="ts">
  interface Props {
    what?: string;
  }

  let { what = 'data' }: Props = $props();
</script>

<p class="muted" aria-busy="true">Loading {what}…</p>
