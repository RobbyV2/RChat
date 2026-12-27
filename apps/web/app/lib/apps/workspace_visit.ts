import { refusalOf } from '../api_errors'
import type { AccountSession } from '../client/session'
import { viewingKey, type ViewingTarget } from '../viewing'
import { currentWorkspace, sameInstallation, type appClient } from './client'
import type { InstalledApp } from './installed'
import { recordViewer } from './record_tools'

export function workspaceTarget(
  owner: AccountSession,
  username: string,
  { server, dm, id, revision, definition }: InstalledApp
): ViewingTarget {
  return {
    kind: 'app',
    name: definition.name,
    author: definition.author.name,
    sensitive: false,
    key: viewingKey(
      username,
      ['workspace', server, dm ?? 0, id, definition.id, definition.author.name, revision],
      owner.conn
    ),
  }
}

// A list click, a server shortcut and a newly saved definition all enter here.
// Only metadata is available until the local choice AND a fresh open succeed.
export function visitWorkspace(
  owner: AccountSession,
  app: InstalledApp,
  client: Pick<ReturnType<typeof appClient>, 'open'>,
  ready: (target: ViewingTarget) => void,
  exit: (error?: string) => void
) {
  const { viewing, store } = owner
  const session = owner.lifetime.sessionMark()
  const origin = owner.conn.origin
  const viewer = () => recordViewer(store.getState(), app, owner.time.now())
  const username = viewer()
  const target = workspaceTarget(owner, username ?? '', app)
  const controller = new AbortController()
  const { signal } = controller
  let approved = false
  let checking = false
  let opened = false
  const valid = () =>
    !!username &&
    owner.mode === 'shown' &&
    owner.conn.origin === origin &&
    session === owner.lifetime.sessionMark() &&
    !session.aborted &&
    viewer() === username &&
    (!approved || !!viewing.canView(target))

  function close() {
    if (signal.aborted) return
    controller.abort()
    session.removeEventListener('abort', guard)
    offViewing()
    offAccount()
    viewing.cancelViewing(target)
    viewing.leaveAppVisit(target)
  }
  function leave(error?: string) {
    if (signal.aborted) return
    close()
    exit(error)
  }
  const guard = () => {
    if (!valid()) leave()
  }
  const offViewing = viewing.useViewing.subscribe(guard)
  const offAccount = store.subscribe(guard)
  session.addEventListener('abort', guard, { once: true })

  async function refresh() {
    if (signal.aborted || !approved || checking) return
    if (!valid()) return leave()
    checking = true
    try {
      const current = opened
        ? await currentWorkspace(owner, app, signal)
        : sameInstallation(app, await client.open(app.id, signal))
      if (signal.aborted || !valid()) return leave()
      if (!current) return leave('This app changed. Review it again before opening.')
      if (!opened) {
        opened = true
        ready(target)
      }
    } catch (error) {
      // A temporary interruption should not destroy an open editor's draft.
      const transient = ['offline', 'unavailable', 'rate', 'capacity'].includes(
        refusalOf(error).kind
      )
      if (!opened || !transient)
        leave('Could not open this app. Refresh the app list and try again.')
    } finally {
      checking = false
    }
  }

  async function start() {
    if (!valid() || !(await viewing.requestViewing(target))) return leave()
    approved = true
    await refresh()
  }
  void start()
  return { close, refresh }
}
