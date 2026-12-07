<script lang="ts">
  // View type `rack` of the Physical pack: racks side by side, front, rear or
  // both faces, holds, sketches and 0U strips. Each rack is a list of units;
  // each device is focusable. "Place…" and "Move…" send `pool.allocate` with
  // `strategy: exact`. A switch shows the rack as a table. In a branch or
  // change set context, devices carry the marks against main.
  // See `design/screens#view-types` and `design/primitives#physical-pack`.
  import { onMount, tick } from 'svelte';
  import Dialog from '../components/Dialog.svelte';
  import TokenBadge from '../components/TokenBadge.svelte';
  import { css, partStyle } from '../lib/actions';
  import { ApiProblem } from '../lib/api/client';
  import type { Command, Hold, Record } from '../lib/api/ops';
  import type { Editor } from '../lib/edit.svelte';
  import { live } from '../lib/live.svelte';
  import { MARK_TEXT, MARK_TOKEN, type Mark, type Marks } from '../lib/marks';
  import { TOKEN_TEXT } from '../lib/tokens';
  import type { PartStyle } from '../lib/viewtypes';

  type Face = 'front' | 'rear';

  interface Props {
    racks: Record[];
    devices: Record[];
    holds?: Hold[];
    /** True for a hold of the context. It counts as free. */
    ownHold?: (hold: Hold) => boolean;
    /** Marks against main, by thing id. `devices` also holds the removed devices. */
    marks?: Marks;
    /** The values on main of each marked device, for the text of a move. */
    was?: { [thing: string]: { [path: string]: unknown } | null | undefined };
    faces?: 'front' | 'rear' | 'both';
    hide?: string[];
    labelSetting?: { field?: string; width?: number; cut?: 'end' | 'middle' };
    space: string;
    editor: Editor;
    styles?: { [part: string]: PartStyle };
    hrefOf?: (record: Record) => string;
  }

  let {
    racks,
    devices,
    holds = [],
    ownHold = () => false,
    marks = {},
    was = {},
    faces = 'both',
    hide = [],
    labelSetting,
    space,
    editor,
    styles = {},
    hrefOf,
  }: Props = $props();

  const P = {
    rackName: 'physical/rack.name',
    height: 'physical/rack.height',
    name: 'physical/device.name',
    rack: 'physical/device.rack',
    mount: 'physical/device.mount',
    position: 'physical/device.position',
    face: 'physical/device.face',
    fullDepth: 'physical/device.full-depth',
    devHeight: 'physical/device.height',
    side: 'physical/device.side',
  };

  const viewId = `rack-${Math.random().toString(36).slice(2, 9)}`;
  let small = $state(false);
  let smallFace = $state<Face>('front');
  let asTable = $state<{ [rack: string]: boolean }>({});
  let root: HTMLElement | undefined = $state();

  onMount(() => {
    const query = window.matchMedia('(max-width: 639.98px)');
    small = query.matches;
    const change = () => (small = query.matches);
    query.addEventListener('change', change);
    return () => query.removeEventListener('change', change);
  });

  const shownFaces = $derived<Face[]>(small ? [smallFace] : faces === 'both' ? ['front', 'rear'] : [faces]);

  interface Span {
    from: number;
    to: number;
  }

  function spanOf(value: unknown): Span | null {
    if (Array.isArray(value) && value.length === 2) return { from: Number(value[0]), to: Number(value[1]) };
    if (value && typeof value === 'object' && 'from' in value && 'to' in value) {
      const v = value as { from: unknown; to: unknown };
      return { from: Number(v.from), to: Number(v.to) };
    }
    return null;
  }

  function cut(text: string): string {
    const width = labelSetting?.width;
    if (!width || text.length <= width) return text;
    if (labelSetting?.cut === 'middle') {
      const half = Math.floor((width - 1) / 2);
      return `${text.slice(0, half)}…${text.slice(text.length - (width - 1 - half))}`;
    }
    return `${text.slice(0, width - 1)}…`;
  }

  function nameOf(d: Record): string {
    const path = labelSetting?.field ?? P.name;
    return cut(String(d.values[path] ?? d.values[P.name] ?? d.id));
  }

  function rackName(r: Record): string {
    return String(r.values[P.rackName] ?? r.id);
  }

  function heightOf(r: Record): number {
    const h = Number(r.values[P.height]);
    return Number.isFinite(h) && h > 0 ? h : 42;
  }

  /**
   * A value of a device. `height` and `full-depth` come from the device type
   * when the device does not set them: the query asks for them in `fields`.
   */
  function val(d: Record, path: string): unknown {
    return d.values[path] ?? d.fields?.[path] ?? undefined;
  }

  /** The faces that a mounted device takes. Full depth or unknown: both. */
  function facesOf(d: Record): Face[] {
    const full = val(d, P.fullDepth);
    if (full === false) {
      const pos = d.values[P.position] as { face?: Face } | undefined;
      return [(pos?.face ?? (d.values[P.face] as Face | undefined) ?? 'front') as Face];
    }
    return ['front', 'rear'];
  }

  function deviceHeight(d: Record): number {
    const span = spanOf(d.values[P.position]);
    if (span) return span.to - span.from + 1;
    const h = Number(val(d, P.devHeight));
    return Number.isFinite(h) && h > 0 ? h : 1;
  }

  interface Block {
    kind: 'device' | 'hold';
    from: number;
    to: number;
    face: Face;
    device?: Record;
    hold?: Hold;
  }

  const isRemoved = (d: Record) => marks[d.id] === 'removed';

  function blocksOf(rack: Record): Block[] {
    const out: Block[] = [];
    const mounted = devices.filter(
      (d) => d.values[P.rack] === rack.id && (d.values[P.mount] ?? 'rack') === 'rack' && spanOf(d.values[P.position]),
    );
    // A removed device shows only where no device of the context is.
    for (const d of [...mounted.filter((d) => !isRemoved(d)), ...mounted.filter(isRemoved)]) {
      const span = spanOf(d.values[P.position])!;
      for (const face of facesOf(d)) {
        const overlaps = out.some((b) => b.face === face && b.from <= span.to && span.from <= b.to);
        if (!isRemoved(d) || !overlaps) out.push({ kind: 'device', ...span, face, device: d });
      }
    }
    for (const h of holds) {
      if (h.state !== 'active' || ownHold(h)) continue;
      const [thing, name] = h.pool.split('#');
      if (thing !== rack.id) continue;
      const span = spanOf(h.span);
      if (!span) continue;
      const hf: Face[] = name === 'rear' ? ['rear'] : name === 'front' ? ['front'] : ['front', 'rear'];
      for (const face of hf) out.push({ kind: 'hold', ...span, face, hold: h });
    }
    return out;
  }

  const blocks = $derived(new Map(racks.map((r) => [r.id, blocksOf(r)])));

  function unitsTopDown(rack: Record): number[] {
    return Array.from({ length: heightOf(rack) }, (_, i) => heightOf(rack) - i);
  }

  function blockAt(rack: Record, unit: number, face: Face): Block | undefined {
    return blocks.get(rack.id)?.find((b) => b.face === face && b.to === unit);
  }

  function covered(rack: Record, unit: number, face: Face): Block | undefined {
    return blocks.get(rack.id)?.find((b) => b.face === face && b.from <= unit && unit <= b.to);
  }

  /** The block that takes a unit in the context. A removed device does not. */
  function taken(rack: Record, unit: number, face: Face): Block | undefined {
    return blocks
      .get(rack.id)
      ?.find((b) => b.face === face && b.from <= unit && unit <= b.to && !(b.device && isRemoved(b.device)));
  }

  function zeroU(rack: Record, side: 'left' | 'right'): Record[] {
    return devices.filter(
      (d) => d.values[P.rack] === rack.id && d.values[P.mount] === 'zero-u' && (d.values[P.side] ?? 'left') === side,
    );
  }

  function devicesOf(rack: Record): Record[] {
    return devices
      .filter((d) => d.values[P.rack] === rack.id)
      .sort((a, b) => (spanOf(b.values[P.position])?.from ?? 0) - (spanOf(a.values[P.position])?.from ?? 0));
  }

  function unitsText(span: Span | null): string {
    return span ? (span.from === span.to ? `U${span.from}` : `U${span.from} to U${span.to}`) : 'no position';
  }

  /** Where a moved device was on main, for example "from U3 to U4". */
  function movedFrom(d: Record): string | null {
    const before = marks[d.id] === 'moved' ? was[d.id] : null;
    if (!before) return null;
    const otherRack = before[P.rack] !== undefined && before[P.rack] !== d.values[P.rack];
    return otherRack ? 'from another rack' : `from ${unitsText(spanOf(before[P.position]))}`;
  }

  /** The visible text of a device: name, sketch and mark. The accessible name starts with it. */
  function visibleText(d: Record): string {
    return [nameOf(d), d.sketch ? 'sketch' : '', marks[d.id] ? MARK_TEXT[marks[d.id]] : ''].filter(Boolean).join(' ');
  }

  function deviceLabel(d: Record, face: Face): string {
    const parts = [visibleText(d), unitsText(spanOf(d.values[P.position])), facesOf(d).length === 2 ? 'full depth' : face];
    const from = movedFrom(d);
    if (from) parts.push(from);
    return parts.join(', ');
  }

  function zeroULabel(d: Record, side: 'left' | 'right'): string {
    return [visibleText(d), `0U ${side}`, movedFrom(d)].filter(Boolean).join(', ');
  }

  /** The marks that the view shows, in a fixed order, for the legend. */
  const shownMarks = $derived(
    (['added', 'moved', 'changed', 'removed', 'conflict'] as Mark[]).filter((m) =>
      devices.some((d) => marks[d.id] === m && racks.some((r) => r.id === d.values[P.rack])),
    ),
  );

  // Place and Move dialogs.
  let dialogOpen = $state(false);
  let dialogMode = $state<'place' | 'move'>('place');
  let dialogRack = $state<Record | null>(null);
  let dialogDevice = $state('');
  let dialogFace = $state<Face>('front');
  let dialogFrom = $state('');
  let dialogError = $state<string | null>(null);
  let busy = $state(false);

  const candidates = $derived(
    dialogRack
      ? devices.filter(
          (d) =>
            !isRemoved(d) &&
            (d.values[P.rack] === dialogRack!.id || d.values[P.rack] === undefined) &&
            (!spanOf(d.values[P.position]) || d.values[P.mount] === 'none'),
        )
      : [],
  );
  const chosen = $derived(devices.find((d) => d.id === dialogDevice));

  function editable(): boolean {
    const d = editor.decide(space, { writable: true });
    if (d.mode === 'read-only') {
      live.say(d.hint);
      return false;
    }
    return true;
  }

  function openPlace(rack: Record, unit?: number, face?: Face) {
    if (!editable()) return;
    dialogMode = 'place';
    dialogRack = rack;
    dialogDevice = '';
    dialogFace = face ?? 'front';
    dialogFrom = unit ? String(unit) : '';
    dialogError = null;
    dialogOpen = true;
  }

  function openMove(rack: Record, device: Record) {
    if (isRemoved(device)) {
      live.say(`${nameOf(device)} is removed in this context. Main still holds it.`);
      return;
    }
    if (!editable()) return;
    const span = spanOf(device.values[P.position]);
    dialogMode = 'move';
    dialogRack = rack;
    dialogDevice = device.id;
    dialogFace = facesOf(device).length === 1 ? facesOf(device)[0] : 'front';
    dialogFrom = span ? String(span.from) : '';
    dialogError = null;
    dialogOpen = true;
  }

  /** Checks a target span: inside the rack, and free on each face it takes. */
  function checkSpan(rack: Record, device: Record, from: number, face: Face): string | null {
    const h = deviceHeight(device);
    const to = from + h - 1;
    if (!Number.isInteger(from) || from < 1 || to > heightOf(rack)) {
      return `The device takes ${h} U. Choose a unit from 1 to ${heightOf(rack) - h + 1}.`;
    }
    const takes = val(device, P.fullDepth) === false ? [face] : (['front', 'rear'] as Face[]);
    for (const f of takes) {
      for (let u = from; u <= to; u++) {
        const b = taken(rack, u, f);
        if (b && b.device?.id !== device.id) {
          return `U${u} ${f} is taken by ${b.device ? nameOf(b.device) : 'a hold'}.`;
        }
      }
    }
    return null;
  }

  async function confirm(event: SubmitEvent) {
    event.preventDefault();
    if (!dialogRack || !chosen || busy) {
      dialogError = 'Choose a device.';
      return;
    }
    const from = Number(dialogFrom);
    const error = checkSpan(dialogRack, chosen, from, dialogFace);
    if (error) {
      dialogError = error;
      return;
    }
    const span = { from, to: from + deviceHeight(chosen) - 1 };
    const pool = `${dialogRack.id}#${val(chosen, P.fullDepth) === false ? dialogFace : 'front'}`;
    const commands: Command[] = [];
    if (dialogMode === 'move') {
      const oldFace = facesOf(chosen).length === 1 ? facesOf(chosen)[0] : 'front';
      commands.push({ op: 'pool.release', pool: `${chosen.values[P.rack] ?? dialogRack.id}#${oldFace}`, holder: chosen.id });
    }
    commands.push({ op: 'pool.allocate', pool, holder: chosen.id, span, strategy: 'exact', expect_seq: chosen.seq });
    await send(commands);
  }

  async function release() {
    if (!chosen || !dialogRack) return;
    const face = facesOf(chosen).length === 1 ? facesOf(chosen)[0] : 'front';
    await send([{ op: 'pool.release', pool: `${dialogRack.id}#${face}`, holder: chosen.id }]);
  }

  async function send(commands: Command[]) {
    busy = true;
    dialogError = null;
    try {
      if (await editor.submit(editor.decide(space, { writable: true }), commands)) dialogOpen = false;
    } catch (error) {
      dialogError = error instanceof ApiProblem ? (error.problem.detail ?? error.problem.title) : String(error);
    } finally {
      busy = false;
    }
  }

  async function deviceKey(event: KeyboardEvent) {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const list = [...(root?.querySelectorAll<HTMLElement>('.device') ?? [])].filter(
      (el) => el.closest('.rack') === (event.currentTarget as HTMLElement).closest('.rack'),
    );
    const i = list.indexOf(event.currentTarget as HTMLElement);
    const next = list[event.key === 'ArrowDown' ? i + 1 : i - 1];
    if (next) {
      event.preventDefault();
      await tick();
      next.focus();
    }
  }
</script>

<div class="rack-view" bind:this={root}>
  {#if small}
    <div class="row face-switch" role="group" aria-label="Face">
      <button type="button" aria-pressed={smallFace === 'front'} onclick={() => (smallFace = 'front')}>Front</button>
      <button type="button" aria-pressed={smallFace === 'rear'} onclick={() => (smallFace = 'rear')}>Rear</button>
    </div>
  {/if}
  <div class="racks">
    {#each racks as rack (rack.id)}
      {@const headingId = `${viewId}-${rack.id.slice(-8)}`}
      <section class="rack" aria-labelledby={headingId} use:partStyle={styles['rack.frame']}>
        <h3 id={headingId}>
          {#if hrefOf}<a href={hrefOf(rack)}>{rackName(rack)}</a>{:else}{rackName(rack)}{/if}
          <span class="muted">{heightOf(rack)} U</span>
        </h3>
        <div class="row tools no-print">
          <button
            type="button"
            aria-pressed={!!asTable[rack.id]}
            onclick={() => (asTable = { ...asTable, [rack.id]: !asTable[rack.id] })}
          >
            Show as table&#32;<span class="visually-hidden">for {rackName(rack)}</span>
          </button>
          <button type="button" onclick={() => openPlace(rack)}>Place…&#32;<span class="visually-hidden">a device in {rackName(rack)}</span></button>
        </div>
        {#if asTable[rack.id]}
          <table>
            <caption class="visually-hidden">Devices in {rackName(rack)}</caption>
            <thead><tr><th scope="col">Device</th><th scope="col">Units</th><th scope="col">Face</th><th scope="col">State</th><th scope="col">Marks</th></tr></thead>
            <tbody>
              {#each devicesOf(rack) as d (d.id)}
                {@const span = spanOf(d.values[P.position])}
                <tr>
                  <th scope="row">
                    <button type="button" class="link" class:struck={isRemoved(d)} aria-disabled={isRemoved(d) ? 'true' : undefined} onclick={() => openMove(rack, d)}>{nameOf(d)}</button>
                    {#if d.sketch}<span class="badge tok-muted">sketch</span>{/if}
                  </th>
                  <td>{span ? `U${span.from}–U${span.to}` : d.values[P.mount] === 'zero-u' ? '0U' : '—'}</td>
                  <td>{d.values[P.mount] === 'zero-u' ? `0U ${d.values[P.side] ?? 'left'}` : facesOf(d).length === 2 ? 'both' : facesOf(d)[0]}</td>
                  <td>{d.state ?? ''}</td>
                  <td>{#if marks[d.id]}<TokenBadge token={MARK_TOKEN[marks[d.id]]} label={MARK_TEXT[marks[d.id]]} text={movedFrom(d) ?? undefined} />{/if}</td>
                </tr>
              {:else}
                <tr><td colspan="5" class="muted">No devices.</td></tr>
              {/each}
            </tbody>
          </table>
        {:else}
          <div class="frame">
            {#if !hide.includes('rack.zero-u') && !small && zeroU(rack, 'left').length}
              <ul class="zero-u list-plain" aria-label="0U strip left of {rackName(rack)}" use:partStyle={styles['rack.zero-u']}>
                {#each zeroU(rack, 'left') as d (d.id)}
                  <li>
                    <button
                      type="button"
                      class="zdev mark-{marks[d.id] ?? 'none'}"
                      aria-disabled={isRemoved(d) ? 'true' : undefined}
                      onclick={() => openMove(rack, d)}
                      aria-label={zeroULabel(d, 'left')}
                    >{#if marks[d.id]}<span aria-hidden="true">{TOKEN_TEXT[MARK_TOKEN[marks[d.id]]].icon}</span>{/if}{nameOf(d)}</button>
                  </li>
                {/each}
              </ul>
            {/if}
            <div class="faces" use:css={{ '--faces': shownFaces.length }}>
              <div class="face-heads" aria-hidden="true">
                <span class="u"></span>
                {#each shownFaces as face (face)}<span class="face-head">{face === 'front' ? 'Front' : 'Rear'}</span>{/each}
              </div>
              <ol class="units list-plain" aria-label="Units of {rackName(rack)}, top to bottom">
                {#each unitsTopDown(rack) as unit (unit)}
                  <li class="unit">
                    <span class="u" class:hidden-part={hide.includes('rack.unit-scale')} use:partStyle={styles['rack.unit-scale']}>U{unit}</span>
                    {#each shownFaces as face (face)}
                      {@const block = blockAt(rack, unit, face)}
                      {@const cover = covered(rack, unit, face)}
                      <div class="slot">
                        <span class="visually-hidden">{face}:</span>
                        {#if block?.kind === 'device' && block.device}
                          {@const d = block.device}
                          <button
                            type="button"
                            class="device mark-{marks[d.id] ?? 'none'}"
                            class:sketch={d.sketch}
                            class:small={block.to === block.from}
                            aria-label={deviceLabel(d, face)}
                            aria-disabled={isRemoved(d) ? 'true' : undefined}
                            onclick={() => openMove(rack, d)}
                            onkeydown={deviceKey}
                            use:css={{ '--units': block.to - block.from + 1 }}
                            use:partStyle={d.sketch ? styles['rack.sketch'] : styles['rack.device-face']}
                          >
                            <span class="dname">{nameOf(d)}</span>
                            {#if d.sketch}<span class="badge tok-muted" aria-hidden="true">sketch</span>{/if}
                            {#if marks[d.id]}
                              <span class="mark" aria-hidden="true"><TokenBadge token={MARK_TOKEN[marks[d.id]]} label={MARK_TEXT[marks[d.id]]} /></span>
                            {/if}
                          </button>
                        {:else if block?.kind === 'hold' && !hide.includes('rack.hold')}
                          <div class="hold" use:css={{ '--units': block.to - block.from + 1 }} use:partStyle={styles['rack.hold']}>
                            Held{block.hold?.change_set ? ' by a change set' : ' by a branch'}
                            {#if block.hold?.expires_at}<span class="muted">&#32;until {block.hold.expires_at.slice(0, 10)}</span>{/if}
                          </div>
                        {:else if !cover && !hide.includes('rack.free')}
                          <button
                            type="button"
                            class="free"
                            tabindex="-1"
                            aria-label="Place a device at U{unit} {face}"
                            onclick={() => openPlace(rack, unit, face)}
                            use:partStyle={styles['rack.free']}
                          ><span class="visually-hidden">free</span></button>
                        {:else if !cover}
                          <span class="visually-hidden">free</span>
                        {/if}
                      </div>
                    {/each}
                  </li>
                {/each}
              </ol>
            </div>
            {#if !hide.includes('rack.zero-u') && !small && zeroU(rack, 'right').length}
              <ul class="zero-u list-plain" aria-label="0U strip right of {rackName(rack)}" use:partStyle={styles['rack.zero-u']}>
                {#each zeroU(rack, 'right') as d (d.id)}
                  <li>
                    <button
                      type="button"
                      class="zdev mark-{marks[d.id] ?? 'none'}"
                      aria-disabled={isRemoved(d) ? 'true' : undefined}
                      onclick={() => openMove(rack, d)}
                      aria-label={zeroULabel(d, 'right')}
                    >{#if marks[d.id]}<span aria-hidden="true">{TOKEN_TEXT[MARK_TOKEN[marks[d.id]]].icon}</span>{/if}{nameOf(d)}</button>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        {/if}
      </section>
    {:else}
      <p class="muted">No racks.</p>
    {/each}
  </div>
  {#if shownMarks.length}
    <p class="legend">
      <span>Marks against main:</span>
      {#each shownMarks as m (m)}<TokenBadge token={MARK_TOKEN[m]} label={MARK_TEXT[m]} />{/each}
    </p>
  {/if}
</div>

<Dialog bind:open={dialogOpen} title={dialogMode === 'place' ? `Place a device in ${dialogRack ? rackName(dialogRack) : ''}` : `Move ${chosen ? nameOf(chosen) : ''}`}>
  <form id="{viewId}-dialog" onsubmit={confirm} novalidate>
    {#if dialogError}<p class="notice tok-stop" role="alert">{dialogError}</p>{/if}
    {#if dialogMode === 'place'}
      <div class="field">
        <label for="{viewId}-device">Device</label>
        <select id="{viewId}-device" bind:value={dialogDevice}>
          <option value="">Choose a device</option>
          {#each candidates as d (d.id)}<option value={d.id}>{nameOf(d)} ({deviceHeight(d)} U)</option>{/each}
        </select>
      </div>
    {/if}
    {#if chosen && val(chosen, P.fullDepth) === false}
      <div class="field">
        <label for="{viewId}-face">Face</label>
        <select id="{viewId}-face" bind:value={dialogFace}>
          <option value="front">Front</option>
          <option value="rear">Rear</option>
        </select>
      </div>
    {:else if chosen}
      <p class="muted">Full depth: the device takes both faces.</p>
    {/if}
    <div class="field">
      <label for="{viewId}-from">Lowest unit</label>
      <input id="{viewId}-from" type="number" min="1" max={dialogRack ? heightOf(dialogRack) : 1} bind:value={dialogFrom} aria-describedby="{viewId}-from-hint" />
      <span class="hint" id="{viewId}-from-hint">Unit 1 is at the bottom.{chosen ? ` The device takes ${deviceHeight(chosen)} U.` : ''}</span>
    </div>
  </form>
  {#snippet actions()}
    {#if dialogMode === 'move' && chosen && spanOf(chosen.values[P.position])}
      <button type="button" onclick={release} disabled={busy}>Remove from the rack</button>
    {/if}
    <button type="button" onclick={() => (dialogOpen = false)}>Cancel</button>
    <button type="submit" class="primary" form="{viewId}-dialog" disabled={busy}>{dialogMode === 'place' ? 'Place' : 'Move'}</button>
  {/snippet}
</Dialog>

<style>
  /* Racks stand side by side, as in a row. The row scrolls on its own. */
  .racks {
    display: flex;
    gap: 1.5rem;
    align-items: flex-start;
    overflow-x: auto;
    padding-bottom: 0.25rem;
  }

  /* One unit is 26 px high, so a 1U device is a 24 px target. A face is
     wide enough for a device name, so a rack keeps the proportions of a
     real rack. */
  .rack {
    --u: 1.625rem;
    flex: 0 0 auto;
  }

  h3 {
    display: flex;
    gap: 0.5rem;
    align-items: baseline;
    margin-top: 0;
  }

  .tools {
    margin-bottom: 0.5rem;
  }

  .frame {
    display: flex;
    gap: 0.25rem;
    border: 3px solid var(--fg-muted);
    border-radius: 4px;
    padding: 0.25rem;
  }

  .faces {
    flex: 1;
  }

  .face-heads,
  .unit {
    display: grid;
    grid-template-columns: 2.5rem repeat(var(--faces, 2), minmax(9rem, 13rem));
    gap: 0 0.25rem;
  }

  .face-head {
    font-weight: 700;
    text-align: center;
  }

  .unit {
    height: var(--u);
  }

  .u {
    font-size: 0.8125rem;
    color: var(--fg-muted);
    text-align: right;
    align-self: center;
  }

  .hidden-part {
    visibility: hidden;
  }

  .slot {
    position: relative;
    border-bottom: 1px dotted var(--border);
  }

  .device,
  .hold {
    position: absolute;
    left: 0;
    right: 0;
    top: 1px;
    z-index: 1;
    height: calc(var(--units, 1) * var(--u) - 2px);
    border-radius: 3px;
    font-size: 0.875rem;
    overflow: hidden;
  }

  .device {
    min-height: 0;
    justify-content: flex-start;
    align-items: flex-start;
    flex-wrap: wrap;
    gap: 0 0.375rem;
    padding: 0 0.375rem;
    line-height: calc(var(--u) - 6px);
    background: var(--tok-info-bg);
    color: var(--tok-info-fg);
    border: 2px solid var(--tok-info-fg);
    text-align: left;
  }

  .dname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }

  .device .mark :global(.badge) {
    padding: 0 0.25rem;
    line-height: 1.25;
    font-size: 0.8125rem;
  }

  .device.small .mark {
    margin-left: auto;
  }

  .device.sketch {
    border-style: dashed;
    background: var(--bg);
    color: var(--fg);
  }

  .device.mark-added,
  .zdev.mark-added {
    border-color: var(--tok-added-fg);
    box-shadow: inset 4px 0 0 var(--tok-added-fg);
  }

  .device.mark-moved,
  .device.mark-changed,
  .zdev.mark-moved,
  .zdev.mark-changed {
    border-color: var(--tok-changed-fg);
    box-shadow: inset 4px 0 0 var(--tok-changed-fg);
  }

  .device.mark-removed,
  .zdev.mark-removed {
    border-style: dashed;
    border-color: var(--tok-removed-fg);
    background: var(--bg);
    color: var(--fg);
  }

  .device.mark-removed .dname,
  .zdev.mark-removed,
  .struck {
    text-decoration: line-through;
  }

  .device.mark-conflict,
  .zdev.mark-conflict {
    border-color: var(--tok-conflict-fg);
    box-shadow: inset 4px 0 0 var(--tok-conflict-fg);
  }

  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
  }

  .hold {
    padding: 0.125rem 0.375rem;
    background: repeating-linear-gradient(45deg, var(--surface), var(--surface) 6px, var(--bg) 6px, var(--bg) 12px);
    border: 1px dashed var(--fg-muted);
  }

  .free {
    width: 100%;
    height: 100%;
    min-height: 0;
    border: none;
    background: none;
    padding: 0;
  }

  .free:hover {
    background: var(--surface);
  }

  .zero-u {
    width: 2.5rem;
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
  }

  .zdev {
    writing-mode: vertical-rl;
    min-height: 6rem;
    width: 100%;
    padding: 0.25rem 0;
    font-size: 0.8125rem;
  }

  .face-switch {
    margin-bottom: 0.5rem;
  }

  button[aria-pressed='true'] {
    font-weight: 700;
    border-color: var(--fg);
  }

  @media (forced-colors: active) {
    .device {
      border-color: ButtonText;
    }
  }
</style>
