import type { VoiceStageState } from './api/gen'
import type { RChatState } from './store_types'
import type { HostedServer } from './place/place'

export const STAGE_SIGN_IN = 'Sign in to listen'

// The guest voice switches still apply to ordinary, open rooms.
export function guestStageOff(
  s: Pick<RChatState, 'guest' | 'me' | 'voiceStage'>,
  channel: number | null
) {
  if (channel === null || !s.guest || s.me) return null
  const stage = s.voiceStage[channel]
  return stage?.live && stage.mode === 'stage' ? STAGE_SIGN_IN : null
}

export function stageRestriction(stage: VoiceStageState | undefined, user: string) {
  if (stage?.muted.includes(user)) return 'moderator'
  if (!stage?.live || stage.mode !== 'stage') return null
  return stage.speakers.includes(user) ? null : 'audience'
}

// A socket can hold the live state before the channel list is loaded.
// A public topic still needs a current, locally visible room on this account.
export function liveStage(place: HostedServer, id: number) {
  const { account, server } = place
  const s = account.store.getState()
  const stage = s.voiceStage[id]
  if (
    !stage?.live ||
    stage.mode !== 'stage' ||
    (s.voiceServers[id] && s.voiceServers[id] !== server) ||
    !s.servers[server]?.channels.some(c => c.id === id && c.kind === 'voice')
  )
    return null
  const target = account.viewing.instanceTarget(s, server, id)
  return target && account.viewing.canView(target) ? stage : null
}
