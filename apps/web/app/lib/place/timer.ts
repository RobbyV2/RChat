import type { AccountSession } from '../client/session'
import type { P2pApp } from '../p2p/app/runtime'
import { postTimer, validTimerSetting, type TimerSetting } from '../message_timer'
import { loaded } from '../perms'
import { errorText } from '../slices/ctx'

export type SaveTimer = (key: string, seconds: TimerSetting) => Promise<string | null>

// Settings, the palette and context actions all read current rights at submission.
export const managedTimer =
  (locked: (key: string) => string | null, save: SaveTimer): SaveTimer =>
  async (key, seconds) => {
    const why = locked(key)
    if (why !== null) return why
    if (!validTimerSetting(seconds)) return 'Choose a message timer from the list.'
    return save(key, seconds)
  }

export function hostedTimer(
  account: AccountSession,
  server: string,
  scope: 'role' | 'channel',
  done: () => void
): SaveTimer {
  return async (key, seconds) => {
    const result = await account.store
      .getState()
      .setMessageTimer(server, scope, Number(key), seconds)
    if (!result) done()
    return result
  }
}

export function peerTimer(app: P2pApp, room: string, scope: 'role' | 'channel'): SaveTimer {
  const { p2pServer } = app
  return async (key, seconds) => {
    try {
      const patch = { disappear_seconds: seconds }
      if (scope === 'role') await p2pServer.editRole(room, key, patch, true)
      else await p2pServer.editChannel(room, key, patch, true)
      return null
    } catch (error) {
      return errorText(error)
    }
  }
}

// A composer's estimate, none until the rules are loaded. Only the actual send decides the deadline.
export function previewTimer<Id>(
  channel: { disappear_seconds?: number | null } | undefined,
  roles: readonly { id: Id; disappear_seconds?: number | null }[] | undefined,
  mine: readonly Id[] | undefined
) {
  if (!loaded()) return 0
  return postTimer(
    channel?.disappear_seconds,
    mine ?? [],
    id => roles?.find(r => r.id === id)?.disappear_seconds
  )
}
