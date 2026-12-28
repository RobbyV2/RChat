// Only selected channels are resolved. The browser does not visit a channel,
// join a server, or watch other servers' message streams on behalf of the feed.
import type { AccountSession } from '../client/session'
import { watchHostedPolicy } from '../client/hosted_policy'
import { client } from '../client/client'
import type { WsEvent } from '../api/gen'
import { built } from '../place/live'
import { currentServer } from '../current_server'
import { canReadChannels, eligibleChannel, loadChannels } from './sources'
import type { Source } from './history'

export async function prepareSources(
  account: AccountSession,
  choices: readonly Source[],
  signal: AbortSignal
) {
  const names = [...new Set(choices.map(s => s.server))]
  const { store } = account
  const mark = account.lifetime.sessionMark()
  const stop = AbortSignal.any([signal, mark])
  const state = store.getState()
  if (stop.aborted || !names.length || !canReadChannels(account)) return
  const missing = names.filter(n => !state.me?.servers.some(s => s.name === n))
  if (missing.length && state.serversMore) await state.ensureServers(missing)
  const next = async () => {
    while (!stop.aborted && account.mode === 'shown') {
      const name = names.shift()
      if (!name) return
      // One inaccessible selection must not prevent a different server loading.
      // The page rechecks every choice and reports which are unavailable.
      try {
        await loadChannels(account, name, stop)
      } catch {
        if (stop.aborted) return
      }
    }
  }
  await Promise.all([next(), next()])
}

// Compare the references that affect access before walking any channel lists.
// Draft changes and activity in an unrelated conversation leave a page alone.
export function channelAccess(account: AccountSession, choices: readonly Source[]) {
  const servers = [...new Set(choices.map(s => s.server))]
  const { store, viewing } = account
  const get = built(
    () => {
      const s = store.getState()
      return [
        canReadChannels(account),
        account.lifetime.sessionMark(),
        account.conn.origin,
        account.mode,
        account.socketAllowed,
        s.me,
        s.token,
        s.guest,
        s.signedOut,
        s.authExpired,
        s.streamer,
        s.policyPending,
        s.blocked,
        s.notifyPrefs,
        s.staffOpen,
        s.staffAsk,
        s.staffShut,
        s.wsStatus,
        s.channelLabelEpoch,
        viewing.useViewing.getState().revision,
        ...servers.flatMap(name => [
          currentServer(s, name),
          s.channelLabelEpochs[name],
          s.onboardingUpdates[name]?.revision,
        ]),
      ]
    },
    () => choices.map(source => ({ source, channel: eligibleChannel(account, source) }))
  )
  return {
    get,
    subscribe(changed: () => void) {
      const off = [
        store.subscribe(changed),
        viewing.useViewing.subscribe(changed),
        client.subscribe(changed),
        watchHostedPolicy(changed),
      ]
      return () => off.forEach(stop => stop())
    },
  }
}

export function channelChange(event: WsEvent, channels: ReadonlySet<number>) {
  switch (event.type) {
    case 'message':
      return event.channel_id !== null &&
        channels.has(event.channel_id) &&
        !event.message.thread_root_id
        ? 'new'
        : null
    case 'message_updated':
    case 'message_published':
    case 'message_unpublished':
    case 'message_deleted':
    case 'messages_deleted':
    case 'media_removed':
    case 'channel_deleted':
    case 'channel_perms_changed':
      return event.channel_id !== null && channels.has(event.channel_id) ? 'invalidate' : null
    case 'channels_perms_changed':
      return event.channel_ids.some(id => channels.has(id)) ? 'invalidate' : null
    default:
      return null
  }
}
