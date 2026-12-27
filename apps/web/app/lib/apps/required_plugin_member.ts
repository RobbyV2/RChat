import { canonicalData } from '../packages/value'
import type { AppClient, AppWrite, InstalledApp } from './installed'
import type { MemberApp } from './surface_session'

export type WorkspaceRecords = Pick<AppClient, 'query' | 'write' | 'signal'> & {
  get(id: number, record: string, signal: AbortSignal): Promise<unknown>
}

// The host supplies the account-bound client and fixes the installation. Never
// accept a path, token, installation id or caller identity from the worker.
export function workspaceOperations(
  app: InstalledApp,
  records: WorkspaceRecords,
  current: () => Promise<boolean>,
  signals: () => boolean
): Pick<MemberApp, 'read' | 'prepare'> {
  const { id, definition } = app
  const collection = (name: string) => definition.collections.some(c => c.name === name)
  return {
    async read(request, signal) {
      if (signal.aborted || !(await current())) return null
      if (
        request.op === 'page' &&
        (!collection(request.query) || Object.keys(request.params).some(k => k !== 'q'))
      )
        return null
      const result =
        request.op === 'get'
          ? await records.get(id, request.record, signal)
          : await records.query(
              id,
              {
                collection: request.query,
                cursor: request.cursor,
                limit: request.limit,
                q: request.params.q,
              },
              signal
            )
      // The definition and its plugin requirement can change while reading.
      if (signal.aborted || !(await current())) return null
      return canonicalData(result)
    },
    async prepare(change, signal) {
      if (signal.aborted) return null
      let write: AppWrite
      switch (change.op) {
        case 'create':
          if (!collection(change.collection)) return null
          write = { op: 'create', collection: change.collection, values: change.values }
          break
        case 'update':
          write = {
            op: 'update',
            id: change.record,
            version: change.version,
            values: change.values,
          }
          break
        case 'delete':
          write = { op: 'delete', id: change.record, version: change.version }
          break
        case 'signal':
          if (!signals() || change.record || !definition.signals?.some(s => s.name === change.kind))
            return null
          return {
            posts: [],
            effects: [],
            async commit(stop) {
              if (stop.aborted || !(await current()) || !signals()) return { ok: false }
              await records.signal(id, change.kind, change.values, stop)
              return { ok: true }
            },
          }
        default:
          return null
      }
      const triggered = definition.collections.some(
        c => (change.op !== 'create' || change.collection === c.name) && !!c.emits?.length
      )
      return {
        posts: [],
        effects: triggered
          ? ['This change may run app actions or send fields to linked apps.']
          : [],
        async commit(stop) {
          if (stop.aborted || !(await current())) return { ok: false }
          await records.write(id, [write], stop)
          return { ok: true }
        },
      }
    },
  }
}
