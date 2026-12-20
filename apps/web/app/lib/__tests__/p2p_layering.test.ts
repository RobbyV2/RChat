import { describe, expect, test } from 'bun:test'
import { readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { storePart, syncPart, type Rt } from '../p2p/server/rt'
import { importsOf, packagesOf } from './import_graph'

// Which P2P modules may load which (static imports, type-only ones aside).

const P2P = 'apps/web/app/lib/p2p'
const SERVER = fileURLToPath(new URL('../p2p/server/', import.meta.url))

// What code may import without the page: every server module and the transport.
const PAGE_FREE = () => [
  ...readdirSync(SERVER)
    .filter(f => f.endsWith('.ts'))
    .map(f => `${P2P}/server/${f}`),
  ...['node.ts', 'session.ts', 'gossip.ts', 'sync.ts'].map(f => `${P2P}/${f}`),
]
const PAGE_FILE = (p: string) => p.startsWith(`${P2P}/app/`) || p === 'apps/web/app/lib/store.ts'
const PAGE_PACKAGE = (p: string) => /^(react|zustand)(\/|$)/.test(p)

const reaches = (g: Set<string>, m: string) => [...g].some(p => p.endsWith(m))

describe('P2P layering', () => {
  test('the walker follows value imports and skips type-only ones', () => {
    const g = importsOf(`${P2P}/acl/rules.ts`)
    expect(g.has(`${P2P}/limits.ts`)).toBe(true)
    expect(g.has(`${P2P}/canonical.ts`)).toBe(true)
    expect(g.has(`${P2P}/acl/facts.ts`)).toBe(false)
  })

  test('the page, worker and storage codec never load the TypeScript reference evaluator', () => {
    const reference = new Set(
      [
        'acl_room.ts',
        'acl_room_storage.ts',
        'acl_room_checkpoint.ts',
        'acl_room_flows.ts',
        'eval_store.ts',
        'acl/admit.ts',
        'acl/cache.ts',
        'acl/checkpoint.ts',
        'acl/equivocation.ts',
        'acl/eval.ts',
        'acl/evidence.ts',
        'acl/facts.ts',
        'acl/packed.ts',
        'acl/reach.ts',
        'acl/storage.ts',
        'acl/summary_oracle.ts',
        'acl/visibility.ts',
      ].map(file => P2P + '/' + file)
    )
    for (const entry of ['acl/summary.ts', 'app/runtime.ts', 'p2p.worker.ts', 'server/index.ts']) {
      const imports = importsOf(P2P + '/' + entry)
      expect([entry, [...imports].filter(file => reference.has(file))]).toEqual([entry, []])
    }
    // Keep the same reference available to differential tests.
    expect(importsOf(P2P + '/acl_room.ts').has(P2P + '/acl/summary_oracle.ts')).toBe(true)
  })

  test('the server code and the transport load without the page store, zustand or React', () => {
    for (const entry of PAGE_FREE()) {
      const files = [...importsOf(entry)].filter(PAGE_FILE)
      const packages = [...packagesOf(entry)].filter(PAGE_PACKAGE)
      expect([entry, files, packages]).toEqual([entry, [], []])
    }
  })

  test('transfer works without the views', () =>
    expect(reaches(importsOf(`${P2P}/server/transfer.ts`), 'server/views.ts')).toBe(false))

  test('the runtime record is read-only except through the part its owner writes', () => {
    const writes = (rt: Rt) => {
      // @ts-expect-error the shared record cannot be assigned
      rt.storeDirty = true
      // @ts-expect-error the sync state is also read-only
      rt.vouchedAt++
      storePart(rt).storeDirty = true
      syncPart(rt).vouchedAt++
    }
    expect(typeof writes).toBe('function')
  })

  test('the page store loads no other part of the P2P app', () =>
    expect([...importsOf(`${P2P}/app/store.ts`)].filter(p => p.startsWith(`${P2P}/app/`))).toEqual(
      []
    ))

  test('the two event formats load apart', () => {
    expect(reaches(importsOf(`${P2P}/event_v1.ts`), 'event_v2.ts')).toBe(false)
    expect(reaches(importsOf(`${P2P}/event_v2.ts`), 'event_v1.ts')).toBe(false)
  })

  test("the room's flows work without its storage policy", () =>
    expect(reaches(importsOf(`${P2P}/acl_room_flows.ts`), 'acl_room_storage.ts')).toBe(false))

  test('the packed state codec loads without the caches', () =>
    expect(reaches(importsOf(`${P2P}/acl/packed.ts`), 'acl/cache.ts')).toBe(false))
})
