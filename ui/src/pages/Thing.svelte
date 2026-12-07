<script lang="ts">
  // A thing: home record, facets, observed values, history, backlinks,
  // profile gap. Operations: `things.get`, `records.get`,
  // `observations.list`, `records.history`, `records.backlinks`,
  // `records.profile-gap`. Names: `branches.list`, `agents.list`,
  // `records.query`.
  import { onMount } from 'svelte';
  import Loading from '../components/Loading.svelte';
  import ProblemNotice from '../components/ProblemNotice.svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { api, type Agent, type Branch, type Hold, type ProfileGap, type Record, type WordUse } from '../lib/api/ops';
  import { compareIn, NO_COMPARE, removedRecords, type Compare } from '../lib/compare';
  import { readParams } from '../lib/context';
  import { contextBranches, current } from '../lib/current.svelte';
  import { editor } from '../lib/edit.svelte';
  import { branchHref, spaceHref, thingHref } from '../lib/links';
  import { Load, orElse } from '../lib/load.svelte';
  import { router, routeParams } from '../lib/router.svelte';
  import { session } from '../lib/session.svelte';
  import { title } from '../lib/title.svelte';
  import { RACK_PLACE_FIELDS } from '../lib/marks';
  import { backlinkNames, namesOf, spaceOfId, subjectNames, type NameTarget } from '../lib/refnames';
  import { WordCache } from '../lib/wordcache';
  import { RACK_DEVICE_FIELDS } from '../lib/viewtypes';
  import { formatValue } from '../lib/values';
  import { aspectsOf, fieldDefs, listValues, titleField, wordOf } from '../lib/words';
  import CardView from '../views/CardView.svelte';
  import FormView from '../views/FormView.svelte';
  import GraphView from '../views/GraphView.svelte';
  import RackView from '../views/RackView.svelte';

  const params = routeParams();
  const ulid = params.ulid;
  title.set(`Thing ${ulid}`);

  const page = new Load(async () => {
    const readAt = router.readAt.readAt;
    const read = readParams(readAt);
    const thing = await api.thing(ulid);
    const home = thing.home_space;
    await session.loadPermissions(home);
    // The facets: the spaces of `things.get`, and the spaces where the
    // context has a branch, because a branch can add a facet.
    const readable = new Set(session.spaces.map((s) => s.name));
    const onMain = (thing.spaces ?? []).filter((s) => s !== home);
    const branches = await contextBranches(readAt).catch(() => []);
    const onBranch = branches.map((b) => b.space).filter((s) => s !== home && !onMain.includes(s));
    const facetSpaces = [...new Set([...onMain, ...onBranch])].filter((s) => readable.has(s));
    const [record, words, findings, history, backlinks, observations] = await Promise.all([
      api.record(home, thing.id, read),
      api.words(home, { context: read.context }),
      api.findings(home, { thing: thing.id }).then((p) => p.items).catch(() => []),
      api.history(home, thing.id).then((p) => p.items).catch(() => []),
      api.backlinks(home, thing.id).then((p) => p.items).catch(() => []),
      api.observations(home, thing.id).catch(() => null),
    ]);
    const decls = words.map((w) => w.declaration);
    const kind = decls.find((d) => d.name === thing.kind && d.word === 'kind');
    const aspects = aspectsOf(thing.kind, decls);
    const profiles = decls.filter((d) => d.word === 'profile' && (d.applies_to ?? []).some((a) => wordOf(a) === thing.kind));
    // The names of the refs, backlinks, branches and actors: one read each, not one per row.
    const cache = new WordCache(read.context, () => session.spaces.map((s) => s.name));
    const wordsOf = async (space: string) => (space === home ? decls : (await cache.words(space)).map((w) => w.declaration));
    const refs = [...(kind ? [kind] : []), ...aspects].flatMap((decl) =>
      Object.entries(fieldDefs(decl)).flatMap(([name, def]): NameTarget[] => {
        const id = record.values[`${decl.name}.${name}`];
        const space = typeof id === 'string' ? spaceOfId(id) : null;
        return def.type === 'ref' && def.target && typeof id === 'string' && space ? [{ space, kind: wordOf(def.target), id }] : [];
      }),
    );
    const [gaps, uses, facets, refNamesOf, linkNames, branchList, agents] = await Promise.all([
      Promise.all(profiles.map((p) => api.profileGap(home, thing.id, p.name, read.context).catch(() => null))),
      Promise.all([...(kind ? [kind] : []), ...aspects].map((d) => api.wordUse(home, d.name).catch(() => undefined as WordUse | undefined))),
      Promise.all(facetSpaces.map((s) => orElse(api.record(s, thing.id, read), null))),
      namesOf(refs, read, wordsOf),
      backlinkNames(backlinks, read, wordsOf),
      history.some((e) => e.bembelbranch !== 'main') ? api.branches(home).catch(() => [] as Branch[]) : Promise.resolve([] as Branch[]),
      history.some((e) => e.bembelactor.startsWith('agent:')) ? api.agents().catch(() => [] as Agent[]) : Promise.resolve([] as Agent[]),
    ]);
    const names = {
      refs: refNamesOf,
      links: linkNames,
      branches: new Map(branchList.map((b) => [b.id, b.name])),
      actors: subjectNames(session.me, agents),
    };
    const use = Object.fromEntries([...(kind ? [kind] : []), ...aspects].map((d, i) => [d.name, uses[i]]));
    const t = kind ? titleField(kind) : undefined;
    title.set(t && record.values[t.path] !== undefined ? String(record.values[t.path]) : thing.id);

    // The views of the Physical pack.
    let rack: { devices: Record[]; holds: Hold[]; compare: Compare } | null = null;
    let ports: { nodes: Record[]; edges: Record[] } | null = null;
    const cable = decls.find((d) => d.name === 'physical/cable');
    if (thing.kind === 'physical/rack') {
      const query = {
        of: 'physical/device',
        where: 'self.device.rack == params.rack',
        params: { rack: thing.id },
        fields: RACK_DEVICE_FIELDS,
      };
      const [devices, holds, compare] = await Promise.all([
        api.queryAll(home, { ...query, ...read }),
        api.holds(home, { state: 'active' }).catch(() => [] as Hold[]),
        compareIn(readAt, home, RACK_PLACE_FIELDS).catch(() => NO_COMPARE),
      ]);
      const removed = await removedRecords(home, query, compare.diff);
      rack = { devices: [...devices, ...removed], holds, compare };
    } else if (thing.kind === 'physical/device' && cable) {
      const nodes = await api.queryAll(home, { of: 'physical/port', where: 'self.port.device == params.device', params: { device: thing.id }, ...read });
      const ids = nodes.map((n) => n.id);
      const edges = ids.length
        ? await api.queryAll(home, { of: 'physical/cable', where: 'self.cable.a in params.ports || self.cable.b in params.ports', params: { ports: ids }, ...read })
        : [];
      const far = [...new Set(edges.flatMap((e) => [e.values['physical/cable.a'], e.values['physical/cable.b']]))].filter(
        (id): id is string => typeof id === 'string' && !ids.includes(id),
      );
      const farNodes = (await Promise.all(far.map((id) => orElse(api.record(home, id, read), null)))).filter((r): r is Record => !!r);
      ports = { nodes: [...nodes, ...farNodes], edges };
    }

    return {
      thing,
      record,
      kind,
      aspects,
      use,
      lists: listValues(decls),
      findings,
      history,
      backlinks,
      names,
      observations,
      gaps: gaps.filter((g): g is ProfileGap => !!g),
      facets: facets.filter((f): f is Record => !!f),
      /** The branches whose events the page shows as changes: main and the branches of the context. */
      shown: new Set(['main', ...branches.map((b) => b.id)]),
      rack,
      ports,
      cable,
    };
  });

  const edit = editor({ after: () => page.run() });

  onMount(() => {
    page.run();
  });

  const lastChange = $derived.by(() => {
    // `records.history` lists the newest event first, on all branches.
    const last = page.data?.history.find((e) => page.data?.shown.has(e.bembelbranch));
    return last ? { seq: last.bembelseq, time: last.time, type: last.type.replace(/^bembel\./, '') } : null;
  });

  function ownHold(hold: Hold): boolean {
    const ctx = current.info.readAt.context;
    return (ctx.kind === 'branch' && hold.branch === ctx.id) || (ctx.kind === 'changeset' && hold.change_set === ctx.id);
  }

  const portName = (r: Record) => String(r.values['physical/port.name'] ?? r.id.slice(-6));
</script>

<h1 tabindex="-1">{title.text}</h1>
{#if page.loading && !page.data}
  <Loading what="the thing" />
{:else if page.problem}
  <ProblemNotice problem={page.problem} />
{:else if page.data}
  {@const d = page.data}
  <p class="muted">
    <code>{d.thing.id}</code> in <a href={spaceHref(d.thing.home_space)}>{d.thing.home_space}</a>
    {#if d.thing.state !== 'active'}<span class="badge tok-muted">{d.thing.state}</span>{/if}
  </p>
  <div class="layout">
    <div class="side">
      <CardView record={d.record} kind={d.kind} thing={d.thing} findings={d.findings} {lastChange} />
      {#if d.findings.length}
        <section aria-labelledby="thing-findings">
          <h2 id="thing-findings">Findings</h2>
          <ul class="list-plain">
            {#each d.findings as f (f.rule)}
              <li><TokenBadge token={f.level === 'stop' ? 'stop' : f.level === 'warning' ? 'warning' : 'info'} /> {f.message} <code class="muted">{f.rule}</code></li>
            {/each}
          </ul>
        </section>
      {/if}
      {#if d.gaps.length}
        <section aria-labelledby="thing-profiles">
          <h2 id="thing-profiles">Profiles</h2>
          <ul class="list-plain">
            {#each d.gaps as gap (gap.profile)}
              <li>
                {#if gap.passes}<TokenBadge token="ok" text={gap.profile} />{:else}<TokenBadge token="warning" text={gap.profile} />{/if}
                {#if !gap.passes}
                  <ul>
                    {#each gap.missing as path (path)}<li>Missing <code>{path}</code></li>{/each}
                    {#each gap.estimates as path (path)}<li>Estimate <code>{path}</code></li>{/each}
                    {#each gap.failing as rule (rule.rule)}<li>{rule.message}</li>{/each}
                    {#if gap.sketch}<li>The record is a sketch.</li>{/if}
                  </ul>
                {/if}
              </li>
            {/each}
          </ul>
        </section>
      {/if}
    </div>
    <div class="main">
      {#if d.kind}
        <FormView
          heading="Record in {d.thing.home_space}"
          record={d.record}
          kind={d.kind}
          aspects={d.aspects}
          use={d.use}
          space={d.thing.home_space}
          editor={edit}
          lists={d.lists}
          names={(id) => d.names.refs.get(id)}
        />
      {/if}
      {#if d.rack}
        <section aria-labelledby="thing-rack">
          <h2 id="thing-rack">Rack</h2>
          <RackView
            racks={[d.record]}
            devices={d.rack.devices}
            holds={d.rack.holds}
            marks={d.rack.compare.marks}
            was={d.rack.compare.was}
            {ownHold}
            space={d.thing.home_space}
            editor={edit}
            hrefOf={(r) => thingHref(r.id)}
          />
        </section>
      {/if}
      {#if d.ports && d.cable}
        <section aria-labelledby="thing-ports">
          <h2 id="thing-ports">Ports and cables</h2>
          <GraphView
            nodes={d.ports.nodes}
            edges={d.ports.edges}
            edgeKind={d.cable}
            label="Cables of {title.text}"
            space={d.thing.home_space}
            editor={edit}
            nodeLabel={portName}
            hrefOf={(r) => thingHref(r.id)}
          />
        </section>
      {/if}
    </div>
  </div>

  {#if d.facets.length}
    <section aria-labelledby="thing-facets">
      <h2 id="thing-facets">Facets</h2>
      {#each d.facets as facet (facet.space)}
        <h3>In {facet.space}</h3>
        <dl class="values">
          {#each Object.entries(facet.values) as [path, value] (path)}
            <dt><code>{path}</code></dt>
            <dd>{formatValue(value)}</dd>
          {/each}
        </dl>
      {/each}
    </section>
  {/if}

  <section aria-labelledby="thing-observed">
    <h2 id="thing-observed">Observed values</h2>
    {#if d.observations?.latest.length}
      <table>
        <caption class="visually-hidden">Latest observed value per source</caption>
        <thead><tr><th scope="col">Field</th><th scope="col">Source</th><th scope="col">Value</th><th scope="col">As of</th><th scope="col">Effective</th></tr></thead>
        <tbody>
          {#each d.observations.latest as o (o.field + o.source)}
            <tr>
              <th scope="row"><code>{o.field}</code></th>
              <td>{o.source}</td>
              <td>{formatValue(o.value)}</td>
              <td><time datetime={o.as_of}>{o.as_of}</time></td>
              <td>{o.effective ? 'Yes' : 'No'}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="muted">No observed values.</p>
    {/if}
  </section>

  <section aria-labelledby="thing-history">
    <h2 id="thing-history">History</h2>
    {#if d.history.length}
      <ol class="history">
        {#each d.history as e (e.id)}
          {@const branchName = d.names.branches.get(e.bembelbranch)}
          <li>
            <strong>{e.type.replace(/^bembel\./, '')}</strong>
            seq {e.bembelseq} on
            {#if branchName}<a href={branchHref(d.thing.home_space, e.bembelbranch)} title={e.bembelbranch}>{branchName}</a>{:else}{e.bembelbranch}{/if},
            <time datetime={e.time}>{e.time}</time>
            <span class="muted">by <span title={e.bembelactor}>{d.names.actors.get(e.bembelactor) ?? e.bembelactor}</span>{e.bembelorigin ? ` (${e.bembelorigin})` : ''}</span>
          </li>
        {/each}
      </ol>
    {:else}
      <p class="muted">No events.</p>
    {/if}
  </section>

  <section aria-labelledby="thing-backlinks">
    <h2 id="thing-backlinks">Backlinks</h2>
    {#if d.backlinks.length}
      <ul>
        {#each d.backlinks as b (b.thing + b.field)}
          <li><a href={thingHref(b.thing)} title={b.thing}>{d.names.links.get(b.thing) ?? b.thing}</a> <span class="muted">through <code>{b.field}</code> in {b.space}</span></li>
        {/each}
      </ul>
    {:else}
      <p class="muted">No record refers to this thing.</p>
    {/if}
  </section>
{/if}

<style>
  .layout {
    display: grid;
    grid-template-columns: minmax(16rem, 22rem) 1fr;
    gap: 1.5rem;
    align-items: start;
  }

  @media (max-width: 899.98px) {
    .layout {
      grid-template-columns: 1fr;
    }
  }

  .values {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.25rem 1rem;
  }

  .values dd {
    margin: 0;
  }

  .history li {
    margin-bottom: 0.25rem;
  }
</style>
