declare module 'bun:sqlite' {
  interface Statement {
    all: (...args: unknown[]) => unknown[]
    run: (...args: unknown[]) => { changes: number; lastInsertRowid: number | bigint }
  }
  export class Database {
    constructor(path: string, options?: { create?: boolean; readonly?: boolean })
    query(sql: string): Statement
    run(sql: string): void
    close(): void
  }
}

declare module 'indexeddbshim/src/node.js'

declare module 'bun' {
  interface Build {
    module(name: string, make: () => { exports: Record<string, unknown>; loader: 'object' }): void
  }
}
