<script lang="ts">
  // A theme token with its icon and its text. Colour is never the only sign.
  import { TOKEN_TEXT, type Token } from '../lib/tokens';

  interface Props {
    token: Token;
    /** Text after the token text, for example the rule name. */
    text?: string;
    /** Text in place of the token text, for example "Moved" for `changed`. */
    label?: string;
    /** Show only the icon; the text stays in the accessible name. */
    compact?: boolean;
  }

  let { token, text, label, compact = false }: Props = $props();
  const meta = $derived({ ...TOKEN_TEXT[token], ...(label ? { text: label } : {}) });
</script>

<span class="badge tok-{token}">
  <span class="icon" aria-hidden="true">{meta.icon}</span>
  {#if compact}
    <span class="visually-hidden">{meta.text}{text ? `: ${text}` : ''}</span>
  {:else}
    <span>{meta.text}{text ? `: ${text}` : ''}</span>
  {/if}
</span>
