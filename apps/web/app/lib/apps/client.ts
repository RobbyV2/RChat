import { ask, ops, sendTo } from '../asks'
import { isRecord } from '../bytes'
import type { AccountSession } from '../client/session'
import { readAppDefinition } from './builder'
import type { AppClient, AppDefinition, InstalledApp } from './installed'

type AppSummary = Omit<InstalledApp, 'state' | 'definition'> & {
  state: string
  definition: unknown
}

export function sameInstallation(app: InstalledApp, current: AppSummary) {
  return (
    current.id === app.id &&
    current.state === 'on' &&
    current.revision === app.revision &&
    current.server === app.server &&
    (current.dm ?? null) === (app.dm ?? null) &&
    current.can_manage === app.can_manage &&
    isRecord(current.definition) &&
    current.definition.id === app.definition.id &&
    isRecord(current.definition.author) &&
    current.definition.author.name === app.definition.author.name
  )
}

export async function currentWorkspace(
  account: AccountSession,
  app: InstalledApp,
  signal: AbortSignal
) {
  const current = await sendTo(
    account,
    ask.call(ops.workspace_app, { path: { app: app.id }, signal })
  )
  return sameInstallation(app, current)
}

function checked(result: AppSummary, server: string | number, expected?: number): InstalledApp {
  const { state } = result
  const match =
    typeof server === 'number'
      ? result.dm === server && !result.server
      : result.server === server && result.dm == null
  if (
    (expected !== undefined && result.id !== expected) ||
    !match ||
    (state !== 'on' && state !== 'paused' && state !== 'removed')
  )
    throw new Error('This workspace belongs to a different server or cannot be opened.')
  return { ...result, state, definition: readAppDefinition(JSON.stringify(result.definition)) }
}

export interface AppList {
  apps: InstalledApp[]
  canManage: boolean
  unsupported: number[]
}

export async function installedApps(
  account: AccountSession,
  server: string | number,
  signal: AbortSignal
): Promise<AppList> {
  const page = await sendTo(
    account,
    typeof server === 'number'
      ? ask.call(ops.dm_apps, { path: { dm: server }, signal })
      : ask.call(ops.workspace_apps, { path: { name: server }, signal })
  )
  const list: AppList = { canManage: page.can_manage, apps: [], unsupported: [] }
  for (const item of page.apps) {
    try {
      list.apps.push(checked(item, server))
    } catch {
      list.unsupported.push(item.id)
    }
  }
  return list
}

type Edit =
  | { state: 'on' | 'paused' }
  | { definition: AppDefinition; confirmation?: string }
  | { rollback: true }

export type Migration = {
  revision: number
  default_records: number
  new_indexes: number
  changes: string[]
  risks: string[]
  confirmation?: string | null
}

// Capture the account once. A queued save must never follow a subsequent
// sign-in or accidentally target an app with the same id on a second site.
export function appClient(account: AccountSession, server: string | number) {
  const lifetime = account.lifetime.sessionMark()
  const request = (signal?: AbortSignal) => {
    if (lifetime.aborted || lifetime !== account.lifetime.sessionMark())
      throw new Error('This session has ended.')
    return signal ? AbortSignal.any([lifetime, signal]) : lifetime
  }
  const records: AppClient = {
    signal: (app, name, values, signal) =>
      sendTo(
        account,
        ask.call(ops.send_app_signal, {
          path: { app },
          body: { name, values },
          signal: request(signal),
        })
      ),
    query: (app, body, signal) =>
      sendTo(account, ask.call(ops.app_query, { path: { app }, body, signal: request(signal) })),
    write: (app, writes, signal) =>
      sendTo(
        account,
        ask.call(ops.app_write, { path: { app }, body: { writes }, signal: request(signal) })
      ),
    docHistory: (app, rec, field, signal) =>
      sendTo(
        account,
        ask.call(ops.doc_versions, { path: { app, rec, field }, signal: request(signal) })
      ),
    docVersion: (app, rec, field, n, signal) =>
      sendTo(
        account,
        ask.call(ops.doc_version, { path: { app, rec, field, n }, signal: request(signal) })
      ),
    docSave: (app, rec, field, version, name, signal) =>
      sendTo(
        account,
        ask.call(ops.doc_save, {
          path: { app, rec, field },
          body: { version, name },
          signal: request(signal),
        })
      ),
    docRestore: (app, rec, field, n, version, signal) =>
      sendTo(
        account,
        ask.call(ops.doc_restore, {
          path: { app, rec, field, n },
          body: { version },
          signal: request(signal),
        })
      ),
    sheetValues: (app, book, field, signal) =>
      sendTo(
        account,
        ask.call(ops.sheet_values, {
          path: { app, book },
          query: { field },
          signal: request(signal),
          timeoutMs: 15000,
        })
      ),
    async sheetExport(app, book, field, signal) {
      const response = await sendTo(
        account,
        ask.call(ops.sheet_export, {
          path: { app, book },
          query: { field, format: 'xlsx' },
          signal: request(signal),
          timeoutMs: 15000,
        })
      )
      return response.blob()
    },
    sheetImport: (app, book, field, version, file, signal) =>
      sendTo(
        account,
        ask.call(ops.sheet_import, {
          path: { app, book },
          query: { field, version },
          body: file.slice(0, file.size, 'application/octet-stream'),
          signal: request(signal),
          timeoutMs: 30000,
        })
      ),
  }
  return {
    records,
    async clearDm() {
      if (typeof server !== 'number') throw new Error('Only available in a DM.')
      await sendTo(
        account,
        ask.call(ops.clear_dm_apps, {
          path: { dm: server },
          body: { confirm: true },
          signal: request(),
        })
      )
    },
    async open(id: number, signal?: AbortSignal) {
      return checked(
        await sendTo(
          account,
          ask.call(ops.open_workspace, { path: { app: id }, signal: request(signal) })
        ),
        server,
        id
      )
    },
    async install(definition: AppDefinition) {
      const body = { definition: { ...definition } }
      const signal = request()
      const call =
        typeof server === 'number'
          ? ask.call(ops.install_dm_app, { path: { dm: server }, body, signal })
          : ask.call(ops.install_workspace, { path: { name: server }, body, signal })
      return checked(await sendTo(account, call), server)
    },
    async migration({ id, revision }: InstalledApp, definition: AppDefinition): Promise<Migration> {
      const preview = await sendTo(
        account,
        ask.call(ops.app_migration, {
          path: { app: id },
          body: { revision, definition: { ...definition } },
          signal: request(),
        })
      )
      if (preview.revision !== revision || (preview.risks.length && !preview.confirmation))
        throw new Error('This update changed. Reopen the app before reviewing it.')
      return preview
    },
    async update({ id, revision }: InstalledApp, patch: Edit) {
      const body =
        'definition' in patch
          ? {
              revision,
              definition: { ...patch.definition },
              ...(patch.confirmation && { confirmation: patch.confirmation }),
            }
          : { revision, ...patch }
      return checked(
        await sendTo(
          account,
          ask.call(ops.update_workspace, { path: { app: id }, body, signal: request() })
        ),
        server,
        id
      )
    },
    async remove({ id, revision }: InstalledApp) {
      await sendTo(
        account,
        ask.call(ops.remove_workspace, {
          path: { app: id },
          query: { revision },
          signal: request(),
        })
      )
    },
  }
}
