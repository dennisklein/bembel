<script lang="ts">
  // The first steps of an admin in a landscape without a native space:
  // `teams.create`, `spaces.create` with packs, `grants.create`.
  import { router } from '../lib/router.svelte';
</script>

<section class="panel" aria-labelledby="first-admin">
  <h2 id="first-admin">Set up the landscape</h2>
  <p>The landscape has no native space yet. Do these three steps.</p>
  <ol class="steps">
    <li>
      <a href={router.href('/admin/teams')}>Create a team</a> for each group of people that owns records. Each team maps
      to one OIDC group.
    </li>
    <li>
      <a href={router.href('/admin/spaces')}>Create a space</a> with its owner team and its packs, for example
      <code>physical</code> or <code>network</code>.
    </li>
    <li>
      <a href={router.href('/admin/grants')}>Grant roles</a>: viewer and editor to the teams that read and change the
      space.
    </li>
  </ol>
</section>

<style>
  .steps li + li {
    margin-top: 0.5rem;
  }
</style>
