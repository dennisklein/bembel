<script lang="ts">
  import { router } from '../lib/router.svelte';
  import { title } from '../lib/title.svelte';

  title.set('Page not found');
</script>

<h1 tabindex="-1">Page not found</h1>
<p>No page has the path <code>{router.url.pathname}</code>.</p>
<p><a href={router.href('/')}>Go to the desk</a></p>
