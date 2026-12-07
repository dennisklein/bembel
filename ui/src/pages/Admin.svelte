<script lang="ts">
  // The admin pages: teams, spaces, grants, exports.
  import { router } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';
  import FirstAdmin from './FirstAdmin.svelte';

  title.set('Admin');
</script>

<h1 tabindex="-1">Admin</h1>
{#if session.isLandscapeAdmin && !session.spaces.some((s) => s.kind === 'native')}<FirstAdmin />{/if}
<ul class="cards list-plain">
  <li class="panel"><a href={router.href('/admin/teams')}><strong>Teams</strong></a><p class="muted">Teams and their OIDC groups.</p></li>
  <li class="panel"><a href={router.href('/admin/spaces')}><strong>Spaces</strong></a><p class="muted">Spaces, owner teams and packs.</p></li>
  <li class="panel"><a href={router.href('/admin/grants')}><strong>Grants</strong></a><p class="muted">Roles of persons, teams and services.</p></li>
  <li class="panel"><a href={router.href('/admin/exports')}><strong>Exports</strong></a><p class="muted">Export targets and their builds.</p></li>
</ul>
