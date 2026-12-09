// Staff's menu of a guest in the voice of a server or a P2P server: on the guest's tile and
// sidebar row.

import { Mic, MicOff, PhoneOff } from 'lucide-react'
import { guestVoiceActions, isGuestName } from '../guest_voice'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { guestIdOf } from '../p2p/voice_guests'
import { myPerms } from '../selectors'
import type { Action, ActionCtx } from './types'

// What the reader may do to the guest now; a row without its entry isn't offered.
interface GuestAt {
  mute: (() => void) | null
  unmute: (() => void) | null
  disconnect: (() => void) | null
}

const guestOf = (ctx: ActionCtx): GuestAt | null => {
  const t = ctx.target
  if (t.kind === 'voice_guest') {
    if (!isGuestName(t.name)) return null
    const store = () => ctx.acct.store.getState()
    const hushed = Object.values(ctx.s.voiceHushed).some(l => l.includes(t.name))
    const may = guestVoiceActions(t.name, myPerms(ctx.s, t.server), hushed)
    return {
      mute: may.includes('mute') ? () => void store().muteGuest(t.server, t.name, true) : null,
      unmute: may.includes('unmute')
        ? () => void store().muteGuest(t.server, t.name, false)
        : null,
      disconnect: may.includes('disconnect')
        ? () => void store().disconnectGuest(t.server, t.name)
        : null,
    }
  }
  if (t.kind === 'p2p_voice_guest' && ctx.identity) {
    // Timeout members mutes the guest for everyone, Kick takes it out of voice.
    const app = ctx.identity
    const g = guestIdOf(t.name)
    const seat = Object.values(t.v.voice)
      .flat()
      .find(u => u.ik === t.name)
    if (g === null || !seat) return null
    const room = t.v.id
    const toastWhy = (why: string | null | undefined) => {
      if (why) app.p2pHost.toast(why)
    }
    const hushes = viewCan(t.v, P.TimeoutMembers)
    const hushed = seat.hushed === true
    const mute = (on: boolean) => () => void app.p2pServer.muteVoiceGuest(room, g, on).then(toastWhy)
    return {
      mute: hushes && !hushed ? mute(true) : null,
      unmute: hushes && hushed ? mute(false) : null,
      disconnect: viewCan(t.v, P.Kick)
        ? () => void app.p2pServer.disconnectVoiceGuest(room, g).then(toastWhy)
        : null,
    }
  }
  return null
}

const row = (pick: (at: GuestAt) => (() => void) | null): Pick<Action, 'available' | 'run'> => ({
  available: ctx => {
    const at = guestOf(ctx)
    return !!at && pick(at) !== null
  },
  run: ctx => {
    const at = guestOf(ctx)
    if (at) pick(at)?.()
  },
})

const onGuest = { scope: 'voice', targets: ['voice_guest', 'p2p_voice_guest'] } as const

export const guestVoiceMenuActions: Action[] = [
  {
    id: 'voice_guest_mute',
    title: 'Mute for everyone',
    subtitle: () => 'Stays muted for up to 24 hours',
    wrap: true,
    icon: MicOff,
    ...onGuest,
    order: 100,
    ...row(at => at.mute),
  },
  {
    id: 'voice_guest_unmute',
    title: 'Unmute for everyone',
    icon: Mic,
    ...onGuest,
    order: 100,
    ...row(at => at.unmute),
  },
  {
    id: 'voice_guest_disconnect',
    title: 'Disconnect',
    subtitle: () => "Can't rejoin voice here for 10 minutes",
    wrap: true,
    danger: true,
    icon: PhoneOff,
    ...onGuest,
    order: 110,
    ...row(at => at.disconnect),
  },
]
