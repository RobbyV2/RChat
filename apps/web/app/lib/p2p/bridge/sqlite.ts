import { Database } from 'bun:sqlite'

// The part of a synchronous SQLite driver the IndexedDB layer calls, over bun's own SQLite.

type Value = string | number | bigint | boolean | null | Uint8Array

export class BunSqlite {
  private db: Database

  constructor(path: string) {
    this.db = new Database(path, { create: true })
    this.db.run('PRAGMA journal_mode = WAL')
  }

  prepare(sql: string) {
    const stmt = this.db.query(sql)
    return {
      all: (...args: Value[]) => stmt.all(...args),
      run: (...args: Value[]) => stmt.run(...args),
    }
  }

  pragma(text: string, opts?: { simple?: boolean }): unknown {
    const rows = this.db.query(`PRAGMA ${text}`).all() as Record<string, unknown>[]
    if (!opts?.simple) return rows
    const first = rows[0]
    return first ? Object.values(first)[0] : undefined
  }

  close() {
    this.db.close()
  }
}

export default BunSqlite
