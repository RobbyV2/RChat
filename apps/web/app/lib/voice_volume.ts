import { useCallback, useSyncExternalStore } from 'react'
import type { CallPlace } from './client/calls'
import { voiceSelf } from './guest_voice'
import { bool, int, obj } from './schema'
import { defineSetting, readLocal, versioned, writeLocal } from './settings'

export type PlaybackKind = 'voice' | 'screen'
export interface VoiceLevel {
  volume: number
  muted: boolean
}

export const DEFAULT_LEVEL: VoiceLevel = { volume: 100, muted: false }
export const MAX_VOICE_VOLUME = 200
const codec = versioned(
  1,
  obj({ volume: int({ min: 0, max: MAX_VOICE_VOLUME }), muted: bool }),
  value => ({ ...value }),
  DEFAULT_LEVEL
)
const settings = defineSetting({
  scope: 'account',
  key: (
    origin: string,
    listener: string,
    identity: string | null,
    who: string,
    kind: PlaybackKind
  ) => 'rchat_voice_level:' + JSON.stringify([origin, listener, identity, who, kind]),
  ...codec,
})

export function playbackKey(place: CallPlace | null, who: string, kind: PlaybackKind) {
  if (!place || !who) return null
  const { account } = place
  const listener = voiceSelf(account.store.getState())
  if (!listener) return null
  const peer = place.kind === 'p2pRoom' || place.kind === 'p2pDm'
  const identity = peer ? place.app.useP2p.getState().ik : null
  if (peer && !identity) return null
  return settings.key(account.conn, account.conn.origin, listener, identity, who, kind)
}

const changed = new EventTarget()

export const readLevel = (key: string | null) => (key ? readLocal(key) : null)
export const decodeLevel = codec.decode

function watchLevel(key: string | null, listener: () => void) {
  if (!key) return () => {}
  const storage = (event: StorageEvent) => {
    if (event.key === null || event.key === key) listener()
  }
  changed.addEventListener(key, listener)
  window.addEventListener('storage', storage)
  return () => {
    changed.removeEventListener(key, listener)
    window.removeEventListener('storage', storage)
  }
}

export function setLevel(key: string, patch: Partial<VoiceLevel>) {
  const level = { ...codec.decode(readLocal(key)), ...patch }
  if (!Number.isInteger(level.volume) || level.volume < 0 || level.volume > MAX_VOICE_VOLUME)
    return false
  const raw = level.volume === DEFAULT_LEVEL.volume && !level.muted ? null : codec.encode(level)
  if (!writeLocal(key, raw)) return false
  changed.dispatchEvent(new Event(key))
  return true
}

const empty = () => null

export function useVoiceLevel(key: string | null) {
  const watch = useCallback((listener: () => void) => watchLevel(key, listener), [key])
  const read = useCallback(() => readLevel(key), [key])
  return decodeLevel(useSyncExternalStore(watch, read, empty))
}
