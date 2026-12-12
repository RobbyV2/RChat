// The keys a call's media frames are sealed under. A call's key provider implements FrameKeys;
// each sender transform takes its own SenderKeys from forSender, with a fresh random instance.

export type FrameSource = 'audio' | 'camera' | 'screen' | 'screen_audio'

export interface FrameKey {
  id: number
  instance: Uint8Array
  key: CryptoKey
}

export interface SenderKeys {
  current(): FrameKey
  onRotate(cb: () => void): () => void
  // The transceiver or reservation that owns this instance has ended.
  release?(): void
}

export interface FrameKeys {
  forSender(source: FrameSource): SenderKeys
  get(id: number, instance: Uint8Array): CryptoKey | null
  onRotate(cb: () => void): () => void
}

export const INSTANCE_BYTES = 12

// A sender instance: 96 random bits, drawn once per sender transform and never stored.
export const newInstance = (): Uint8Array => crypto.getRandomValues(new Uint8Array(INSTANCE_BYTES))

export const instanceTag = (id: number, instance: Uint8Array) => {
  let out = `${id}:`
  for (const b of instance) out += b.toString(16).padStart(2, '0')
  return out
}

// A mesh leg or relay can close long before the call's key provider does.
// Keep its rotation subscriptions with the connection that needs them.
export function receiverKeys(keys: FrameKeys, guards: Set<() => void>): FrameKeys {
  return {
    forSender: source => keys.forSender(source),
    get: (id, instance) => keys.get(id, instance),
    onRotate: cb => {
      const off = keys.onRotate(cb)
      const release = () => {
        if (guards.delete(release)) off()
      }
      guards.add(release)
      return release
    },
  }
}
