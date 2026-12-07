<script lang="ts">
  // The person: handle, teams, grants, tokens, agents. Operations:
  // `me.get`, `tokens.list`, `agents.list`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import { api, type Agent, type Token } from '../lib/api/ops';
  import { Load } from '../lib/load.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';

  title.set('Me');

  const page = new Load(async () => {
    const [me, tokens, agents] = await Promise.all([
      api.me(),
      api.tokens().catch(() => [] as Token[]),
      api.agents().catch(() => [] as Agent[]),
    ]);
    return { me, tokens, agents };
  });

  onMount(() => {
    page.run();
  });
</script>

<h1 tabindex="-1">Me</h1>
{#if page.loading}
  <Loading what="your account" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {@const me = page.data.me}
  <dl class="facts">
    <dt>Handle</dt><dd>{me.handle}</dd>
    <dt>Subject</dt><dd><code>{me.subject}</code></dd>
    <dt>Teams</dt><dd>{me.teams.map((t) => t.handle).join(', ') || 'none'}</dd>
    {#if me.session}<dt>Session ends</dt><dd><time datetime={me.session.expires_at}>{me.session.expires_at}</time></dd>{/if}
  </dl>

  <section aria-labelledby="me-grants">
    <h2 id="me-grants">Grants</h2>
    {#if me.grants.length}
      <table>
        <thead><tr><th scope="col">Role</th><th scope="col">Space</th><th scope="col">Through</th><th scope="col">Expires</th></tr></thead>
        <tbody>
          {#each me.grants as g (g.id)}
            <tr><th scope="row">{g.role}</th><td>{g.space ?? 'landscape'}</td><td>{g.subject_handle ?? g.subject}</td><td>{g.expires_at ?? '—'}</td></tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="muted">No grants.</p>
    {/if}
  </section>

  <section aria-labelledby="me-tokens">
    <h2 id="me-tokens">Tokens</h2>
    {#if page.data.tokens.length}
      <table>
        <thead><tr><th scope="col">Name</th><th scope="col">Kind</th><th scope="col">Scopes</th><th scope="col">Expires</th><th scope="col">Last use</th><th scope="col">State</th></tr></thead>
        <tbody>
          {#each page.data.tokens as t (t.id)}
            <tr>
              <th scope="row">{t.name ?? t.id}</th>
              <td>{t.kind}</td>
              <td>{t.scopes.join(', ')}</td>
              <td>{t.expires_at.slice(0, 10)}</td>
              <td>{t.last_used_at?.slice(0, 10) ?? '—'}</td>
              <td>{t.revoked_at ? 'revoked' : 'valid'}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="muted">No tokens. The CLI command <code>bembel login</code> needs none.</p>
    {/if}
  </section>

  <section aria-labelledby="me-agents">
    <h2 id="me-agents">Agents</h2>
    {#if page.data.agents.length}
      <ul>
        {#each page.data.agents as a (a.id)}
          <li><strong>{a.name}</strong> {a.description} {#if a.disabled}<span class="badge tok-muted">disabled</span>{/if}</li>
        {/each}
      </ul>
    {:else}
      <p class="muted">No agents act for you.</p>
    {/if}
  </section>

  <form method="post" action="/auth/logout">
    <input type="hidden" name="csrf" value={session.me?.csrf ?? ''} />
    <button type="submit">Sign out</button>
  </form>
{/if}

<style>
  .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.25rem 1rem;
  }

  dt {
    color: var(--fg-muted);
  }

  dd {
    margin: 0;
  }
</style>
