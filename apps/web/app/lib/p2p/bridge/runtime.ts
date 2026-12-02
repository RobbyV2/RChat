import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { plugin } from 'bun'
import { setDeviceKeys, setDeviceStore } from '../../platform'
import { shellDeviceKeys } from '../../platform/device_keys'
import { fileDeviceStore } from './device_store'
import { BunSqlite } from './sqlite'

// What the P2P code expects of a browser, for a process without one: IndexedDB kept in SQLite
// files under `dataDir`, and device secrets in a file beside them. Call it once, before anything
// opens a P2P database.

interface Shim {
  (target: typeof globalThis, config: Record<string, unknown>): unknown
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
  plugin({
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
}
