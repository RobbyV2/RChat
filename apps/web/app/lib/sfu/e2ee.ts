import { instanceTag, type FrameKeys, type SenderKeys } from './keys'
import type { FrameJob, ReceiverReply } from './frame'
export {
  FRAME_VERSION,
  REPLAY_WINDOW,
  varint,
  readVarint,
  frameHeader,
  frameNonce,
  parseFrame,
  sealFrame,
  openFrame,
  type FrameJob,
  type ReceiverReply,
} from './frame'

interface EncodedStreams {
  readable: ReadableStream
  writable: WritableStream
}
type Legacy = { createEncodedStreams?: () => EncodedStreams }

const scriptTransform = () =>
  typeof RTCRtpScriptTransform === 'undefined' ? null : RTCRtpScriptTransform

const legacyStreams = () =>
  typeof RTCRtpSender !== 'undefined' &&
  typeof (RTCRtpSender.prototype as Legacy).createEncodedStreams === 'function'

export const e2eeSupported = (): boolean =>
  typeof Worker !== 'undefined' && (scriptTransform() !== null || legacyStreams())

// Whether this device seals the frames of a call on its own keys: with script transforms only, so
// a link it leaves plain is made without Chromium's older encoded streams.
export const framesSealable = (): boolean =>
  typeof Worker !== 'undefined' && scriptTransform() !== null

// What a peer connection needs at creation so its frames can be transformed: Chromium's older
// encoded streams only work on connections made with this flag.
export const frameConfig = (): RTCConfiguration =>
  scriptTransform() === null && legacyStreams()
    ? ({ encodedInsertableStreams: true } as RTCConfiguration)
    : {}

let transformWorker: Worker | null = null
const frameWorker = () =>
  (transformWorker ??= new Worker(new URL('../p2p/p2p.worker.ts', import.meta.url), {
    type: 'module',
  }))

// Ends the transform worker; the next protected sender or receiver starts a new one.
export const endFrameWorker = () => {
  transformWorker?.terminate()
  transformWorker = null
}

const attach = (target: RTCRtpSender | RTCRtpReceiver, job: FrameJob, transfer: Transferable[]) => {
  const Script = scriptTransform()
  if (Script) {
    target.transform = new Script(frameWorker(), job, transfer)
    return
  }
  const streams = (target as Legacy).createEncodedStreams?.()
  if (!streams) throw new Error('Encoded transforms are not supported')
  frameWorker().postMessage({ ...job, ...streams }, [
    ...transfer,
    streams.readable as unknown as Transferable,
    streams.writable as unknown as Transferable,
  ])
}

const attached = new WeakSet<SenderKeys>()

// Seals every frame `s` sends under `keys`, from now on. One SenderKeys feeds one transform.
export function protectSender(s: RTCRtpSender, keys: SenderKeys): () => void {
  if (attached.has(keys)) throw new Error('These sender keys are already attached')
  attached.add(keys)
  const { port1, port2 } = new MessageChannel()
  try {
    attach(s, { sframe: 'send', port: port2, key: keys.current() }, [port2])
    const off = keys.onRotate(() => {
      let key
      try {
        key = keys.current()
      } catch {
        // The group no longer has a sending key for this device.
        key = null
      }
      port1.postMessage({ key })
    })
    return () => {
      off()
      keys.release?.()
      port1.close()
    }
  } catch (error) {
    keys.release?.()
    port1.close()
    port2.close()
    throw error
  }
}

const ASKED_MAX = 64

// Opens every frame `r` receives with `keys`, dropping those that don't open. The worker asks
// for each key id and instance it meets; after a rotation every asked pair is answered again.
// Attach it before the receiver's first frame (when the transceiver is made, or in `ontrack`):
// Chromium never hands a script transform the frames of a receiver that already runs.
export function protectReceiver(r: RTCRtpReceiver, keys: FrameKeys): () => void {
  const { port1, port2 } = new MessageChannel()
  const asked = new Map<string, [number, Uint8Array]>()
  const refs = new WeakMap<CryptoKey, number>()
  let next = 1
  const ref = (k: CryptoKey | null) => {
    if (!k) return 0
    let n = refs.get(k)
    if (!n) refs.set(k, (n = next++))
    return n
  }
  const answer = ([id, instance]: [number, Uint8Array]): ReceiverReply['keys'][number] => {
    const k = keys.get(id, instance)
    return [id, instance, k, ref(k)]
  }
  port1.onmessage = (e: MessageEvent<{ need?: [number, Uint8Array] }>) => {
    const need = e.data.need
    if (!need) return
    const tag = instanceTag(need[0], need[1])
    asked.delete(tag)
    asked.set(tag, need)
    if (asked.size > ASKED_MAX) asked.delete(asked.keys().next().value as string)
    port1.postMessage({ keys: [answer(need)] } satisfies ReceiverReply)
  }
  const off = keys.onRotate(() =>
    port1.postMessage({
      keys: [...asked.values()].map(answer),
      flush: true,
    } satisfies ReceiverReply)
  )
  try {
    attach(r, { sframe: 'receive', port: port2 }, [port2])
    return () => {
      off()
      port1.close()
    }
  } catch (error) {
    off()
    port1.close()
    port2.close()
    throw error
  }
}
