import type { CallClaim } from '../client/calls'
import { handleName, p2pName, personName } from '../names'
import { shownUser } from '../people'
import type { Call } from '../place/call'
import { featureAt, isUnsupported } from '../place/feature'
import { stage as stageFeature } from '../place/stage'
import { remoteUsername } from '../remote/servers'
import type { RemoteVoiceSeat } from '../remote/voice'
import type { CaptionSource } from './live'

type Voice = Pick<CaptionSource, 'who' | 'stream'>

export function captionStage(claim: CallClaim) {
  const { place, account } = claim
  const stages = featureAt(stageFeature, place)
  if (isUnsupported(stages) || claim.remoteVoice) return null
  const channel =
    place.kind === 'hostedServer'
      ? account.store.getState().voice?.channelId
      : place.kind === 'p2pRoom'
        ? place.app.useP2p.getState().voice?.ch
        : null
  return channel === undefined ? null : stages.at(channel === null ? null : String(channel))
}

// Recheck the live seat as well as playback. In particular a track can still
// be live when its speaker has just been muted, demoted or replaced.
export function captionFeed(claim: CallClaim, call: Call) {
  const stage = captionStage(claim)
  if (!stage) return null
  return {
    subscribe: stage.state.subscribe,
    speaker: (who: string) => {
      const user = stage.user(who)
      return stage.state.get().local
        ? p2pName(user.display_name, false)
        : personName(shownUser(user, null))
    },
    allowed: ({ who, stream }: Voice) => {
      const state = call.state.get()
      const seats = stage.state.get()
      const roster = seats.roster(who)
      if (
        !claim.current() ||
        !state.live ||
        !state.connected ||
        !state.can.connect ||
        state.deafened ||
        state.silenced.includes(who) ||
        state.hushedOthers.includes(who) ||
        state.timeouts.some(t => t.who === who && t.until > claim.account.time.now()) ||
        !seats.joined ||
        !seats.self ||
        seats.self === who ||
        !seats.users.includes(seats.self) ||
        !seats.users.includes(who) ||
        seats.silenced.includes(who) ||
        seats.hushed.includes(who) ||
        (seats.mode === 'stage' && (!seats.live || !seats.speakers?.includes(who))) ||
        roster?.muted ||
        roster?.deafened
      )
        return false
      const seat = stage.seat(who, false, true)
      return seat.live?.muted === false && seat.stream === stream
    },
  }
}

// A federated room has a separate RTC manager. Its playback keys include a
// source prefix and a qualified username, which may itself contain a colon.
export function remoteCaptionFeed(claim: CallClaim, seat: RemoteVoiceSeat, host: string) {
  if (claim.remoteVoice?.view !== seat.view) return null
  return {
    subscribe: seat.view.subscribe,
    speaker: (key: string) => handleName(remoteUsername(key.slice(4), host), false),
    allowed: ({ who: key, stream }: Voice) => {
      const { status, users, audio } = seat.view.get()
      const who = key.slice(4)
      if (
        !claim.current() ||
        !key.startsWith('mic:') ||
        status !== 'joined' ||
        audio.deafened ||
        who === seat.me ||
        !users.includes(seat.me) ||
        !users.includes(who) ||
        seat.silenced(who) ||
        seat.rtc.heardMuted(who)
      )
        return false
      const peer = seat.rtc.peer(who)
      return peer?.muted === false && peer.stream === stream
    },
  }
}
