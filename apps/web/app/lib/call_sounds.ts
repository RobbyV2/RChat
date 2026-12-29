import { CallPlayer, type CallCue, type ControlCue } from './call_samples'
import { claimApp, type CallClaim, type CallGuard } from './client/calls'
import type { AccountSession } from './client/session'
import type { Cancel } from './clock'
import { voiceSelf } from './guest_voice'
import { micGate } from './mic_gate'
import { allowsAlert, pingToast, resolve, type NotifyScope } from './notify'
import type { P2pApp } from './p2p/app/runtime'
import { cell } from './place/live'
import { desktopInfo, inShell, watchTray } from './platform/desktop'
import { bool, int, obj } from './schema'
import { defineSetting, versioned } from './settings'
import type { VoiceDevices } from './voice_devices'

const defaults = { incoming: true, calls: true, people: true, volume: 80 }
export type CallSoundPrefs = typeof defaults
const setting = defineSetting({
  scope: 'device',
  key: () => 'rchat_call_sounds',
  ...versioned(
    1,
    obj({ incoming: bool, calls: bool, people: bool, volume: int({ min: 0, max: 100 }) }),
    value => ({ ...value }),
    defaults
  ),
})
export const soundPrefs = cell(defaults)
export function saveSounds(patch: Partial<CallSoundPrefs>) {
  const next = { ...soundPrefs.get(), ...patch }
  soundPrefs.set(next)
  return setting.write(next)
}

function audible(account: AccountSession, scope: NotifyScope | null, incoming = false) {
  const { notifyPrefs } = account.store.getState()
  const now = account.time.now()
  return (
    allowsAlert(notifyPrefs, incoming ? 'calls' : null, now) &&
    (!scope || pingToast(resolve(notifyPrefs, scope, now)))
  )
}

// A local control reports the choice it accepted. Reading mute changes from the
// roster would also play on stage moderation, reconnects and the reset on leave.
type ControlSource = AccountSession | NonNullable<CallClaim['remoteVoice']>['view']
const controls = new WeakMap<ControlSource, (sound: ControlCue) => void>()
export const callControl = (source: ControlSource, sound: ControlCue) =>
  controls.get(source)?.(sound)

// Several keys can hold push-to-mute at once. The separate push-to-talk setting
// owns its gate sounds, including the configurable delay on release.
export function watchPushMute(muted: () => boolean, play: (muted: boolean) => void) {
  let held = micGate.holding('mute')
  return micGate.subscribe(() => {
    const next = micGate.holding('mute')
    if (next === held) return
    held = next
    if (micGate.settings().mode === 'activity' && !micGate.recordingKeys() && !muted()) play(next)
  })
}

let trayMuted = inShell() && !!desktopInfo()

// Guest seats in published rooms and embedded widgets own their media outside
// the call guard. The widget has no settings host, so read the device preference.
export class GuestMicSounds {
  private player?: CallPlayer

  change(devices: VoiceDevices, muted: boolean, account?: AccountSession) {
    this.close()
    const prefs = account ? soundPrefs.get() : setting.read()
    if (trayMuted || !prefs.calls || !prefs.volume) return
    if (account && (account.store.getState().selfAudio.deafened || !audible(account, null))) return
    this.player = new CallPlayer(devices)
    this.player.play(muted ? 'mute' : 'unmute', prefs.volume)
  }

  close() {
    this.player?.close()
    this.player = undefined
  }
}

// One active tab delivers hosted alerts. P2P calls already run in one tab per identity.
// Ask again when a mute, a quiet-hours boundary or another tab taking over changes the answer.
export function canRing(account: AccountSession, peer: P2pApp | null, owner: CallClaim | null) {
  const { call, me, blocked, selfAudio } = account.store.getState()
  if (!me || selfAudio.deafened) return false
  const place = owner?.place
  if (peer) {
    const p = peer.useP2p.getState()
    return !!(
      p.call?.dir === 'in' &&
      p.call.state === 'ringing' &&
      !p.callAccepting &&
      !p.callQuiet &&
      !(place?.kind === 'p2pDm' && place.app === peer && place.room === p.call.room) &&
      audible(account, { kind: 'p2p', room: p.call.room }, true)
    )
  }
  return !!(
    call?.state === 'ringing' &&
    call.from !== me.username &&
    call.dmUsers.includes(me.username) &&
    !blocked[call.from] &&
    !(place?.kind === 'hostedDm' && place.account === account && place.dmId === call.dmId) &&
    account.deliveryLock.holds(account.conn.origin, me.username) &&
    audible(account, { kind: 'dm', id: call.dmId }, true)
  )
}

interface Ring {
  account: AccountSession
  peer: P2pApp | null
}
const cards = cell<Ring[]>([])

// Ignoring a card only dismisses it on this device. Keep sound tied to that lifetime.
export function ringWhileShown(account: AccountSession, peer: P2pApp | null) {
  const card = { account, peer }
  cards.set(all => [...all, card])
  return () => cards.set(all => all.filter(r => r !== card))
}

// The guard claims a call before microphone permission or the first roster. Wait for
// confirmation, then compare identities, never media streams (sharing, mute, reconnect).
export function watchCallCues(
  calls: CallGuard,
  cue: (account: AccountSession, sound: CallCue) => void,
  onDeafen: (deafened: boolean) => void
) {
  let current: CallClaim | null = null
  let detach: Cancel | undefined
  const follow = () => {
    const claim = calls.current()
    if (current === claim) return
    detach?.()
    detach = undefined
    current = claim
    if (!claim) return onDeafen(false)
    const { account, place, remoteVoice } = claim
    const peer = claimApp(claim)
    let scope: NotifyScope | null = null
    let joined = false
    let outgoing = false
    let deafened = false
    let roster: readonly unknown[] | undefined
    let people = new Set<string>()
    const play = (sample: CallCue) => {
      // Confirm deafen once, then silence everything until the listener returns.
      if ((!deafened || sample === 'deafen') && audible(account, scope)) cue(account, sample)
    }
    let initial = true
    const join = () => {
      if (joined) return
      joined = true
      if (!initial) play('join')
    }
    const channel = (
      users: readonly (string | { ik: string })[] | undefined,
      me: string | null
    ) => {
      if (!users || !me || users === roster) return
      const next = new Set(users.map(user => (typeof user === 'string' ? user : user.ik)))
      if (!next.delete(me)) return
      roster = users
      const before = people
      people = next
      if (!joined) return join()
      // Coalesce bulk changes into one cue. Never announce the initial occupants.
      if ([...next].some(id => !before.has(id))) play('arrival')
      else if (next.size < before.size) play('departure')
    }
    const update = () => {
      const s = account.store.getState()
      const remote = remoteVoice?.view.get()
      // RemoteVoiceSeat resets its audio before releasing the call. Preserve the
      // last listening state for the leave cue.
      if (remote?.status === 'idle') return
      const quiet = remote?.audio.deafened ?? s.selfAudio.deafened
      if (quiet !== deafened || initial) onDeafen(quiet)
      deafened = quiet
      if (remoteVoice && remote) {
        if (remote.status === 'joined') channel(remote.users, remoteVoice.me)
        return
      }
      switch (place.kind) {
        case 'hostedServer': {
          if (s.voice?.server !== place.server) return
          const id = s.voice.channelId
          scope = { kind: 'channel', server: place.server, id }
          return channel(s.voiceUsers[id], voiceSelf(s))
        }
        case 'hostedDm':
          if (s.call?.dmId !== place.dmId) return
          scope = { kind: 'dm', id: place.dmId }
          if (s.call.from === s.me?.username) outgoing = true
          if (s.call.state === 'active') join()
          return
        case 'p2pRoom': {
          const p = place.app.useP2p.getState()
          if (p.voice?.room !== place.room || !place.app.callRtc.active()) return
          const ch = p.voice.ch
          scope = { kind: 'p2pc', room: place.room, ch }
          return channel(p.servers[place.room]?.voice[ch], p.me)
        }
        case 'p2pDm': {
          const { call } = place.app.useP2p.getState()
          if (call?.room !== place.room) return
          scope = { kind: 'p2p', room: place.room }
          if (call.dir === 'out' && place.app.callRtc.active()) outgoing = true
          if (call.state === 'active') join()
          return
        }
      }
    }
    const source = remoteVoice?.view ?? account
    const control = (sound: ControlCue) => {
      if (claim.current() && (joined || outgoing)) play(sound)
    }
    controls.set(source, control)
    const stops = [
      account.store.subscribe(update),
      peer?.useP2p.subscribe(update),
      remoteVoice?.view.subscribe(update),
      watchPushMute(
        () => {
          if (remoteVoice) return remoteVoice.view.get().audio.muted
          const { selfAudio, call } = account.store.getState()
          // A timeout or a moderator can keep the actual mic closed despite the local switch.
          const media = peer?.callRtc ?? (call?.kind === 'p2p' ? account.files : account.rtc)
          return selfAudio.muted || media.muted
        },
        muted => control(muted ? 'mute' : 'unmute')
      ),
    ]
    detach = () => {
      if (controls.get(source) === control) controls.delete(source)
      stops.forEach(stop => stop?.())
      if (claim.current() || (!joined && !outgoing)) return
      if (place.kind === 'hostedDm' || place.kind === 'p2pDm') play('ended')
      else play('leave')
    }
    update()
    initial = false
  }
  const off = calls.subscribe(follow)
  follow()
  return () => {
    off()
    detach?.()
    detach = undefined
  }
}

export function watchCallSounds(calls: CallGuard) {
  const desktop = inShell() && !!desktopInfo()
  trayMuted = desktop
  let deafened = false
  let cue: { category: 'calls' | 'people'; player: CallPlayer } | undefined
  let lastCueAt = -Infinity
  let ring: { card: Ring; player: CallPlayer } | undefined
  let unwatch: Cancel[] = []
  const refresh = () => {
    const prefs = soundPrefs.get()
    const quiet = trayMuted || deafened || !prefs.volume
    if (cue) {
      if (quiet || !prefs[cue.category]) cue.player.close()
      else cue.player.volume(prefs.volume)
    }
    const card =
      !quiet && prefs.incoming
        ? cards.get().find(c => canRing(c.account, c.peer, calls.current()))
        : undefined
    if (ring?.card === card) return ring?.player.volume(prefs.volume)
    ring?.player.close()
    ring = undefined
    if (card) {
      const player = new CallPlayer(card.account.voiceDevices)
      ring = { card, player }
      player.play('incoming', prefs.volume, true)
    }
  }
  const watchCards = () => {
    unwatch.forEach(stop => stop())
    unwatch = []
    for (const { account, peer } of cards.get()) {
      unwatch.push(
        account.deliveryLock.subscribe(refresh),
        account.store.subscribe((s, was) => {
          if (
            s.call !== was.call ||
            s.notifyPrefs !== was.notifyPrefs ||
            s.blocked !== was.blocked ||
            s.selfAudio !== was.selfAudio ||
            s.me !== was.me
          )
            refresh()
        }),
        account.time.every(1000, refresh)
      )
      if (peer) unwatch.push(peer.useP2p.subscribe(refresh))
    }
    refresh()
  }
  const load = () => soundPrefs.set(setting.read())
  const storage = (event: StorageEvent) => {
    if (!event.key || event.key === setting.key()) load()
  }
  load()
  const off = [
    watchCallCues(
      calls,
      (account, sound) => {
        const prefs = soundPrefs.get()
        const category = sound === 'arrival' || sound === 'departure' ? 'people' : 'calls'
        if (trayMuted || !prefs.volume || !prefs[category]) return
        // A flurry of individual roster updates should sound like a single change.
        const now = account.time.elapsed()
        if (category === 'people' && now - lastCueAt < 350) return
        lastCueAt = now
        cue?.player.close()
        const player = new CallPlayer(account.voiceDevices)
        cue = { category, player }
        player.play(sound, prefs.volume)
      },
      quiet => {
        deafened = quiet
        refresh()
      }
    ),
    cards.subscribe(watchCards),
    soundPrefs.subscribe(refresh),
  ]
  if (desktop)
    off.push(
      watchTray(
        tray => {
          trayMuted = tray.muted
          refresh()
        },
        () => {}
      )
    )
  window.addEventListener('storage', storage)
  watchCards()
  return () => {
    off.forEach(stop => stop())
    unwatch.forEach(stop => stop())
    window.removeEventListener('storage', storage)
    ring?.player.close()
    cue?.player.close()
  }
}
