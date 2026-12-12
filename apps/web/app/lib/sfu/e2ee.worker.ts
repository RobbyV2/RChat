import { time } from '../platform/time'
import { openParsedFrame, parseFrame, sealFrame, type FrameJob, type ReceiverReply } from './frame'
import { instanceTag, type FrameKey } from './keys'

// The worker side of the frame transforms (run by p2p.worker.ts, the app's one worker script):
// a sender seals every frame, a receiver opens every frame and drops what doesn't open. Plain
// frames never pass either way.

interface Encoded {
  data: ArrayBuffer
  type?: string
  getMetadata?: () => { mimeType?: string }
}

interface Streams {
  readable: ReadableStream<Encoded>
  writable: WritableStream<Encoded>
}

// Video frames keep VP8's payload header readable ahead of the sealed frame, because the RTP
// packetizer reads it, and end with that header's length. The header is sealed too, and the
// receiver takes the frame from the sealed copy only.
const MAX_CLEAR = 10
const isVideo = (f: Encoded) =>
  typeof RTCEncodedVideoFrame !== 'undefined'
    ? f instanceof RTCEncodedVideoFrame
    : f.type !== undefined

export const clearBytes = (f: Encoded): number => {
  if (f.type !== 'key' && f.type !== 'delta') return 0
  const mime = f.getMetadata?.().mimeType?.toLowerCase()
  if (mime && mime !== 'video/vp8') return 0
  return f.type === 'key' ? MAX_CLEAR : 3
}

const hex = (b: Uint8Array) => instanceTag(0, b)
const same = (a: Uint8Array, b: Uint8Array) =>
  a.length === b.length && a.every((x, i) => x === b[i])

// Instances this worker has sealed under. A transform that brings one again is refused.
const seen = new Set<string>()

export const sendFrames = ({ readable, writable }: Streams, port: MessagePort, first: FrameKey) => {
  const initial = first.instance
  const instance = hex(initial)
  if (seen.has(instance)) {
    port.close()
    return false
  }
  seen.add(instance)
  let key: FrameKey | null = first
  let counter = 0n
  port.onmessage = (e: MessageEvent<{ key?: FrameKey | null }>) => {
    const next = e.data.key
    if (next === null || (next && same(next.instance, initial))) key = next
  }
  void readable
    .pipeThrough(
      new TransformStream<Encoded, Encoded>({
        transform: async (frame, out) => {
          const current = key
          if (!current) return
          const c = counter
          counter += 1n
          const sealed = new Uint8Array(await sealFrame(frame.data, current, c))
          if (key !== current) return
          if (isVideo(frame)) {
            const data = new Uint8Array(frame.data)
            const n = Math.min(clearBytes(frame), data.length)
            const both = new Uint8Array(n + sealed.length + 1)
            both.set(data.subarray(0, n))
            both.set(sealed, n)
            both[both.length - 1] = n
            frame.data = both.buffer
          } else frame.data = sealed.buffer
          out.enqueue(frame)
        },
      })
    )
    .pipeTo(writable)
    .catch(() => {})
    .finally(() => port.close())
  return true
}

const CACHE_MAX = 256
// How long a frame under a key the worker hasn't got waits for the page's answer.
const ASK_WAIT_MS = 50

export const receiveFrames = ({ readable, writable }: Streams, port: MessagePort) => {
  const cache = new Map<string, [CryptoKey, number]>()
  // A TransformStream runs one transform at a time. A key request either gets
  // this frame an answer or expires before the next frame is processed.
  let waiting: { tag: string; finish(): void } | null = null
  const ask = (tag: string, id: number, instance: Uint8Array) =>
    new Promise<void>(resolve => {
      const finish = () => {
        if (waiting?.finish !== finish) return
        waiting = null
        cancel()
        resolve()
      }
      const cancel = time().after(ASK_WAIT_MS, finish)
      waiting = { tag, finish }
      port.postMessage({ need: [id, instance] })
    })
  port.onmessage = (e: MessageEvent<ReceiverReply>) => {
    const { keys, flush } = e.data
    const old = flush ? new Map(cache) : cache
    if (flush) cache.clear()
    for (const [id, instance, key, ref] of keys) {
      const tag = instanceTag(id, instance)
      if (waiting?.tag === tag) waiting.finish()
      if (!key) {
        cache.delete(tag)
        continue
      }
      const had = old.get(tag)
      cache.delete(tag)
      cache.set(tag, had && had[1] === ref ? had : [key, ref])
      if (cache.size > CACHE_MAX) cache.delete(cache.keys().next().value as string)
    }
  }
  void readable
    .pipeThrough(
      new TransformStream<Encoded, Encoded>({
        transform: async (frame, out) => {
          let data = new Uint8Array(frame.data)
          if (isVideo(frame)) {
            const n = data.length ? data[data.length - 1] : MAX_CLEAR + 1
            if (n > MAX_CLEAR || n + 1 > data.length) return
            data = data.subarray(n, data.length - 1)
          }
          const head = parseFrame(data)
          if (!head) return
          const tag = instanceTag(head.id, head.instance)
          if (!cache.has(tag)) await ask(tag, head.id, head.instance)
          const key = cache.get(tag)?.[0]
          if (!key) return
          const plain = await openParsedFrame(head, key)
          if (!plain || cache.get(tag)?.[0] !== key) return
          frame.data = plain
          out.enqueue(frame)
        },
      })
    )
    .pipeTo(writable)
    .catch(() => {})
    .finally(() => {
      waiting?.finish()
      cache.clear()
      port.onmessage = null
      port.close()
    })
}

export const runFrameJob = (job: FrameJob, streams: Streams) =>
  job.sframe === 'send'
    ? sendFrames(streams, job.port, job.key)
    : (receiveFrames(streams, job.port), true)

// RTCRtpScriptTransform hands the worker its streams and the job as `rtctransform` events.
export interface TransformEvent {
  transformer: Streams & { options?: unknown }
}

export const isFrameJob = (m: unknown): m is FrameJob & Partial<Streams> =>
  typeof m === 'object' && m !== null && 'sframe' in m

export const onTransform = (e: TransformEvent) => {
  const job = e.transformer.options
  if (isFrameJob(job)) runFrameJob(job, e.transformer)
}
