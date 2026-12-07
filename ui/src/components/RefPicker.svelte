<script lang="ts">
  // The input of a `ref` field: a combobox that searches the records of the
  // target kind with `search.run`. The value is the thing id; a pasted id
  // works as it is. Keyboard: Down and Up choose a record, Enter takes it,
  // Escape closes the list. See `design/screens#accessibility`.
  import { ApiProblem } from '../lib/api/client';
  import { api, type SearchHit } from '../lib/api/ops';
  import { live } from '../lib/live.svelte';
  import { shortId, THING_ID } from '../lib/values';
  import { pinSpace, wordOf } from '../lib/words';

  interface Props {
    id: string;
    value: string;
    /** The target of the field: a kind, or a pin of a kind of another space. */
    target: string;
    describedBy: string;
    invalid: boolean;
    names?: (id: string) => string | undefined;
  }

  let { id, value = $bindable(), target, describedBy, invalid, names }: Props = $props();

  /** At most this many records show in the list. */
  const SHOWN = 10;
  /** The wait after the last key before a search. */
  const DELAY_MS = 250;

  const listId = $derived(`${id}-options`);
  const kind = $derived(wordOf(target));

  interface Option {
    thing: string;
    label: string;
    space: string;
  }

  let options = $state<Option[]>([]);
  let open = $state(false);
  let active = $state(-1);
  /** The labels of the records that the person chose here. */
  let chosen = $state<{ [thing: string]: string }>({});
  let timer: ReturnType<typeof setTimeout> | undefined;
  let asked = 0;

  const text = $derived((value ?? '').trim());
  const name = $derived(THING_ID.test(text) ? (names?.(text) ?? chosen[text]) : undefined);

  function labelOf(hit: SearchHit): string {
    const match = hit.matches.find((m) => m.field !== 'id' && !m.field.startsWith('key:')) ?? hit.matches[0];
    return match?.value ?? shortId(hit.thing);
  }

  function close(): void {
    open = false;
    active = -1;
  }

  async function search(text: string): Promise<void> {
    const mine = ++asked;
    const space = pinSpace(target);
    try {
      const page = await api.search(text, undefined, { page_size: 50, ...(space ? { spaces: space } : {}) });
      if (mine !== asked) return;
      options = page.items
        .filter((hit) => wordOf(hit.kind) === kind)
        .slice(0, SHOWN)
        .map((hit) => ({ thing: hit.thing, label: labelOf(hit), space: hit.space }));
    } catch (error) {
      if (!(error instanceof ApiProblem)) throw error;
      if (mine !== asked) return;
      options = [];
    }
    open = true;
    active = -1;
    live.say(options.length ? `${options.length} records of ${kind}. Use the arrow keys to choose one.` : `No record of ${kind} matches.`);
  }

  function oninput(): void {
    clearTimeout(timer);
    if (text.length < 2 || THING_ID.test(text)) {
      asked++;
      options = [];
      close();
      return;
    }
    timer = setTimeout(() => search(text), DELAY_MS);
  }

  function choose(option: Option): void {
    value = option.thing;
    chosen = { ...chosen, [option.thing]: option.label };
    options = [];
    close();
    live.say(`Chose ${option.label}.`);
  }

  function onkeydown(event: KeyboardEvent): void {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (!options.length) return;
      event.preventDefault();
      open = true;
      const step = event.key === 'ArrowDown' ? 1 : -1;
      active = active < 0 && step < 0 ? options.length - 1 : (active + step + options.length) % options.length;
    } else if (event.key === 'Enter' && open && active >= 0) {
      event.preventDefault();
      choose(options[active]);
    } else if (event.key === 'Escape' && open) {
      // The list closes; a dialog around the form stays open.
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  }
</script>

<div class="picker">
  <input
    {id}
    type="text"
    role="combobox"
    autocomplete="off"
    spellcheck="false"
    aria-autocomplete="list"
    aria-expanded={open && options.length > 0}
    aria-controls={listId}
    aria-activedescendant={open && active >= 0 ? `${listId}-${active}` : undefined}
    aria-describedby="{describedBy} {id}-name"
    aria-invalid={invalid ? 'true' : undefined}
    bind:value
    {oninput}
    {onkeydown}
    onblur={close}
  />
  <ul id={listId} role="listbox" aria-label="Records of {kind}" hidden={!open || !options.length}>
    {#each options as option, i (option.thing)}
      <li
        id="{listId}-{i}"
        role="option"
        tabindex="-1"
        aria-selected={i === active}
        class:active={i === active}
        onmousedown={(event) => {
          // The input keeps the focus; the click takes the record.
          event.preventDefault();
          choose(option);
        }}
      >
        {option.label} <span class="muted">{shortId(option.thing)} in {option.space}</span>
      </li>
    {/each}
  </ul>
  <span class="name" id="{id}-name">{name ? `Record: ${name}` : ''}</span>
</div>

<style>
  .picker {
    position: relative;
    display: flex;
    flex-direction: column;
  }

  ul[role='listbox'] {
    position: absolute;
    top: 100%;
    left: 0;
    right: 0;
    z-index: 10;
    margin: 0.125rem 0 0;
    padding: 0.25rem 0;
    list-style: none;
    max-height: 16rem;
    overflow-y: auto;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 4px;
  }

  li[role='option'] {
    padding: 0.25rem 0.5rem;
    min-height: 1.5rem;
    cursor: pointer;
  }

  li[role='option'].active,
  li[role='option']:hover {
    outline: 2px solid var(--focus, currentColor);
    outline-offset: -2px;
  }

  .name {
    font-size: 0.875rem;
  }
</style>
