<script lang="ts">
  // ARIA tabs. Arrow keys, Home and End move between tabs.
  import type { Snippet } from 'svelte';

  interface Props {
    tabs: { id: string; label: string }[];
    selected: string;
    label: string;
    panel: Snippet<[string]>;
    onselect?: (id: string) => void;
  }

  let { tabs, selected = $bindable(), label, panel, onselect }: Props = $props();
  const base = `tabs-${Math.random().toString(36).slice(2, 9)}`;
  let list: HTMLElement | undefined = $state();

  function select(id: string, focus = false) {
    selected = id;
    onselect?.(id);
    if (focus) list?.querySelector<HTMLElement>(`#${base}-${id}`)?.focus();
  }

  function keydown(event: KeyboardEvent) {
    const i = tabs.findIndex((t) => t.id === selected);
    let next = -1;
    if (event.key === 'ArrowRight') next = (i + 1) % tabs.length;
    else if (event.key === 'ArrowLeft') next = (i - 1 + tabs.length) % tabs.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = tabs.length - 1;
    if (next >= 0) {
      event.preventDefault();
      select(tabs[next].id, true);
    }
  }
</script>

<div class="tabs">
  <div role="tablist" aria-label={label} tabindex="-1" bind:this={list} onkeydown={keydown}>
    {#each tabs as tab (tab.id)}
      <button
        type="button"
        role="tab"
        id="{base}-{tab.id}"
        aria-selected={tab.id === selected}
        aria-controls="{base}-{tab.id}-panel"
        tabindex={tab.id === selected ? 0 : -1}
        onclick={() => select(tab.id)}>{tab.label}</button
      >
    {/each}
  </div>
  {#each tabs as tab (tab.id)}
    {#if tab.id === selected}
      <div role="tabpanel" id="{base}-{tab.id}-panel" aria-labelledby="{base}-{tab.id}" tabindex="0">
        {@render panel(tab.id)}
      </div>
    {/if}
  {/each}
</div>

<style>
  [role='tablist'] {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem;
    border-bottom: 1px solid var(--border);
    margin-bottom: 0.75rem;
  }

  [role='tab'] {
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: 4px 4px 0 0;
    background: none;
  }

  [role='tab'][aria-selected='true'] {
    border-color: var(--border);
    background: var(--bg);
    font-weight: 700;
    box-shadow: inset 0 -3px 0 var(--link);
  }

  [role='tabpanel'] {
    padding: 0.25rem 0;
  }
</style>
