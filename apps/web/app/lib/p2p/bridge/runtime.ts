import { existsSync, mkdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { join } from 'node:path'
import { setDeviceKeys, setDeviceStore } from '../../platform'
import { shellDeviceKeys } from '../../platform/device_keys'
import { ready as cryptoReady } from '../../crypto/load'
import { setRulesBase } from '../../perms_load'
import { ready as coreReady } from '../core_load'
import { fileDeviceStore } from './device_store'
import { BunSqlite } from './sqlite'

// What the P2P code expects of a browser, for a process without one: IndexedDB kept in SQLite
// files under `dataDir`, and device secrets in a file beside them. Call it once, before anything
// opens a P2P database.

interface Shim {
  (target: typeof globalThis, config: Record<string, unknown>): unknown
}

interface BunPluginHost {
  plugin(config: {
    name: string
    setup(build: {
      module(
        name: string,
        loader: () => { exports: { default: typeof BunSqlite }; loader: string }
      ): void
    }): void
  }): void
}

let installed: string | null = null

export const installRuntime = async (opts: { dataDir: string }) => {
  if (installed !== null) {
    if (installed !== opts.dataDir) throw new Error('the runtime already uses another directory')
    return
  }
  installed = opts.dataDir
  const dbs = join(opts.dataDir, 'db')
  mkdirSync(dbs, { recursive: true, mode: 0o700 })
  const bun = (globalThis as typeof globalThis & { Bun?: BunPluginHost }).Bun
  bun?.plugin({
    name: 'bridge-sqlite',
    setup(build) {
      build.module('better-sqlite3', () => ({ exports: { default: BunSqlite }, loader: 'object' }))
    },
  })
  const shim = ((await import('indexeddbshim/src/node.js')) as { default: Shim }).default
  shim(globalThis, {
    checkOrigin: false,
    databaseBasePath: dbs,
    sysDatabaseBasePath: dbs,
    deleteDatabaseFiles: true,
  })
  const secrets = fileDeviceStore(join(opts.dataDir, 'device.json'))
  setDeviceStore(secrets)
  setDeviceKeys(vault => shellDeviceKeys(vault, secrets, false))
  // A direct store user needs the P2P schema and the crypto roles before opening IndexedDB,
  // including when there is no long-running bridge process.
  const bundled = new URL('./wasm', import.meta.url)
  setRulesBase(
    existsSync(fileURLToPath(bundled))
      ? bundled.href
      : new URL('../../../../public/wasm', import.meta.url).href
  )
  await Promise.all([cryptoReady(), coreReady()])
}
