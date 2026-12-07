<script lang="ts">
  // The outer tree of a screen: splits and tabs. Below 640 CSS px a split
  // shows as tabs. See `design/screens#accessibility`.
  import { onMount, type Snippet } from 'svelte';
  import { css } from '../lib/actions';
  import ScreenLayout from './ScreenLayout.svelte';
  import Tabs from './Tabs.svelte';

  export type LayoutNode =
    | { panel: string }
    | { split: 'horizontal' | 'vertical'; sizes?: number[]; items: LayoutNode[] }
    | { tabs: { title: string; item: LayoutNode }[] };

  interface Props {
    node: LayoutNode;
    panel: Snippet<[string]>;
    titleOf: (id: string) => string;
  }

  let { node, panel, titleOf }: Props = $props();
  let small = $state(false);
  let selected = $state('0');

  onMount(() => {
    const query = window.matchMedia('(max-width: 639.98px)');
    small = query.matches;
    const change = () => (small = query.matches);
    query.addEventListener('change', change);
    return () => query.removeEventListener('change', change);
  });

  function label(n: LayoutNode): string {
    if ('panel' in n) return titleOf(n.panel);
    if ('tabs' in n) return n.tabs.map((t) => t.title).join(', ');
    return n.items.map(label).join(', ');
  }

  const tabs = $derived.by(() => {
    if ('tabs' in node) return node.tabs.map((t, i) => ({ id: String(i), label: t.title, item: t.item }));
    if ('split' in node && small) return node.items.map((item, i) => ({ id: String(i), label: label(item), item }));
    return null;
  });

  const template = $derived(
    'split' in node && node.sizes?.length === node.items.length ? node.sizes.map((s) => `minmax(0, ${s}fr)`).join(' ') : null,
  );
</script>

{#if 'panel' in node}
  {@render panel(node.panel)}
{:else if tabs}
  <Tabs label={label(node)} tabs={tabs.map(({ id, label }) => ({ id, label }))} bind:selected>
    {#snippet panel(id)}
      <ScreenLayout node={tabs[Number(id)].item} panel={outerPanel} {titleOf} />
    {/snippet}
  </Tabs>
{:else if 'split' in node}
  <div
    class="split {node.split}"
    use:css={node.split === 'horizontal' ? { 'grid-template-columns': template } : { 'grid-template-rows': null }}
  >
    {#each node.items as item, i (i)}
      <div class="item"><ScreenLayout node={item} {panel} {titleOf} /></div>
    {/each}
  </div>
{/if}

{#snippet outerPanel(id: string)}{@render panel(id)}{/snippet}

<style>
  .split {
    display: grid;
    gap: 1rem;
  }

  .split.horizontal {
    grid-auto-flow: column;
    grid-auto-columns: minmax(0, 1fr);
  }

  .split.vertical {
    grid-auto-flow: row;
  }

  .item {
    min-width: 0;
  }
</style>
