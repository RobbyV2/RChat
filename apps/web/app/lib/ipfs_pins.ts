// Explicit IPFS operations for an existing hosted attachment. Only the site
// ever talks to Kubo. A receipt is never put in a URL, link, log or clipboard.
import type { Op } from './api/ops'
import { isDocument, parseDocument } from './api/representation'
import { ask, ops, sendTo } from './asks'
import type { AccountSession } from './client/session'
import type { Time } from './clock'
import type { PinFile } from './device_pins'
import { ownerOf, pinSpace } from './offline/owner'
import { blobs, type BlobStore } from './platform'
import { bool, exactObject, int, jsonOr, obj, str, type Infer, type Schema } from './schema'
import { digestHex } from './sha256'
import { NEUTRAL_TYPE } from './sniff'

const MAX_RECEIPT = 1024
const MAX_PIN = 1024 * 1024
const SESSION_MAX = 12 * 3600
const staged = exactObject(
  obj({
    piece_cid: str().refine(s => /^bafkzcib[a-z2-7]{56,59}$/.test(s), 'a Filecoin v2 PieceCID'),
    car_bytes: int({ min: 1, max: MAX_PIN + 98 }),
    verified_at: int({ min: 1 }),
  })
)
const receipt = exactObject(
  obj({
    pin: str().refine(s => /^[a-f0-9]{32}$/.test(s), 'a pin handle'),
    cid: str().refine(s => /^bafkrei[a-z2-7]{52}$/.test(s), 'a raw CIDv1'),
    receipt: str().refine(s => /^[A-Za-z0-9_-]{115}$/.test(s), 'a sealed receipt'),
    padded_size: int({ min: 1, max: MAX_PIN }),
    expires_at: int({ min: 1 }),
  })
)
type Record = Infer<typeof receipt>
export type PinView = Pick<Record, 'cid' | 'padded_size' | 'expires_at'>
const visible = ({ cid, padded_size, expires_at }: Record): PinView => ({
  cid,
  padded_size,
  expires_at,
})
const lost = () => new Error('This IPFS copy is no longer available in this session.')
const unverified = () => new Error('The IPFS copy could not be verified.')
const sessions = new WeakSet<AbortSignal>()
const timers = new Map<string, () => void>()

export function ipfsPins(account: AccountSession, file: PinFile, channel: number) {
  const context = ownerOf(account)?.owner
  const token = account.store.getState().token
  if (!context || !token || !Number.isSafeInteger(channel) || channel <= 0) throw lost()
  const { signal } = context
  const store = blobs()
  const prefix = pinSpace(context) + 'ipfs:'
  const valid = () => {
    const current = ownerOf(account)?.owner
    const state = account.store.getState()
    return (
      !signal.aborted &&
      account.mode === 'shown' &&
      !state.authExpired &&
      token.same(state.token) &&
      current?.signal === signal &&
      current.origin === context.origin &&
      current.device === context.device &&
      current.username === context.username &&
      current.instance === context.instance
    )
  }
  if (!valid()) throw lost()
  if (!sessions.has(signal)) {
    sessions.add(signal)
    signal.addEventListener(
      'abort',
      () => {
        for (const [key, cancel] of timers) {
          if (key.startsWith(prefix)) {
            cancel()
            timers.delete(key)
          }
        }
        // The session FK revokes the pin at the site. Never send a background request.
        void store.clear(prefix).catch(() => {})
      },
      { once: true }
    )
  }
  const send = (
    operation: Op<unknown, unknown, unknown, unknown, boolean>,
    pin = '',
    body?: unknown,
    query = ''
  ) => {
    if (!valid()) throw lost()
    const path = operation.path.replace('{id}', file.id).replace('{pin}', pin)
    return sendTo(
      account,
      ask.sendOperation(operation, path + query, body, {
        signal,
        cookies: 'omit',
        redirect: 'error',
        cache: 'no-store',
        referrerPolicy: 'no-referrer',
        retry: false,
        timeoutMs: 30_000,
      })
    )
  }
  const offer = async () => {
    const media = await metadata(await send(ops.media_where), 2048, obj({ class: str() }), valid)
    if (!media || !['attachment', 'voice_message'].includes(media.class)) return null
    const query = '?' + new URLSearchParams({ class: media.class, channel: String(channel) })
    const response = await send(ops.storage_offer, '', undefined, query)
    return metadata(
      response,
      8192,
      obj({ ipfs_pins: bool.optional(), filecoin_staging: bool.optional() }),
      valid
    )
  }
  return ipfsActions(store, account.time, prefix, file, valid, {
    allowed: async () => (await offer())?.ipfs_pins === true,
    stagingAllowed: async () => {
      const available = await offer()
      return available?.ipfs_pins === true && available.filecoin_staging === true
    },
    stage: (pin, sealed) =>
      send(ops.stage_filecoin_piece, pin, {
        receipt: sealed,
        consent: true,
        acknowledge_temporary: true,
      }),
    create: () =>
      send(ops.pin_ipfs_media, '', {
        message: file.message,
        consent: true,
        acknowledge_copies: true,
      }),
    read: (pin, sealed) => send(ops.open_ipfs_media, pin, { receipt: sealed }),
    remove: pin => send(ops.unpin_ipfs_media, pin),
  })
}

async function metadata<T>(
  response: Response,
  max: number,
  schema: Schema<T>,
  live: () => boolean
) {
  const bytes = await receive(response, max, isDocument(response), live)
  return parseDocument(response, bytes, max, schema)
}

async function receive(
  response: Response,
  max: number,
  expectedType: boolean,
  live: () => boolean
) {
  if (
    !live() ||
    response.redirected ||
    response.status !== 200 ||
    !response.body ||
    !expectedType ||
    Number(response.headers.get('content-length')) > max
  ) {
    await response.body?.cancel().catch(() => {})
    if ([401, 403, 404].includes(response.status)) throw lost()
    if (response.status === 429) throw new Error('The storage or request limit has been reached.')
    if (response.status === 503) throw new Error('The IPFS node is unavailable. Try again later.')
    throw unverified()
  }
  const reader = response.body.getReader()
  const buffer = new Uint8Array(max)
  let used = 0
  try {
    for (;;) {
      const part = await reader.read()
      if (!live()) throw lost()
      if (part.done) break
      if (part.value.length > max - used) throw unverified()
      buffer.set(part.value, used)
      used += part.value.length
    }
  } catch (error) {
    await reader.cancel().catch(() => {})
    throw error
  } finally {
    reader.releaseLock()
  }
  return buffer.subarray(0, used)
}

interface Operations {
  allowed(): Promise<boolean>
  stagingAllowed?(): Promise<boolean>
  stage?(pin: string, sealed: string): Promise<Response>
  create(): Promise<Response>
  read(pin: string, sealed: string): Promise<Response>
  remove(pin: string): Promise<Response>
}

// The platform only stores the private response under an opaque scoped key.
// Revalidate both the response and the current session before using it.
export function ipfsActions(
  store: BlobStore,
  clock: Time,
  prefix: string,
  file: PinFile,
  valid: () => boolean,
  rpc: Operations
) {
  if (
    !/^[a-f0-9]{32}$/.test(file.id) ||
    !Number.isSafeInteger(file.message) ||
    file.message <= 0 ||
    !Number.isSafeInteger(file.size) ||
    file.size < 1 ||
    file.size > 960 * 1024
  )
    throw lost()
  const key = prefix + digestHex(new TextEncoder().encode(JSON.stringify([file.message, file.id])))
  const now = () => Math.floor(clock.now() / 1000)
  const live = () => valid() && (file.expires == null || file.expires > now())
  function check() {
    if (!live()) throw lost()
  }
  function checked(row: Record | null) {
    if (
      !row ||
      row.expires_at <= now() ||
      row.expires_at > now() + SESSION_MAX ||
      row.padded_size <= file.size
    )
      return null
    return row
  }
  const drop = async () => {
    timers.get(key)?.()
    timers.delete(key)
    await store.remove(key)
  }
  async function load() {
    check()
    const blob = await store.get(key)
    check()
    if (!blob) return null
    const row = blob.size <= MAX_RECEIPT ? checked(jsonOr(await blob.text(), receipt, null)) : null
    check()
    if (!row) {
      await drop()
      return null
    }
    const end = Math.min(row.expires_at, file.expires ?? Infinity) * 1000
    timers.get(key)?.()
    const cancel = clock.after(Math.max(0, end - clock.now()), () => {
      if (timers.get(key) === cancel) void drop().catch(() => {})
    })
    timers.set(key, cancel)
    return row
  }

  return {
    async canStage() {
      check()
      return !!rpc.stage && (await rpc.stagingAllowed?.()) === true && live()
    },
    async stage(cid: string, consent: boolean, acknowledgeTemporary: boolean) {
      if (!rpc.stage || consent !== true || acknowledgeTemporary !== true) throw lost()
      const record = await load()
      if (!record || record.cid !== cid || !(await rpc.stagingAllowed?.())) throw lost()
      check()
      if (record.expires_at <= now()) throw lost()
      const response = await rpc.stage(record.pin, record.receipt)
      const result = await metadata(response, 1024, staged, live)
      const section = record.padded_size + 36
      const carBytes = 59 + section + (section < 128 ? 1 : section < 16384 ? 2 : 3)
      if (!result || result.car_bytes !== carBytes || result.verified_at >= record.expires_at)
        throw unverified()
      const current = await load()
      if (current?.pin !== record.pin || current.cid !== cid || current.receipt !== record.receipt)
        throw lost()
      return result
    },
    async inspect() {
      const record = await load()
      if (record) return visible(record)
      check()
      const allowed = await rpc.allowed()
      check()
      return allowed
    },
    async publish(consent: boolean, acknowledgeCopies: boolean) {
      if (consent !== true || acknowledgeCopies !== true)
        throw new Error('Confirm that other nodes may keep encrypted copies.')
      check()
      if (await load()) throw new Error('Remove the current pin before publishing another copy.')
      const space = await store.room()
      if (space !== null && space < MAX_RECEIPT) throw new Error('No room for the private receipt.')
      check()
      if (!(await rpc.allowed())) throw lost()
      check()
      const record = checked(await metadata(await rpc.create(), MAX_RECEIPT, receipt, live))
      if (!record) throw unverified()
      try {
        check()
        await store.put(key, new Blob([JSON.stringify(record)]), live)
        const kept = await load()
        if (kept?.pin !== record.pin || kept.receipt !== record.receipt) throw unverified()
        return visible(record)
      } catch (error) {
        if (valid()) await rpc.remove(record.pin).catch(() => {})
        throw error
      }
    },
    async download() {
      const record = await load()
      if (!record) throw lost()
      check()
      const response = await rpc.read(record.pin, record.receipt)
      if (response.status === 404 || response.status === 401) await drop()
      const binary = response.headers.get('content-type')?.split(';')[0].trim() === NEUTRAL_TYPE
      const bytes = await receive(response, file.size, binary, live)
      check()
      if (bytes.length !== file.size || record.expires_at <= now()) throw unverified()
      return new Blob([bytes], { type: NEUTRAL_TYPE })
    },
    async remove() {
      const record = await load()
      if (!record) return
      check()
      const result = await rpc.remove(record.pin)
      await result.body?.cancel().catch(() => {})
      if (result.status !== 200 || result.redirected)
        throw new Error('Unpinning failed. Please retry.')
      await drop()
    },
  }
}
