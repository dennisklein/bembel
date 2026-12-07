// Lint rules of the UI. Only the generated client in `src/lib/api/` talks
// to the network; other code calls it.
import js from '@eslint/js';
import svelte from 'eslint-plugin-svelte';
import globals from 'globals';
import ts from 'typescript-eslint';
import svelteConfig from './svelte.config.js';

const network = ['fetch', 'XMLHttpRequest', 'EventSource', 'WebSocket'];

export default ts.config(
  { ignores: ['dist/', 'node_modules/', 'src/lib/api/schema.d.ts', 'test-results/', 'playwright-report/'] },
  js.configs.recommended,
  ...ts.configs.recommended,
  ...svelte.configs.recommended,
  {
    languageOptions: { globals: { ...globals.browser, ...globals.node } },
    rules: {
      '@typescript-eslint/no-unused-vars': ['error', { argsIgnorePattern: '^_', varsIgnorePattern: '^_' }],
      // The code replaces a Set, Map or URL in state; it does not change it in place.
      'svelte/prefer-svelte-reactivity': 'off',
    },
  },
  {
    files: ['**/*.svelte', '**/*.svelte.ts'],
    languageOptions: { parserOptions: { parser: ts.parser, extraFileExtensions: ['.svelte'], svelteConfig } },
  },
  {
    files: ['src/**/*.ts', 'src/**/*.svelte'],
    ignores: ['src/lib/api/**', 'src/**/*.test.ts', 'src/test-setup.ts'],
    rules: {
      'no-restricted-globals': ['error', ...network.map((name) => ({ name, message: 'Call the API client in src/lib/api/.' }))],
      'no-restricted-properties': [
        'error',
        ...network.flatMap((property) =>
          ['window', 'globalThis', 'self'].map((object) => ({ object, property, message: 'Call the API client in src/lib/api/.' })),
        ),
      ],
    },
  },
);
