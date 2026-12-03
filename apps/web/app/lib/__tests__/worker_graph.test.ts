import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { importsOf } from './import_graph'

const ROOT = join(fileURLToPath(new URL('.', import.meta.url)), '../../../../..')
const WORKER = 'apps/web/app/lib/p2p/p2p.worker.ts'

// The bundler builds a worker from its entry and everything it imports. A module in that graph
// that starts the same worker makes the worker's bundle depend on itself, and the production
// build never finishes.
test('nothing the worker imports starts a worker', () => {
  const graph = [...importsOf(WORKER)]
  expect(graph.length).toBeGreaterThan(5)
  const starts = graph.filter(file => /\bnew Worker\(/.test(readFileSync(join(ROOT, file), 'utf8')))
  expect(starts).toEqual([])
})
