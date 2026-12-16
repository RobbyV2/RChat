import { sep } from 'node:path'
import process from 'node:process'
import { fileURLToPath, URL } from 'node:url'
import { build } from 'bun'
import { satteri } from '@astrojs/markdown-satteri'
import starlight from '@astrojs/starlight'
import { defineConfig, passthroughImageService } from 'astro/config'
import starlightOpenAPI, { openAPISidebarGroups } from 'starlight-openapi'
import { islandUrls } from './scripts/island.ts'

// The same docs also ship inside apps and in images that can be served on any domain.
const site = process.env.PUBLIC_URL || undefined

// The interactive controls run entirely in the browser, including the React client
// components shared with Next. Compile that entry for the browser before Astro links it, with
// the files its modules name by `new URL` pointed from the island.
const island = fileURLToPath(new URL('./src/live/island.tsx', import.meta.url))
  .split(sep)
  .join('/')
const liveBrowser = {
  name: 'rchat-live-browser',
  apply: 'build',
  enforce: 'pre',
  async load(id) {
    if (id !== island) return
    const result = await build({
      entrypoints: [island],
      plugins: [islandUrls(island)],
      target: 'browser',
      format: 'esm',
      external: ['react', 'react-dom/client', 'react/jsx-runtime', 'zustand'],
      minify: { syntax: true },
      define: { 'process.env.NODE_ENV': '"production"' },
    })
    return result.outputs[0].text()
  },
}

export default defineConfig({
  site,
  base: '/docs',
  outDir: process.env.RCHAT_BUNDLED_DOCS_DIR || './dist',
  image: { service: passthroughImageService() },
  build: { inlineStylesheets: 'never', concurrency: 4 },
  devToolbar: { enabled: false },
  vite: {
    plugins: [liveBrowser],
    oxc: { jsx: { runtime: 'automatic', importSource: 'react' } },
  },
  markdown: { processor: satteri({ features: { smartPunctuation: false } }) },
  integrations: [
    starlight({
      title: 'RChat',
      disable404Route: true,
      favicon: '/favicon.png',
      customCss: ['./src/styles/theme.css', './src/styles/custom.css'],
      components: {
        ThemeProvider: './src/components/ThemeProvider.astro',
        ThemeSelect: './src/components/ThemeSelect.astro',
        SocialIcons: './src/components/SocialIcons.astro',
      },
      expressiveCode: { styleOverrides: { borderRadius: 'var(--radius-lg)' } },
      plugins: [
        starlightOpenAPI([
          {
            base: 'reference/api',
            schema: './generated/openapi.json',
            sidebar: { label: 'REST API', operations: { badges: true } },
          },
        ]),
      ],
      sidebar: [
        { label: 'Start', link: '/' },
        { label: 'Using RChat', items: [{ autogenerate: { directory: 'use' } }] },
        { label: 'Running an instance', items: [{ autogenerate: { directory: 'run' } }] },
        { label: 'API', items: [{ autogenerate: { directory: 'api' } }] },
        { label: 'P2P protocol', items: [{ autogenerate: { directory: 'p2p' } }] },
        { label: 'Contributing', items: [{ autogenerate: { directory: 'contribute' } }] },
        {
          label: 'Reference',
          items: [{ autogenerate: { directory: 'reference' } }, ...openAPISidebarGroups],
        },
      ],
    }),
    {
      name: 'rchat-docs-site',
      hooks: {
        'astro:config:setup'({ config }) {
          if (config.site) return
          // Absolute sitemap URLs only exist for builds made for a particular instance.
          const index = config.integrations.findIndex(i => i.name === '@astrojs/sitemap')
          if (index >= 0) config.integrations.splice(index, 1)
        },
      },
    },
  ],
})
