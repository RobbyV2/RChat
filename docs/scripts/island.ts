import { dirname, relative, resolve, sep } from 'node:path'
import type { BunPlugin } from 'bun'

const OWN_URL = /new URL\((['"])(\.\.?\/[^'"]+)\1,\s*import\.meta\.url\)/g

// `text` of the module at `file`, with each relative `new URL(..., import.meta.url)` pointed from
// `dir` to the file it names.
export const rebased = (dir: string, file: string, text: string) =>
  text.replace(OWN_URL, (_, quote: string, to: string) => {
    const path = relative(dir, resolve(dirname(file), to))
      .split(sep)
      .join('/')
    return `new URL(${quote}${path.startsWith('.') ? path : `./${path}`}${quote}, import.meta.url)`
  })

// Bun bundles the docs island into one module, so a relative `new URL(..., import.meta.url)` in a
// module it takes in (the proof-of-work solver's worker) would name a file next to the island.
// Each one is pointed from the island's folder to the file it names, which Vite then builds.
export const islandUrls = (island: string): BunPlugin => ({
  name: 'rchat-island-urls',
  setup(build) {
    build.onLoad({ filter: /\.[jt]sx?$/ }, async ({ path }) => ({
      contents: rebased(dirname(island), path, await Bun.file(path).text()),
      loader: path.slice(path.lastIndexOf('.') + 1) as 'js' | 'jsx' | 'ts' | 'tsx',
    }))
  },
})
