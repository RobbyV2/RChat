// Only an explicit user action sends a request. The device keeps an opaque
// block and its deadline. The instance checks the block and current read
// permission each time, without a plaintext cache or a fallback download.
import type { Op } from './api/ops'
import { ask, ops, sendTo } from './asks'
import type { AccountSession } from './client/session'
import type { Time } from './clock'
import { hex } from './e2ee/bytes'
import { ownerOf, pinSpace } from './offline/owner'
import { blobs, type BlobStore } from './platform'
import { digestHex } from './sha256'
import { NEUTRAL_TYPE } from './sniff'
import type { Message } from './types'

const MAX = 1024 * 1024
const LIFETIME = 12 * 3600 * 1000
const WRAPPED_END = 16 + 40 + 46
const expired = () => new Error('This device copy is no longer available.')
const failed = () => new Error('The site could not verify this device copy.')
const protectedFile = () => new Error('A personal device and a live session are required.')
const timers = new Map<string, () => void>()
const sessions = new WeakMap<AbortSignal, Set<string>>()

export interface PinFile {
  id: string
  message: number
  size: number
  expires: number | null
}

// A hidden, forwarded or disappearing file must not acquire a new copy.
// The server independently checks all of these against its own rows.
export function pinFile(m: Message, username: string, now: number): PinFile | null {
  const f = m.media
  if (
    !f ||
    f.kind !== 'server' ||
    f.removed ||
    f.spoiler ||
    m.kind !== 'user' ||
    m.e2ee ||
    m.unreadable ||
    m.forward ||
    m.follow ||
    m.webhook ||
    m.expires_at != null ||
    m.author.username !== username ||
    !Number.isSafeInteger(m.id) ||
    m.id < 1 ||
    !/^[0-9a-f]{32}$/.test(f.id) ||
    !f.size ||
    !Number.isSafeInteger(f.size) ||
    f.size < 1 ||
    f.size > 960 * 1024 ||
    (f.expires_at != null && (!Number.isSafeInteger(f.expires_at) || f.expires_at * 1000 <= now))
  )
    return null
  return { id: f.id, message: m.id, size: f.size, expires: f.expires_at }
}

// Only fixed, generated operations can receive a device block. Never follow
// a redirect, even for the POST that sends ciphertext back to the instance.
export function devicePin(account: AccountSession, file: PinFile) {
  const binding = ownerOf(account)
  const token = account.store.getState().token
  if (!binding || !token) throw protectedFile()
  const { owner } = binding
  const prefix = pinSpace(owner)
  const { signal } = owner
  const store = blobs()
  const valid = () => {
    const current = ownerOf(account)?.owner
    const state = account.store.getState()
    return (
      !signal.aborted &&
      current?.signal === signal &&
      current.origin === owner.origin &&
      current.username === owner.username &&
      current.instance === owner.instance &&
      current.device === owner.device &&
      !state.authExpired &&
      token.same(state.token) &&
      account.mode === 'shown'
    )
  }
  if (!valid()) throw protectedFile()
  const scopes = sessions.get(signal) ?? new Set<string>()
  if (!scopes.has(prefix)) {
    scopes.add(prefix)
    sessions.set(signal, scopes)
    signal.addEventListener(
      'abort',
      () => {
        for (const [key, cancel] of timers) {
          if (key.startsWith(prefix)) {
            cancel()
            timers.delete(key)
          }
        }
        void store.clear(prefix).catch(() => {})
      },
      { once: true }
    )
  }
  const send = (
    op: Op<unknown, unknown, unknown, unknown, boolean>,
    pin: string,
    data?: Blob | { message: number; consent: true }
  ) =>
    sendTo(
      account,
      ask.sendOperation(op, op.path.replace('{id}', file.id).replace('{pin}', pin), data, {
        signal,
        redirect: 'error',
        cookies: 'omit',
        cache: 'no-store',
        referrerPolicy: 'no-referrer',
        retry: false,
        timeoutMs: 30_000,
      })
    )
  return pinActions(store, account.time, prefix, file, valid, {
    create: () => send(ops.pin_device_media, '', { message: file.message, consent: true }),
    open: (pin, block) => send(ops.open_device_media, pin, block),
    remove: pin => send(ops.remove_device_media, pin),
  })
}

interface Requests {
  create(): Promise<Response>
  open(pin: string, block: Blob): Promise<Response>
  remove(pin: string): Promise<Response>
}

async function binary(response: Response, max: number, check: () => void) {
  if (
    response.status !== 200 ||
    response.redirected ||
    response.headers.get('content-type') !== NEUTRAL_TYPE ||
    Number(response.headers.get('content-length')) > max ||
    !response.body
  ) {
    await response.body?.cancel().catch(() => {})
    if (response.status === 409)
      throw new Error('This site needs encryption keys for device copies.')
    if (response.status === 413) throw new Error('This file is too large for a device copy.')
    if (response.status === 403 || response.status === 404)
      throw new Error('This site or conversation does not allow a device copy of this file.')
    throw failed()
  }
  const stream = response.body.getReader()
  const bytes = new Uint8Array(max)
  let received = 0
  try {
    for (;;) {
      const part = await stream.read()
      check()
      if (part.done) break
      if (part.value.length > max - received) throw failed()
      bytes.set(part.value, received)
      received += part.value.length
    }
  } catch (error) {
    await stream.cancel().catch(() => {})
    throw error
  } finally {
    stream.releaseLock()
  }
  return bytes.subarray(0, received)
}

// The pin and record header precede the padded FileKey bytes. Reject even
// successful JSON, HTML, plaintext and truncated responses before storage.
async function handle(block: Blob, size: number) {
  const sealed = 1 + Math.ceil(size / 65_536) * 65_552
  const exponent = Math.floor(Math.log2(sealed))
  const step = 2 ** (exponent - Math.floor(Math.log2(exponent)) - 1)
  const padded = Math.ceil(sealed / step) * step
  if (block.size !== WRAPPED_END + padded || block.size > MAX) throw failed()
  const head = new Uint8Array(await block.slice(0, WRAPPED_END + 1).arrayBuffer())
  if (head[16] !== 0x52 || head[17] !== 1 || head[WRAPPED_END] !== 2) throw failed()
  return hex(head.subarray(0, 16))
}

export function pinActions(
  store: BlobStore,
  clock: Time,
  prefix: string,
  file: PinFile,
  valid: () => boolean,
  requests: Requests
) {
  if (
    !/^[0-9a-f]{32}$/.test(file.id) ||
    !Number.isSafeInteger(file.size) ||
    file.size < 1 ||
    file.size > 960 * 1024
  )
    throw failed()
  const key = prefix + digestHex(new TextEncoder().encode(JSON.stringify([file.message, file.id])))
  const live = () => valid() && (file.expires === null || file.expires * 1000 > clock.now())
  const check = () => {
    if (!live()) throw expired()
  }
  const drop = async () => {
    timers.get(key)?.()
    timers.delete(key)
    await store.remove(key)
  }
  const schedule = (until: number) => {
    timers.get(key)?.()
    const cancel = clock.after(Math.max(0, until - clock.now()), () => {
      if (timers.get(key) === cancel) void drop().catch(() => {})
    })
    timers.set(key, cancel)
  }
  async function load() {
    check()
    const stored = await store.get(key)
    check()
    if (!stored) return null
    try {
      const local = new DataView(await stored.slice(0, 8).arrayBuffer()).getFloat64(0)
      const until = Math.min(local, file.expires === null ? Infinity : file.expires * 1000)
      if (
        !Number.isSafeInteger(until) ||
        until <= clock.now() ||
        until > clock.now() + LIFETIME ||
        stored.size > 8 + MAX
      )
        throw expired()
      const block = stored.slice(8, stored.size, NEUTRAL_TYPE)
      const pin = await handle(block, file.size)
      check()
      schedule(until)
      return { pin, block, until }
    } catch {
      check()
      await drop()
      return null
    }
  }
  return {
    // Inspecting a local slot never contacts the instance.
    deadline: async () => (await load())?.until ?? null,
    async save(consent: boolean) {
      if (consent !== true) throw new Error('Confirm this device copy first.')
      check()
      const room = await store.room()
      if (room !== null && room < MAX + 8) throw new Error('This device needs 1 MiB of free space.')
      check()
      const response = await requests.create()
      const bytes = await binary(response, MAX, check)
      const block = new Blob([bytes], { type: NEUTRAL_TYPE })
      const pin = await handle(block, file.size)
      const until = Math.min(
        Date.parse(response.headers.get('expires') ?? ''),
        clock.now() + LIFETIME,
        file.expires === null ? Infinity : file.expires * 1000
      )
      try {
        if (!Number.isSafeInteger(until) || until <= clock.now()) throw expired()
        const date = new DataView(new ArrayBuffer(8))
        date.setFloat64(0, until)
        check()
        await store.put(key, new Blob([date.buffer, block]), () => live() && clock.now() < until)
        check()
        const saved = await load()
        if (saved?.pin !== pin) throw failed()
        return until
      } catch (error) {
        // Roll back the user's explicit save if the device could not commit it.
        if (valid()) await requests.remove(pin).catch(() => {})
        throw error
      }
    },
    async open() {
      const local = await load()
      if (!local) throw expired()
      check()
      const response = await requests.open(local.pin, local.block)
      if ([400, 401, 403, 404, 410].includes(response.status)) await drop()
      const bytes = await binary(response, file.size, check)
      check()
      if (bytes.length !== file.size || clock.now() >= local.until) throw expired()
      return new Blob([bytes], { type: NEUTRAL_TYPE })
    },
    async remove() {
      const local = await load()
      if (!local) return
      try {
        check()
        const response = await requests.remove(local.pin)
        if (!response.ok) throw failed()
        await response.body?.cancel().catch(() => {})
      } catch {
        throw new Error(
          'Removed locally. The site could not confirm revocation. Its permission will expire.'
        )
      } finally {
        await drop()
      }
    },
  }
}
