<script lang="ts">
  // A branch with the tabs Changes, Findings, Evidence and Review. Approve
  // and Join both send the forecast hash. Operations: `branches.diff`,
  // `branches.forecast`, `commands.submit`, `branches.approve`,
  // `branches.join`. See `design/branch-and-join#review`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import Tabs from '../components/Tabs.svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { ApiProblem } from '../lib/api/client';
  import { api, type Conflict, type DiffItem, type Evidence, type Forecast, type RecordDiff, type Word, type WordDiff } from '../lib/api/ops';
  import { rememberBranch } from '../lib/current.svelte';
  import { changeSetHref, spaceHref, thingHref } from '../lib/links';
  import { live } from '../lib/live.svelte';
  import { Load } from '../lib/load.svelte';
  import { router, routeParams } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';
  import { levelToken } from '../lib/tokens';
  import { formatValue, sameValue } from '../lib/values';
  import { titleField } from '../lib/words';

  const params = routeParams();
  const space = params.space;
  const id = params.branch;
  title.set(`Branch ${id}`);

  const tabIds = ['changes', 'findings', 'evidence', 'review'];
  let tab = $state(tabIds.includes(router.url.searchParams.get('tab') ?? '') ? router.url.searchParams.get('tab')! : 'changes');

  const page = new Load(async () => {
    const [branch, spaceInfo, diff, evidence, words] = await Promise.all([
      api.branch(space, id),
      api.space(space),
      api.diff(space, id),
      api.evidence(space, id).catch(() => [] as Evidence[]),
      // The words of main give the title field of each kind.
      api.words(space, { type: 'kind' }).catch(() => [] as Word[]),
      session.loadPermissions(space),
    ]);
    title.set(`Branch ${branch.name}`);
    rememberBranch(branch);
    return { branch, space: spaceInfo, diff, evidence, kinds: words.map((w) => w.declaration) };
  });

  let forecast = $state<Forecast | null>(null);
  let forecastProblem = $state<ApiProblem | null>(null);
  let forecastLoading = $state(false);
  let accepted = $state<Set<string>>(new Set());
  let actionProblem = $state<ApiProblem | null>(null);
  let busy = $state(false);

  async function runForecast() {
    forecastLoading = true;
    forecastProblem = null;
    try {
      forecast = await api.forecast(space, id);
      accepted = new Set([...accepted].filter((k) => warnings().some((w) => keyOf(w) === k)));
    } catch (error) {
      if (error instanceof ApiProblem) forecastProblem = error;
      else throw error;
    } finally {
      forecastLoading = false;
    }
  }

  onMount(() => {
    page.run().then(() => {
      if (page.data && page.data.branch.state !== 'joined' && page.data.branch.state !== 'closed') runForecast();
    });
  });

  const keyOf = (f: { thing: string; rule: string }) => `${f.thing} ${f.rule}`;
  const warnings = () => forecast?.result.findings.new.filter((f) => f.level === 'warning') ?? [];
  const stops = $derived(forecast?.result.findings.new.filter((f) => f.level === 'stop') ?? []);
  const closedGates = $derived(forecast?.result.gates.filter((g) => !g.passes) ?? []);
  const allAccepted = $derived(warnings().every((w) => accepted.has(keyOf(w))));
  const blockers = $derived.by(() => {
    const out: string[] = [];
    if (!forecast) return ['Run the forecast first.'];
    if (forecast.result.conflicts.length) out.push(`${forecast.result.conflicts.length} open conflicts.`);
    if (stops.length) out.push(`${stops.length} new stop findings.`);
    if (closedGates.length) out.push(`${closedGates.length} closed gates.`);
    if (!allAccepted) out.push('Accept each new warning.');
    return out;
  });
  const canApprove = $derived(session.can(space, 'join.approve'));
  const isFinal = $derived(page.data?.branch.state === 'joined' || page.data?.branch.state === 'closed');
  const needsApproval = $derived(
    !!forecast && (forecast.four_eyes || page.data?.space.settings.join_policy === 'four-eyes') && page.data?.branch.state !== 'approved',
  );

  function isRecord(item: DiffItem): item is RecordDiff {
    return 'thing' in item;
  }

  function changeOf(item: RecordDiff | WordDiff): 'added' | 'removed' | 'changed' {
    if (item.base === null && item.ours !== null) return 'added';
    if (item.ours === null) return 'removed';
    return 'changed';
  }

  /** The title of a changed record, for example the name of a device. */
  function recordTitle(item: RecordDiff): string | null {
    const kind = page.data?.kinds.find((k) => k.name === item.kind);
    const field = kind ? titleField(kind) : undefined;
    const value = field ? (item.ours ?? item.theirs ?? item.base)?.[field.path] : undefined;
    return value === undefined || value === null || value === '' ? null : formatValue(value);
  }

  function changedPaths(item: RecordDiff): string[] {
    const keys = new Set([...Object.keys(item.base ?? {}), ...Object.keys(item.ours ?? {}), ...Object.keys(item.theirs ?? {})]);
    return [...keys].filter((k) => !sameValue(item.base?.[k], item.ours?.[k]) || !sameValue(item.base?.[k], item.theirs?.[k])).sort();
  }

  async function act(run: () => Promise<unknown>, success: string) {
    busy = true;
    actionProblem = null;
    try {
      await run();
      live.say(success);
      await page.run();
      if (!isFinal) await runForecast();
    } catch (error) {
      if (!(error instanceof ApiProblem)) throw error;
      actionProblem = error;
      live.say(`${error.problem.title}.`);
      if (error.code === 'join.stale') await runForecast();
    } finally {
      busy = false;
    }
  }

  let setValues = $state<{ [key: string]: string }>({});
  const conflictKey = (c: Conflict) => `${c.thing ?? c.word} ${c.path}`;

  function resolve(c: Conflict, take: 'ours' | 'theirs' | 'value') {
    let value: unknown;
    if (take === 'value') {
      const text = setValues[conflictKey(c)] ?? '';
      try {
        value = JSON.parse(text);
      } catch {
        value = text;
      }
      if (text.trim() === '') {
        live.say('Enter a value first.');
        return;
      }
    }
    const command = {
      op: 'conflict.resolve' as const,
      path: c.path ?? '',
      take,
      ...(c.thing ? { thing: c.thing } : { word: c.word }),
      ...(take === 'value' ? { value } : {}),
    };
    act(() => api.submit(space, id, [command]), `Resolved the conflict at ${c.path}.`);
  }

  function approve() {
    if (!forecast) return;
    const accept = warnings()
      .filter((w) => accepted.has(keyOf(w)))
      .map((w) => ({ thing: w.thing, rule: w.rule }));
    act(() => api.approve(space, id, { forecast_hash: forecast!.hash, accept }), 'Approved the branch.');
  }

  function join() {
    if (!forecast) return;
    act(async () => {
      const result = await api.join(space, id, forecast!.hash);
      live.say(`Joined: events ${result.first_seq} to ${result.last_seq}.`);
    }, 'Joined the branch into main.');
  }

  let rejectReason = $state('');
  function reject() {
    if (!rejectReason.trim()) {
      live.say('Enter a reason first.');
      return;
    }
    act(() => api.reject(space, id, rejectReason.trim()), 'Sent the branch back to its author.');
  }

  let evTitle = $state('');
  let evMedia = $state<Evidence['media']>('text/plain');
  let evBody = $state('');
  async function addEvidence(event: SubmitEvent) {
    event.preventDefault();
    if (!evTitle.trim() || !evBody.trim()) {
      live.say('Enter a title and a body.');
      return;
    }
    await act(() => api.addEvidence(space, id, { title: evTitle.trim(), media: evMedia, body: evBody }), 'Added the evidence.');
    if (!actionProblem) {
      evTitle = '';
      evBody = '';
    }
  }
</script>

<h1 tabindex="-1">{page.data ? `Branch ${page.data.branch.name}` : `Branch ${id}`}</h1>
{#if page.loading && !page.data}
  <Loading what="the branch" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {@const b = page.data.branch}
  <p class="row">
    <span>In <a href={spaceHref(space)}>{space}</a></span>
    <span class="badge tok-muted">{b.state}</span>
    <span class="muted">{b.visibility === 'private' ? 'private' : 'all readers of the space see it'}</span>
    {#if b.change_set}<a href={changeSetHref(b.change_set)}>Change set</a>{/if}
    {#if !isFinal}<a href={router.href(`/spaces/${space}`, { context: `branch:${b.id}` })}>Work in this branch</a>{/if}
  </p>
  {#if actionProblem}<ProblemNotice problem={actionProblem} />{/if}

  <Tabs
    label="Branch {b.name}"
    tabs={[
      { id: 'changes', label: `Changes (${page.data.diff.length})` },
      { id: 'findings', label: 'Findings' },
      { id: 'evidence', label: `Evidence (${page.data.evidence.length})` },
      { id: 'review', label: 'Review' },
    ]}
    bind:selected={tab}
  >
    {#snippet panel(which)}
      {#if which === 'changes'}
        {#each page.data!.diff as item, i (i)}
          {#if isRecord(item)}
            {@const change = changeOf(item)}
            {@const name = recordTitle(item)}
            <section class="change" aria-labelledby="change-{i}">
              <h2 id="change-{i}">
                <TokenBadge token={change} />
                <a href={thingHref(item.thing)}>{name ?? `…${item.thing.slice(-6)}`}</a>
                <span class="muted kind">{item.kind}{name ? ` …${item.thing.slice(-6)}` : ''}</span>
              </h2>
              <table>
                <caption class="visually-hidden">Field changes of {item.thing}</caption>
                <thead><tr><th scope="col">Field</th><th scope="col">Base</th><th scope="col">Ours</th><th scope="col">Theirs (main now)</th></tr></thead>
                <tbody>
                  {#each changedPaths(item) as path (path)}
                    <tr>
                      <th scope="row"><code>{path}</code></th>
                      <td>{formatValue(item.base?.[path]) || '—'}</td>
                      <td class:ours={!sameValue(item.base?.[path], item.ours?.[path])}>{formatValue(item.ours?.[path]) || '—'}</td>
                      <td>{formatValue(item.theirs?.[path]) || '—'}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </section>
          {:else}
            <section class="change" aria-labelledby="change-{i}">
              <h2 id="change-{i}"><TokenBadge token={changeOf(item)} /> Word <code>{item.name}</code></h2>
            </section>
          {/if}
        {:else}
          <p class="muted">The branch changes nothing yet.</p>
        {/each}
      {:else if which === 'findings'}
        {#if forecastLoading}
          <Loading what="the forecast" />
        {:else if forecastProblem}
          <ProblemNotice problem={forecastProblem} />
        {:else if forecast}
          <h2>New findings</h2>
          {#if forecast.result.findings.new.length}
            <ul class="list-plain">
              {#each forecast.result.findings.new as f (keyOf(f))}
                <li><TokenBadge token={levelToken(f.level)} /> {f.message} <a href={thingHref(f.thing)}>record</a> <code class="muted">{f.rule}</code></li>
              {/each}
            </ul>
          {:else}
            <p class="muted">No new findings.</p>
          {/if}
          <h2>Cleared findings</h2>
          {#if forecast.result.findings.cleared.length}
            <ul>
              {#each forecast.result.findings.cleared as f (keyOf(f))}<li><code>{f.rule}</code> on <a href={thingHref(f.thing)}>{f.thing}</a></li>{/each}
            </ul>
          {:else}
            <p class="muted">None.</p>
          {/if}
        {:else}
          <p class="muted">The branch is {b.state}; it has no forecast.</p>
        {/if}
      {:else if which === 'evidence'}
        {#each page.data!.evidence as e (e.id)}
          <article class="evidence panel" aria-labelledby="ev-{e.id}">
            <h2 id="ev-{e.id}">{e.title}</h2>
            <p class="muted">{e.media}, <time datetime={e.at}>{e.at}</time></p>
            {#if e.media === 'text/uri-list'}
              <ul>
                {#each e.body.split(/\r?\n/).filter((l) => l && !l.startsWith('#')) as uri (uri)}
                  <li><a href={uri} rel="noopener noreferrer" data-reload>{uri}</a></li>
                {/each}
              </ul>
            {:else}
              <pre>{e.body}</pre>
            {/if}
          </article>
        {:else}
          <p class="muted">No evidence yet.</p>
        {/each}
        {#if !isFinal}
          <form class="panel" onsubmit={addEvidence} aria-labelledby="ev-add">
            <h2 id="ev-add">Add evidence</h2>
            <div class="field"><label for="ev-title">Title</label><input id="ev-title" bind:value={evTitle} /></div>
            <div class="field">
              <label for="ev-media">Type</label>
              <select id="ev-media" bind:value={evMedia}>
                <option value="text/plain">Text</option>
                <option value="application/json">JSON</option>
                <option value="text/uri-list">Links, one per line</option>
              </select>
            </div>
            <div class="field"><label for="ev-body">Body</label><textarea id="ev-body" rows="4" bind:value={evBody}></textarea></div>
            <button type="submit" disabled={busy}>Add</button>
          </form>
        {/if}
      {:else}
        {#if isFinal}
          <p>The branch is {b.state}.&#32;{#if b.joined_seq}It joined at seq {b.joined_seq}.{/if}</p>
        {:else if forecastLoading && !forecast}
          <Loading what="the forecast" />
        {:else if forecastProblem}
          <ProblemNotice problem={forecastProblem} />
          <button type="button" onclick={runForecast}>Run the forecast again</button>
        {:else if forecast}
          {@const f = forecast}
          <section aria-labelledby="rv-counts">
            <h2 id="rv-counts">Forecast</h2>
            <p>
              {f.counts.created} created, {f.counts.changed} changed, {f.counts.retired} retired, {f.counts.deleted} deleted.
              <span class="muted">Hash <code>{f.hash.slice(0, 12)}</code></span>
              <button type="button" onclick={runForecast} disabled={forecastLoading}>Run again</button>
            </p>
            {#if f.four_eyes}<p class="notice tok-info">The four-eyes rule applies: a person who did not take part approves.</p>{/if}
          </section>

          <section aria-labelledby="rv-conflicts">
            <h2 id="rv-conflicts">Conflicts ({f.result.conflicts.length})</h2>
            {#each f.result.conflicts as c (conflictKey(c))}
              <div class="conflict panel tok-conflict">
                <p>
                  <TokenBadge token="conflict" text={c.type} />
                  {#if c.thing}<a href={thingHref(c.thing)}>{c.thing.slice(-6)}</a>{:else}<code>{c.word}</code>{/if}
                  <code>{c.path}</code>
                </p>
                <p>Base: {formatValue(c.base) || '—'}; ours: {formatValue(c.ours) || '—'}; theirs: {formatValue(c.theirs) || '—'}.</p>
                {#if c.detail}<p>{c.detail}</p>{/if}
                <div class="row">
                  <button type="button" onclick={() => resolve(c, 'ours')} disabled={busy}>Take ours</button>
                  <button type="button" onclick={() => resolve(c, 'theirs')} disabled={busy}>Take theirs</button>
                  <label for="cv-{conflictKey(c)}" class="visually-hidden">Value for {c.path}</label>
                  <input id="cv-{conflictKey(c)}" bind:value={setValues[conflictKey(c)]} placeholder="Value" />
                  <button type="button" onclick={() => resolve(c, 'value')} disabled={busy}>Set value</button>
                </div>
              </div>
            {:else}
              <p class="muted">No conflicts.</p>
            {/each}
          </section>

          <section aria-labelledby="rv-findings">
            <h2 id="rv-findings">New findings</h2>
            {#if stops.length}
              <ul class="list-plain">
                {#each stops as s (keyOf(s))}<li><TokenBadge token="stop" /> {s.message} <code class="muted">{s.rule}</code></li>{/each}
              </ul>
            {/if}
            {#if warnings().length}
              <fieldset>
                <legend>New warnings: accept each one</legend>
                {#each warnings() as w (keyOf(w))}
                  <label class="check">
                    <input
                      type="checkbox"
                      checked={accepted.has(keyOf(w))}
                      onchange={(e) => {
                        const next = new Set(accepted);
                        if ((e.currentTarget as HTMLInputElement).checked) next.add(keyOf(w));
                        else next.delete(keyOf(w));
                        accepted = next;
                      }}
                    />
                    <TokenBadge token="warning" /> {w.message} <code class="muted">{w.rule}</code>
                  </label>
                {/each}
              </fieldset>
            {/if}
            {#if !stops.length && !warnings().length}<p class="muted">No new stop findings or warnings.</p>{/if}
          </section>

          <section aria-labelledby="rv-gates">
            <h2 id="rv-gates">Gates</h2>
            {#each f.result.gates as g, i (i)}
              <p>
                {#if g.passes}<TokenBadge token="ok" text="{g.gtype} {g.profile ?? ''}" />{:else}<TokenBadge token="stop" text="{g.gtype} {g.profile ?? ''}" />{/if}
              </p>
              {#if g.failing?.length}
                <ul>
                  {#each g.failing as fail (fail.thing)}
                    <li><a href={thingHref(fail.thing)}>{fail.thing.slice(-6)}</a>: missing {fail.gap.missing.join(', ') || 'nothing'}</li>
                  {/each}
                </ul>
              {/if}
            {:else}
              <p class="muted">No gates.</p>
            {/each}
          </section>

          <section aria-labelledby="rv-evidence">
            <h2 id="rv-evidence">Evidence</h2>
            {#if page.data!.evidence.length}
              <ul>{#each page.data!.evidence as e (e.id)}<li>{e.title}</li>{/each}</ul>
            {:else}
              <p class="muted">No evidence.</p>
            {/if}
          </section>

          <section aria-labelledby="rv-decide">
            <h2 id="rv-decide">Decide</h2>
            {#if blockers.length}
              <ul class="blockers">{#each blockers as text (text)}<li>{text}</li>{/each}</ul>
            {/if}
            {#if canApprove}
              <div class="row">
                <button type="button" onclick={approve} disabled={busy || blockers.length > 0}>Approve</button>
                <button type="button" class="primary" onclick={join} disabled={busy || blockers.length > 0 || needsApproval}>Join</button>
                {#if needsApproval}<span class="muted">Join needs an approval first.</span>{/if}
              </div>
              {#if b.state === 'review'}
                <div class="row reject">
                  <label for="reject-reason">Reason</label>
                  <input id="reject-reason" bind:value={rejectReason} />
                  <button type="button" onclick={reject} disabled={busy}>Reject</button>
                </div>
              {/if}
            {:else}
              <p class="muted">Only a person with the permission join.approve in {space} approves and joins.</p>
            {/if}
            {#if b.state === 'open'}
              <button type="button" onclick={() => act(() => api.requestReview(space, id), 'Asked for a review.')} disabled={busy}>Ask for a review</button>
            {/if}
          </section>
        {/if}
      {/if}
    {/snippet}
  </Tabs>
{/if}

<style>
  .kind {
    font-size: 0.875rem;
    font-weight: 400;
  }

  .change {
    margin-bottom: 1rem;
  }

  .ours {
    font-weight: 700;
  }

  .conflict {
    margin-bottom: 0.75rem;
    border: 1px solid;
  }

  .conflict p {
    margin: 0.25rem 0;
  }

  fieldset {
    border: 1px solid var(--border);
    border-radius: 4px;
  }

  .check {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    font-weight: 400;
    min-height: 2rem;
  }

  .blockers {
    color: var(--fg);
  }

  .reject {
    margin-top: 0.75rem;
  }

  .evidence {
    margin-bottom: 0.75rem;
  }
</style>
