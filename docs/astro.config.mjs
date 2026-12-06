// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://dennisklein.github.io',
  base: '/bembel',
  integrations: [
    starlight({
      title: 'Bembel',
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/dennisklein/bembel' },
      ],
      editLink: {
        baseUrl: 'https://github.com/dennisklein/bembel/edit/main/docs/',
      },
      customCss: [
        '@fontsource/barlow/500.css',
        '@fontsource/barlow/600.css',
        './src/styles/custom.css',
      ],
      sidebar: [
        { label: 'Overview', items: [{ label: 'Introduction', link: '/' }] },
        { label: 'Tutorials', items: [{ autogenerate: { directory: 'tutorials' } }] },
        { label: 'How-to guides', items: [{ autogenerate: { directory: 'how-to' } }] },
        { label: 'Concepts', items: [{ autogenerate: { directory: 'concepts' } }] },
        { label: 'Reference', items: [{ autogenerate: { directory: 'reference' } }] },
        { label: 'Design', items: [{ autogenerate: { directory: 'design' } }] },
      ],
    }),
  ],
});
