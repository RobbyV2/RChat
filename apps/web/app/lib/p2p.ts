import Peer, { type DataConnection, type MediaConnection } from 'peerjs'
import { openPeer } from './api/peer'
import { onDeadline } from './deadline_list'
import { backoffDelay } from './backoff'
import { fromBase64, fromBase64Url, randomHex, toBase64 } from './bytes'
import { readLocal, writeLocal, type InstanceConnection } from './instances'
import type { IceCache } from './ice'
import {
  AUTO,
  DENIED_DOWNLOAD,
  failedText,
  hidesIp,
  type RelayBook,
  type RelayChoice,
  type Resolved,
  unknownHosts,
} from './relays'
import type { Cleaned } from './photo_details'
import { blobs, type BlobWriter } from './platform'
import { Sha256, validSha256 } from './sha256'
import { kindOf, NEUTRAL_TYPE, safeType, SNIFF_BYTES, type PreviewKind } from './sniff'
import { SpeakingDetector } from './vad'
import { CallReports } from './call_reports'
import type { VoiceMsg, WsEvent } from './types'
import {
  MediaChoices,
  Serial,
  setOutputTrack,
  slotLayout,
  type MediaSelection,
  type Slot,
} from './negotiation'
import {
  captureId,
  MediaWatch,
  readSources,
  type MediaSources,
  type WatchSource,
} from './media_watch'
import { PreviewPicture, PreviewTurn, previewAsked, previewBudget } from './share_preview'
import {
  captureScreen,
  retuneCapture,
  stopScreen,
  syncStream,
  tuneScreen,
  type ScreenCapture,
  type SendBudget,
  type ShareSource,
} from './screen'
import { cause, logError } from './log'
import { time } from './platform/time'
import { sleep, type Cancel } from './clock'
import { jsonObject, jsonOr } from './schema'
import type { MicGateView } from './mic_gate'
import type { MicSource } from './mic'
import { CallInputs, pickCamera } from './call_inputs'

export interface StoredFile {
  name: string
  mime: string
  size: number
  // Base64 bytes of a file kept by 0.2.x; newer files live in the blob store.
  data?: string
  expires_at: number | null
  sha256?: string
  // The message the file was posted with, once the send went through.
  message_id?: number
  // Unix seconds when it was attached; files kept by older versions have none.
  added_at?: number
  // Attached to a message whose send hasn't gone through yet: neither announced nor served, so
  // nobody can learn the id and post it first.
  pending?: boolean
  // Served through this relay of ours only (its URL); absent for auto.
  relay?: string
}

// A P2P file this account downloaded and kept, in the blob store under `gotKey`. It is only
// handed out again for the same id, hoster and hash, so a message that reuses an id never
// shows another message's file.
export interface Received {
  id: string
  hoster: string
  sha256: string | null
  message_id: number | null
  size: number
  type: string
  verified: boolean
  at: number
  expires_at?: number | null
}

export interface Download {
  blob: Blob
  // A recognized passive type (see sniff.ts) or application/octet-stream.
  type: string
  // The bytes matched the hash in the message; false for files from older clients.
  verified: boolean
}

export interface DownloadOpts {
  // The server's token for this download (see requestPeer); hosters refuse requests without one.
  token?: string
  // From the message: the download stops at this size and must match this hash.
  size: number | null
  sha256: string | null
  // Whose file it is: kept copies are matched on it as well as on the id and hash.
  hoster: string
  messageId?: number | null
  expiresAt?: number | null
  // Only picks the audio player over the video one for a WebM file.
  audio?: boolean
  // Relay hosts the hoster declared; unknown ones need the user's consent first.
  relays?: string[]
  onProgress?: (got: number, total: number) => void
  signal?: AbortSignal
}

type WireMsg =
  | { type: 'get'; id: string; chunked?: boolean; acks?: boolean; token?: string }
  | { type: 'file'; id: string; name: string; mime: string; data: string }
  | { type: 'meta'; id: string; mime: string; size: number }
  | { type: 'chunk'; id: string; data: ArrayBuffer | Uint8Array }
  | { type: 'end'; id: string }
  | { type: 'missing'; id: string }
  | { type: 'busy'; id: string }
  | { type: 'ack'; id: string; got: number }
  | {
      type: 'cam'
      on: boolean
      share: boolean
      screen?: boolean
      muted?: boolean
      sources?: MediaSources
    }
  // Asks for a still picture of the share with this id.
  | { type: 'preview'; share: string }
  | { type: 'watch'; watch: MediaSources }

// Unscoped keys and blob keys from before files were kept per account.
const LEGACY_ID = 'rchat_peer_id'
const LEGACY_FILES = 'rchat_p2p_files'
export const CHUNK_BYTES = 256 * 1024
// Older peers send and ask for a whole file in one message; that stays capped.
export const LEGACY_MAX = 25 * 1024 * 1024
const IDLE_MS = 30_000
const BUFFERED_MAX = 16
// The hoster gives up on a downloader whose buffer hasn't drained for this long, and on any
// transfer slower than SERVE_RATE bytes a second overall, so stalled peers can't hold a slot.
const STALL_MS = 20_000
const SERVE_BASE_MS = 120_000
const SERVE_RATE = 64 * 1024
export const serveDeadline = (size: number) => SERVE_BASE_MS + (size / SERVE_RATE) * 1000
// A connection that never asks for a file is closed after this long.
const ASK_MS = 15_000
// A downloader that asks with acks reports the bytes it has stored, and the hoster sends at most
// ACK_WINDOW past that, so a slow store slows the transfer instead of filling memory.
export const ACK_WINDOW = 8 * 1024 * 1024
// Received chunks waiting to be written to storage; past this the download stops, so a hoster
// that ignores acks never makes it buffer the file in memory.
export const PENDING_MAX = 32 * 1024 * 1024
// A file announced but not yet posted (the send is still on its way) is never dropped as stale.
const STALE_GRACE_S = 120
// A staged file whose send never finished (the tab closed mid-send) is dropped after this long.
const PENDING_MAX_S = 3600
// Transfers served at once in total and per user, and requests per user per minute. The user is
// the one the server's download token names, so a client can't get around the limits by
// changing its PeerJS id. Known limits: the deadline grows with file size (1 s per 64 KiB), so
// a slow downloader of a big file can hold a slot for a long time. Any progress resets the stall
// timer, so a peer that acks a trickle of bytes is never cut off. Several accounts together can
// still take all SERVE_MAX slots.
export const SERVE_MAX = 4
export const PEER_SERVE_MAX = 2
export const ASKS_PER_MIN = 12
// How long a download waits for the server to name the hoster's peer.
const GRANT_MS = 10_000
const TOKEN_MAX = 2048
// After accepting a call, how long connections that arrive before the server names the caller
// are held, and how many.
const HOLD_MS = 15_000
const HELD_MAX = 2
// Downloaded copies kept per account, oldest dropped first.
const RECEIVED_MAX = 32
const RECEIVED_BYTES = 1024 * 1024 * 1024

export const MISMATCH = "The file didn't match what was sent and was discarded"
export const NO_ROOM = 'Not enough browser storage for this file'
export const CANCELED = 'Download canceled'
export const SLOW_STORE = 'P2P download failed: storage is too slow'

export const newP2pId = () => randomHex(16)

const blobToBase64 = async (blob: Blob) => toBase64(new Uint8Array(await blob.arrayBuffer()))

export const base64ToBlob = (data: string, mime: string) =>
  new Blob([fromBase64(data)], { type: mime })

export { expiryDelay } from './deadline_list'

export const unexpired = (expiresAt: number | null, now: number) =>
  expiresAt === null || expiresAt > now

export const servable = (file: StoredFile | null, now: number) =>
  file && !file.pending && unexpired(file.expires_at, now) ? file : null

const pause = (ms: number) => sleep(time(), ms)

const buffered = (conn: DataConnection) => (conn as { bufferSize?: number }).bufferSize ?? 0

const nowS = () => Math.floor(time().now() / 1000)

const readJson = <T extends object>(key: string): Record<string, T> => {
  try {
    const raw: unknown = jsonOr(readLocal(key), jsonObject, {})
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
    return Object.fromEntries(
      Object.entries(raw).filter(([, v]) => v !== null && typeof v === 'object')
    ) as Record<string, T>
  } catch {
    return {}
  }
}

export const headOf = async (blob: Blob) =>
  new Uint8Array(await blob.slice(0, SNIFF_BYTES).arrayBuffer())

// Object URLs of shown previews (only ever of recognized passive types) by message id, newest
// last; the oldest are revoked past the cap.
export interface Preview {
  url: string
  kind: PreviewKind
}

const PREVIEWS_MAX = 32

// Where a downloaded copy is kept: ids are 32 hex characters and hashes 64, so the hoster,
// last, keeps keys of different files apart.
const copyKey = (id: string, hoster: string, sha256: string | null) =>
  `${id}:${sha256 ?? '-'}:${hoster}`

const validReceived = (r: Received) =>
  typeof r.id === 'string' &&
  typeof r.hoster === 'string' &&
  (r.sha256 === null || typeof r.sha256 === 'string') &&
  typeof r.size === 'number' &&
  typeof r.at === 'number' &&
  (r.expires_at == null || Number.isSafeInteger(r.expires_at))

// Where to fetch an attachment, from the server's answer to `p2p_peer`.
export interface PeerGrant {
  peerId: string
  token: string
  relays: string[]
}

// The call the server set up: its id and the peer id of the other side's tab. The caller dials
// it; the callee answers only connections from it that carry the id.
export interface CallBinding {
  callId: string
  peer: string
  dial: boolean
}

// The key from the server that download tokens for this tab's peer id are signed with.
interface ServeKey {
  peer: string
  raw: Uint8Array<ArrayBuffer>
  key: Promise<CryptoKey> | null
  // Server clock minus ours, in seconds.
  offset: number
}

// What a download token grants; see src/p2p.rs.
interface Grant {
  v: number
  m: number
  f: string
  r: string
  h: string
  hp: string
  rp: string
  exp: number
}

const readBase64Url = (text: string): Uint8Array<ArrayBuffer> | null => {
  if (!/^[A-Za-z0-9_-]*$/.test(text)) return null
  try {
    return fromBase64Url(text)
  } catch {
    return null
  }
}

const fromHex = (text: string): Uint8Array<ArrayBuffer> | null => {
  if (!/^([0-9a-f]{2})+$/i.test(text)) return null
  const out = new Uint8Array(new ArrayBuffer(text.length / 2))
  for (let i = 0; i < out.length; i += 1) out[i] = parseInt(text.slice(i * 2, i * 2 + 2), 16)
  return out
}

const validGrant = (g: unknown): g is Grant => {
  if (typeof g !== 'object' || g === null) return false
  const { v, m, f, r, h, hp, rp, exp } = g as Record<string, unknown>
  return (
    v === 1 &&
    typeof m === 'number' &&
    [f, r, h, hp, rp].every(x => typeof x === 'string' && x.length > 0) &&
    typeof exp === 'number'
  )
}

const NO_PATH: RTCConfiguration = { iceServers: [], iceTransportPolicy: 'relay' }

// What an incoming connection's offer asks for, read once from its PeerJS type, label and
// metadata; the ICE config, the routing and the serving all go by this. `call` is only for the
// call's media and its `call` control channel; `f` names a file, with the relay hosts (`r`) and
// download token (`t`) of the downloader. Anything mixed or malformed is `bad` and never answered
// with a usable config.
export type Intent =
  | { kind: 'call' }
  | { kind: 'file'; id: string; relays: unknown; token: unknown }
  | { kind: 'auto' }
  | { kind: 'bad' }

export const intentOf = (type: unknown, label: unknown, meta: unknown): Intent => {
  const m: Record<string, unknown> =
    typeof meta === 'object' && meta !== null && !Array.isArray(meta)
      ? (meta as Record<string, unknown>)
      : {}
  if (meta !== undefined && meta !== null && m !== meta) return { kind: 'bad' }
  const call = m.call !== undefined
  const f = m.f
  if (type === 'media') return call && f === undefined ? { kind: 'call' } : { kind: 'bad' }
  if (type !== 'data') return { kind: 'bad' }
  if (label === 'call' || call)
    return label === 'call' && call && f === undefined ? { kind: 'call' } : { kind: 'bad' }
  if (f === undefined) return { kind: 'auto' }
  return typeof f === 'string' && f.length > 0 && f.length <= 64
    ? { kind: 'file', id: f, relays: m.r, token: m.t }
    : { kind: 'bad' }
}

// An offer as it was answered: what it asked for, and the file whose relay plan its config was.
interface Offer {
  intent: Intent
  pinned: string | null
}

// The hoster's answer to an offer it won't take, sent back through the broker in place of an
// answer so the downloader can stop at once: `relay` when its user denied the downloader's relay.
export const REFUSED = 'rchat-refused'
export const REFUSED_RELAY = 'Download canceled: the sender did not allow your relay'
// Offers waiting for a prompt or a token check at once; more are refused.
// The server keeps this many hosted ids of a tab (ws.rs P2P_IDS_CAP).
export const HOSTED_MAX = 256

// What a tab hosts, as announced: posted files newest first (then files kept by older versions),
// at most HOSTED_MAX, and each distinct list of declared relays once.
export const hostingMsg = (
  peerId: string,
  files: [string, StoredFile][],
  legacy: string[],
  declared: (id: string) => string[]
): VoiceMsg & { type: 'p2p_hosting' } => {
  const ids = [
    ...files
      .filter(([, f]) => !f.pending)
      .sort(([, a], [, b]) => (b.added_at ?? 0) - (a.added_at ?? 0))
      .map(([id]) => id),
    ...legacy,
  ].slice(0, HOSTED_MAX)
  const sets = new Map<string, { hosts: string[]; ids: string[] }>()
  for (const id of ids) {
    const hosts = declared(id)
    if (!hosts.length) continue
    const key = hosts.join(' ')
    const set = sets.get(key) ?? { hosts, ids: [] }
    set.ids.push(id)
    sets.set(key, set)
  }
  return {
    type: 'p2p_hosting',
    peer_id: peerId,
    ids,
    ...(sets.size ? { relay_sets: [...sets.values()] } : {}),
  }
}

export const HELD_OFFERS_MAX = 8
export const HELD_PER_PEER = 2
// How long a download that declared relays waits to connect, while the hoster may be asked.
const CONSENT_WAIT_MS = 90_000

type BrokerMsg = {
  type?: unknown
  src?: unknown
  payload?: {
    type?: unknown
    label?: unknown
    metadata?: unknown
    connectionId?: unknown
    reason?: unknown
  }
}

type Hooked = Peer & {
  _handleMessage?: (msg: unknown) => void
  socket?: { send?: (msg: unknown) => void }
}

// Whether PeerJS has the method the per-offer config hook wraps (see hookOffers).
export const canHookOffers = (peer: unknown) =>
  typeof (peer as Hooked | null)?._handleMessage === 'function'

// PeerJS reads the Peer's config when it builds a connection's peer connection, which happens
// inside `connect`, `call`, `answer` and (for incoming data connections) when the offer arrives.
const withConfig = <T>(peer: Peer, config: RTCConfiguration, fn: () => T): T => {
  const options = (peer as { options?: { config?: RTCConfiguration } }).options
  if (!options) return fn()
  const prev = options.config
  options.config = config
  try {
    return fn()
  } finally {
    options.config = prev
  }
}

// Tells the downloader its offer won't be answered, through the broker (PeerJS forwards an OFFER
// as is); a stock PeerJS client drops it as a malformed type. The messages PeerJS kept for the
// connection are dropped too.
const refuseOffer = (peer: Peer, to: string, connectionId: string, reason: string) => {
  const p = peer as Hooked & { _getMessages?: (id: string) => unknown }
  p._getMessages?.(connectionId)
  p.socket?.send?.({ type: 'OFFER', dst: to, payload: { type: REFUSED, connectionId, reason } })
}

export class P2pManager {
  private previews = new Map<number, Preview>()

  previewUrl(messageId: number) {
    const p = this.previews.get(messageId)
    if (p === undefined) return null
    this.previews.delete(messageId)
    this.previews.set(messageId, p)
    return p
  }

  // Whether `url` is the preview kept for a message now (one dropped since is revoked).
  hasPreview(messageId: number, url: string) {
    return this.previews.get(messageId)?.url === url
  }

  keepPreview(messageId: number, p: Preview) {
    const old = this.previews.get(messageId)
    if (old !== undefined && old.url !== p.url) URL.revokeObjectURL(old.url)
    this.previews.delete(messageId)
    this.previews.set(messageId, p)
    for (const [key, stale] of this.previews) {
      if (this.previews.size <= PREVIEWS_MAX) break
      this.previews.delete(key)
      URL.revokeObjectURL(stale.url)
    }
  }

  private dropPreview(messageId: number) {
    const p = this.previews.get(messageId)
    if (p === undefined) return
    this.previews.delete(messageId)
    URL.revokeObjectURL(p.url)
  }

  private epoch = 0
  private pendingTransfers = new Set<() => void>()
  private peer: Peer | null = null
  private retry: Cancel | null = null
  private iceWatch: (() => void) | null = null
  private attempt = 0
  private media: MediaConnection | null = null
  private control: DataConnection | null = null
  private purgeTimer: Cancel | null = null
  // Whose files these are: the account's username, scoped to the instance; null signed out.
  private account: string | null = null
  private user: string | null = null
  private serveKey: ServeKey | null = null
  // Whether the server was last told about any hosted files.
  private announced = false
  private grants = new Map<
    number,
    {
      done: Promise<PeerGrant>
      resolve: (g: PeerGrant) => void
      reject: (e: Error) => void
      timer: Cancel
    }
  >()
  private binding: CallBinding | null = null
  // The ICE plan of the current P2P call (the relay choice of this side).
  private callIce: (Resolved & { ok: true }) | null = null
  private relayWatch: (() => void) | null = null
  // Incoming offers being answered, by connection id, so the connection knows its config.
  private offers = new Map<string, Offer>()
  private holding = 0
  private holdingBy = new Map<string, number>()
  // How long an offer waits for the user's answer; the downloader stops waiting then too.
  heldMs = CONSENT_WAIT_MS
  // Downloads waiting to connect, by `{hoster peer}:{connection id}`, failed by a refusal.
  private refusals = new Map<string, (reason: unknown) => void>()
  private awaiting: Cancel | null = null
  private heldMedia: MediaConnection[] = []
  private heldControl: DataConnection[] = []
  private cached: Record<string, StoredFile> | null = null
  // What storage held when `cached` was read or last written.
  private raw: string | null = null
  private legacy: Record<string, StoredFile> | null = null
  private got: Record<string, Received> | null = null
  private id: string | null = null
  private serving = 0
  private servingBy = new Map<string, number>()
  private stallMs = STALL_MS
  private deadlineMs = serveDeadline
  private asks = new Map<string, number[]>()
  private placeholder: MediaStreamTrack | null = null
  private screenPlaceholder: MediaStreamTrack | null = null
  private silence: MediaStreamTrack | null = null
  private choices = new MediaChoices()
  private cameraTrack: MediaStreamTrack | null = null
  private cameraId: string | null = null
  private mediaWatch = new MediaWatch()
  // Still pictures of a share for whoever is not watching it: ours for them, theirs for us.
  private turn = new PreviewTurn()
  private picture = new PreviewPicture()
  private outputSteps = new Serial()
  private screen: ScreenCapture | null = null
  // Bumped whenever the call's media ends, so a camera or screen that was
  // still being picked for an earlier call is dropped instead of joining
  // the next one.
  private gen = 0
  // A legacy peer, told apart by its cam messages, which lack screen.
  private remoteLegacy: boolean | undefined
  local: MediaStream | null = null
  camView: MediaStream | null = null
  screenView: MediaStream | null = null
  shareId: string | null = null
  remote: MediaStream | null = null
  remoteScreen: MediaStream | null = null
  muted = false
  camOn = false
  shareOn = false
  remoteCamOn = false
  remoteScreenOn = false
  remoteMuted = false
  remoteShareId: string | null = null
  localSpeaking = false
  remoteSpeaking = false
  private reports = new CallReports()
  private detector = new SpeakingDetector()
  private offShare: Cancel | null = null
  private inputs: CallInputs | null = null
  onChange: () => void = () => {}
  onError: (message: string) => void = () => {}

  constructor(
    private readonly conn: InstanceConnection,
    private readonly iceCache: IceCache,
    private readonly relays: RelayBook,
    private readonly gate: MicGateView,
    private readonly micFrom: MicSource,
    private readonly shareFrom: ShareSource
  ) {
    this.detector.onSpeak = (id, speaking) => {
      if (id === 'local') this.localSpeaking = speaking
      else this.remoteSpeaking = speaking
      this.onChange()
    }
  }

  // Files, downloads and the peer id belong to one account at a time. Switching (or signing
  // out with null) disconnects from the broker and forgets the previous account's state. The
  // peer id is new for each session and is never stored.
  setAccount(username: string | null) {
    const next = username === null ? null : this.conn.scoped(username)
    if (next === this.account) return
    const purging = this.purgeTimer !== null
    this.disconnect()
    this.account = next
    this.user = username
    if (next !== null) {
      if (this.conn.isHome) writeLocal(LEGACY_ID, null)
      writeLocal(this.key('rchat_peer_id'), null)
      if (purging) this.ensurePurge()
    }
  }

  // Signing out: stop serving, leave the broker and delete the downloaded copies.
  signOut() {
    const account = this.account
    if (account !== null) {
      void blobs()
        .clear(`d:${account}:`)
        .catch(() => {})
      writeLocal(this.key('rchat_p2p_got'), null)
    }
    this.disconnect()
    this.account = null
    this.user = null
  }

  dispose() {
    this.onChange = () => {}
    this.onError = () => {}
    this.disconnect()
    this.detector.dispose()
    this.account = null
    this.user = null
  }

  private disconnect() {
    this.epoch++
    this.iceWatch?.()
    this.iceWatch = null
    this.relayWatch?.()
    this.relayWatch = null
    this.purgeTimer?.()
    this.purgeTimer = null
    for (const p of this.previews.values()) URL.revokeObjectURL(p.url)
    this.previews.clear()
    for (const cancel of this.pendingTransfers) cancel()
    this.pendingTransfers.clear()
    this.holdingBy.clear()
    this.holding = 0
    this.offers.clear()
    this.attempt = 0

    this.endMedia()
    this.retry?.()
    this.retry = null
    const former = this.peer
    this.peer = null
    former?.destroy()
    this.cached = null
    this.legacy = null
    this.got = null
    this.id = null
    this.serveKey = null
    this.announced = false
    this.asks.clear()
    for (const [messageId, g] of this.grants) {
      g.timer?.()
      g.reject(new Error('File not available'))
      this.grants.delete(messageId)
    }
  }

  private key(base: string) {
    return `${base}:${this.account ?? ''}`
  }

  private hostKey(id: string) {
    return `h:${this.account ?? ''}:${id}`
  }

  private gotKey(id: string) {
    return `d:${this.account ?? ''}:${id}`
  }

  peerId(): string {
    this.id ??= randomHex(16)
    return this.id
  }

  files(): Record<string, StoredFile> {
    if (this.account === null) return {}
    if (!this.cached) {
      this.raw = readLocal(this.key('rchat_p2p_files'))
      this.cached = readJson<StoredFile>(this.key('rchat_p2p_files'))
    }
    return this.cached
  }

  // Every change starts from what is stored now when another tab of the account wrote since this
  // one read or wrote it; otherwise from this tab's copy (which holds what storage refused).
  private fresh() {
    if (this.cached && readLocal(this.key('rchat_p2p_files')) === this.raw) return this.cached
    this.cached = null
    return this.files()
  }

  private save(files: Record<string, StoredFile>) {
    const json = JSON.stringify(files)
    const ok = writeLocal(this.key('rchat_p2p_files'), json)
    if (ok) this.raw = json
    this.cached = files
    return ok
  }

  // Files kept by versions before per-account storage, until the server says whose they are.
  private legacyFiles(): Record<string, StoredFile> {
    if (!this.conn.isHome) return {}
    this.legacy ??= readJson<StoredFile>(LEGACY_FILES)
    return this.legacy
  }

  private write(files: Record<string, StoredFile>) {
    const was = this.cached
    if (!this.save(files)) {
      this.cached = was
      throw new Error('storage write failed')
    }
  }

  private drop(files: Record<string, StoredFile>, gone: string[]) {
    this.save(files)
    for (const id of gone)
      void blobs()
        .remove(this.hostKey(id))
        .catch(() => {})
  }

  file(id: string): StoredFile | null {
    return Object.hasOwn(this.files(), id) ? this.files()[id] : null
  }

  async blob(id: string): Promise<Blob | null> {
    const f = this.file(id)
    if (!f || !unexpired(f.expires_at, nowS())) return null
    const epoch = this.epoch
    if (f.data !== undefined) return base64ToBlob(f.data, NEUTRAL_TYPE)
    const blob = await blobs()
      .get(this.hostKey(id))
      .catch(() => null)
    return epoch === this.epoch && unexpired(f.expires_at, nowS()) ? blob : null
  }

  // Keeps a file and hosts it right away.
  async storeFile(id: string, file: Cleaned<File>, expiresAt: number | null, sha256?: string) {
    await this.keep(id, file, expiresAt, sha256, false)
    this.announce()
  }

  // Keeps a file for a message that is about to be sent. It is announced and served only once
  // `posted` says the send went through, so its id stays private until the message exists.
  stage(
    id: string,
    file: Cleaned<File>,
    expiresAt: number | null,
    sha256?: string,
    relay: RelayChoice = AUTO
  ) {
    return this.keep(id, file, expiresAt, sha256, true, relay)
  }

  private async keep(
    id: string,
    file: Cleaned<File>,
    expiresAt: number | null,
    sha256: string | undefined,
    pending: boolean,
    relay: RelayChoice = AUTO
  ) {
    const full = new Error('Browser storage is full; P2P file could not be kept')
    if (this.account === null) throw new Error('Sign in to share P2P files')
    const epoch = this.epoch
    try {
      await blobs().put(this.hostKey(id), file, () => this.epoch === epoch)
    } catch {
      if (epoch !== this.epoch) throw new Error(CANCELED)
      throw full
    }
    if (epoch !== this.epoch) throw new Error(CANCELED)
    const files = { ...this.fresh() }
    files[id] = {
      name: file.name,
      mime: file.type || NEUTRAL_TYPE,
      size: file.size,
      expires_at: expiresAt,
      ...(sha256 !== undefined ? { sha256 } : {}),
      ...(relay !== AUTO ? { relay } : {}),
      added_at: nowS(),
      ...(pending ? { pending: true } : {}),
    }
    try {
      this.write(files)
    } catch {
      void blobs()
        .remove(this.hostKey(id))
        .catch(() => {})
      throw full
    }
  }

  // The send went through: the file now follows its message (see removeByMessage).
  posted(id: string, messageId: number, until?: number | null) {
    const files = { ...this.fresh() }
    if (!Object.hasOwn(files, id)) return
    const { pending, ...f } = files[id]
    const expires_at = until == null ? f.expires_at : Math.min(until, f.expires_at ?? Infinity)
    if (!unexpired(expires_at, nowS())) return this.removeFile(id)
    files[id] = { ...f, expires_at, message_id: messageId }
    if (!this.save(files) && until != null) return this.removeFile(id)
    if (pending) this.announce()
  }

  removeFile(id: string) {
    const files = { ...this.fresh() }
    if (!Object.hasOwn(files, id)) return
    const { pending } = files[id]
    delete files[id]
    this.drop(files, [id])
    if (!pending) this.announce()
  }

  // The message (or its attachment) was removed: stop serving the file and drop any copy we
  // downloaded, even when the message isn't loaded here.
  forgetMessage(messageId: number) {
    const files = { ...this.fresh() }
    const gone = Object.keys(files).filter(id => files[id].message_id === messageId)
    for (const id of gone) delete files[id]
    if (gone.length) {
      this.drop(files, gone)
      this.announce()
    }
    this.dropPreview(messageId)
    const got = this.received()
    for (const [key, r] of Object.entries(got))
      if (r.message_id === messageId) this.dropReceived(key)
  }

  purgeExpired() {
    const files = { ...this.fresh() }
    const now = nowS()
    const gone: string[] = []
    for (const [key, item] of Object.entries(this.received()))
      if (!unexpired(item.expires_at ?? null, now)) this.dropReceived(key)
    for (const [id, f] of Object.entries(files)) {
      const abandoned = f.pending && now - (f.added_at ?? 0) > PENDING_MAX_S
      if (abandoned || (f.expires_at !== null && f.expires_at <= now)) {
        delete files[id]
        gone.push(id)
      }
    }
    if (gone.length) {
      this.drop(files, gone)
      this.announce()
    }
    const legacy = { ...this.legacyFiles() }
    const old = Object.keys(legacy).filter(id => !unexpired(legacy[id].expires_at, now))
    if (old.length) {
      for (const id of old) {
        delete legacy[id]
        void blobs()
          .remove(id)
          .catch(() => {})
      }
      this.saveLegacy(legacy)
    }
  }

  private saveLegacy(legacy: Record<string, StoredFile>) {
    writeLocal(LEGACY_FILES, Object.keys(legacy).length ? JSON.stringify(legacy) : null)
    this.legacy = legacy
  }

  // The answer of the server to an announce: which `checked` ids are still live attachments of
  // this account. Ours that are not are removed, except files just attached that may still be
  // sending. Live files from before per-account storage move to this account.
  async reconcile(live: string[], checked: string[]) {
    if (this.account === null) return
    const alive = new Set(live)
    const now = nowS()
    const files = { ...this.fresh() }
    const stale = checked.filter(
      id =>
        Object.hasOwn(files, id) &&
        !alive.has(id) &&
        (files[id].added_at === undefined || now - (files[id].added_at ?? 0) > STALE_GRACE_S)
    )
    for (const id of stale) delete files[id]
    if (stale.length) this.drop(files, stale)
    const legacy = { ...this.legacyFiles() }
    const mine = checked.filter(id => Object.hasOwn(legacy, id) && alive.has(id))
    let adopted = 0
    const epoch = this.epoch
    for (const id of mine) {
      const f = legacy[id]
      try {
        const blob =
          f.data !== undefined ? base64ToBlob(f.data, NEUTRAL_TYPE) : await blobs().get(id)
        if (!blob || this.epoch !== epoch) return
        await blobs().put(this.hostKey(id), blob, () => this.epoch === epoch)
      } catch {
        continue
      }
      if (this.epoch !== epoch) return
      const next = { ...this.fresh() }
      next[id] = { name: f.name, mime: f.mime, size: f.size, expires_at: f.expires_at }
      this.save(next)
      delete legacy[id]
      void blobs()
        .remove(id)
        .catch(() => {})
      adopted += 1
    }
    if (adopted) this.saveLegacy(legacy)
    if (stale.length || adopted) this.announce()
  }

  ensurePurge() {
    this.purgeExpired()
    if (!this.purgeTimer) this.purgeTimer = time().every(60_000, () => this.purgeExpired())
  }

  // Tells the server which files this tab hosts. Without any, nothing is sent and the tab
  // stays off the broker, unless an earlier list has to be cleared.
  announce() {
    if (this.account === null) return
    const msg = hostingMsg(
      this.peerId(),
      Object.entries(this.files()),
      Object.keys(this.legacyFiles()),
      id => {
        const plan = this.relays.resolve(this.file(id)?.relay ?? AUTO)
        return plan.ok ? plan.declared : []
      }
    )
    if (msg.ids.length === 0 && !this.announced) return
    this.watchRelays()
    if (msg.ids.length) this.ensurePeer()
    this.announced = msg.ids.length > 0
    this.conn.ws.sendVoice(msg)
  }

  // The server's key for checking download tokens, sent in answer to an announce.
  setServeKey(hex: string, peer: string, serverNow: number | null) {
    const raw = fromHex(hex)
    if (raw === null || raw.length !== 32) return
    const offset = serverNow === null ? 0 : serverNow - nowS()
    this.serveKey = { peer, raw, key: null, offset }
  }

  // Which user a download token was issued to, when it is good for file `id` from this
  // tab to the peer `from`; null otherwise.
  private async tokenUser(token: unknown, id: string, from: string): Promise<string | null> {
    const k = this.serveKey
    const user = this.user
    if (typeof token !== 'string' || token.length > TOKEN_MAX || !k || user === null) return null
    if (k.peer !== this.id) return null
    const dot = token.indexOf('.')
    const payload = token.slice(0, dot)
    const sig = dot > 0 ? readBase64Url(token.slice(dot + 1)) : null
    if (sig === null) return null
    try {
      k.key ??= crypto.subtle.importKey('raw', k.raw, { name: 'HMAC', hash: 'SHA-256' }, false, [
        'verify',
      ])
      const good = await crypto.subtle.verify(
        'HMAC',
        await k.key,
        sig,
        new TextEncoder().encode(payload)
      )
      const bytes = good ? readBase64Url(payload) : null
      if (bytes === null) return null
      const g: unknown = jsonOr(new TextDecoder().decode(bytes), jsonObject, null)
      if (!validGrant(g)) return null
      const ok =
        g.f === id &&
        g.h.toLowerCase() === user.toLowerCase() &&
        g.hp === k.peer &&
        g.hp === this.id &&
        g.rp === from &&
        g.exp > nowS() + k.offset
      return ok ? g.r : null
    } catch {
      return null
    }
  }

  // Asks the server for the peer to download the attachment of `messageId` from, and a token
  // for it. The server answers only users who can read that message.
  requestPeer(messageId: number): Promise<PeerGrant> {
    if (this.account === null) return Promise.reject(new Error('Sign in to download P2P files'))
    const pending = this.grants.get(messageId)
    if (pending) return pending.done
    let resolve: (g: PeerGrant) => void = () => {}
    let reject: (e: Error) => void = () => {}
    const done = new Promise<PeerGrant>((ok, fail) => {
      resolve = ok
      reject = fail
    })
    const timer = time().after(GRANT_MS, () => {
      this.grants.delete(messageId)
      reject(new Error('File not available'))
    })
    this.grants.set(messageId, { done, resolve, reject, timer })
    this.ensurePeer(true)
    if (
      !this.conn.ws.sendVoice({ type: 'p2p_peer', message_id: messageId, peer_id: this.peerId() })
    ) {
      timer?.()
      this.grants.delete(messageId)
      reject(new Error('Not connected'))
    }
    return done
  }

  granted(ev: Extract<WsEvent, { type: 'p2p_peer' }>) {
    const g = this.grants.get(ev.message_id)
    if (!g) return
    g.timer?.()
    this.grants.delete(ev.message_id)
    if (typeof ev.peer_id === 'string' && typeof ev.token === 'string')
      g.resolve({
        peerId: ev.peer_id,
        token: ev.token,
        relays: Array.isArray(ev.relays) ? ev.relays : [],
      })
    else g.reject(new Error(ev.error ?? 'File not available'))
  }

  private retryLater() {
    if (this.retry) return
    this.retry = time().after(backoffDelay(this.attempt++), () => {
      this.retry = null
      this.ensurePeer(true)
    })
  }

  private ensurePeer(now = false): Peer {
    const cur = this.peer
    if (cur && !cur.destroyed && !cur.disconnected) return cur
    if (cur && !now) {
      this.retryLater()
      return cur
    }
    this.retry?.()
    this.retry = null
    if (cur && !cur.destroyed) {
      cur.reconnect()
      return cur
    }
    const peer = openPeer(Peer, this.peerId(), this.conn.peer(), {
      config: this.relays.autoConfig(),
    })
    this.wire(peer)
    return peer
  }

  private wire(peer: Peer) {
    this.hookOffers(peer)
    this.iceWatch ??= this.iceCache.onChange(() => {
      if (this.peer && !this.peer.destroyed) this.peer.options.config = this.relays.autoConfig()
    })
    this.watchRelays()
    peer.on('open', () => {
      if (this.peer === peer) this.attempt = 0
    })
    peer.on('connection', conn => {
      if (this.peer !== peer) return conn.close()
      const offer = this.takeOffer(conn)
      if (offer.intent.kind === 'call') this.incomingControl(conn)
      else if (offer.intent.kind === 'bad') conn.close()
      else this.serve(conn, offer)
    })
    peer.on('call', call =>
      this.peer === peer && intentOf('media', undefined, call.metadata).kind === 'call'
        ? this.incomingMedia(call)
        : call.close()
    )
    peer.on('disconnected', () => {
      if (this.peer === peer) this.retryLater()
    })
    peer.on('error', err => {
      if (this.peer !== peer) return
      if (err.type === 'unavailable-id') this.taken(peer)
      else logError('peer', cause(err))
    })
    this.peer = peer
  }

  // Relay edits change the broker's default config and what hosted files declare.
  private watchRelays() {
    this.relayWatch ??= this.relays.onChange(() => {
      if (this.peer && !this.peer.destroyed) this.peer.options.config = this.relays.autoConfig()
      if (this.announced) this.announce()
    })
  }

  // PeerJS builds an incoming connection's peer connection from the Peer's config as the offer
  // arrives (in `_handleMessage`, PeerJS 1.5.5, pinned). The hook gives each offer the config of
  // what it asks for (see intentOf), and holds a file offer until the downloader's token is good
  // when the file goes through a chosen relay, or until the user allowed the downloader's
  // unknown relays. Without the hook every offer gets the auto config, so files pinned to a
  // relay are never served (see serve).
  private hookOffers(peer: Peer) {
    const p = peer as Hooked
    const epoch = this.epoch
    const handle = p._handleMessage
    if (typeof handle !== 'function') return
    p._handleMessage = (msg: unknown) => {
      if (this.epoch !== epoch) return
      const m = msg as BrokerMsg | null
      if (m?.type !== 'OFFER') return handle.call(peer, msg)
      const payload = m.payload ?? {}
      const src = String(m.src)
      const cid = String(payload.connectionId)
      if (payload.type === REFUSED) return this.refusals.get(`${src}:${cid}`)?.(payload.reason)
      const intent = intentOf(payload.type, payload.label, payload.metadata)
      const admit = () => {
        if (peer.destroyed) return
        const plan = this.offerPlan(intent)
        this.offers.set(cid, { intent, pinned: plan.pinned })
        try {
          withConfig(peer, plan.config, () => handle.call(peer, msg))
        } finally {
          this.offers.delete(cid)
        }
      }
      const gate = this.offerGate(intent, src)
      if (gate === null) return admit()
      const mine = this.holdingBy.get(src) ?? 0
      if (this.holding >= HELD_OFFERS_MAX || mine >= HELD_PER_PEER)
        return refuseOffer(peer, src, cid, 'busy')
      this.holding += 1
      this.holdingBy.set(src, mine + 1)
      let timer: Cancel | undefined
      let cancel!: () => void
      const late = new Promise<'busy'>(resolve => {
        cancel = () => resolve('busy')
        timer = time().after(this.heldMs, cancel)
      })
      this.pendingTransfers.add(cancel)
      void Promise.race([gate.catch(() => 'missing' as const), late])
        .then(refused => {
          if (epoch !== this.epoch) return
          if (refused === null) admit()
          else refuseOffer(peer, src, cid, refused)
        })
        .finally(() => {
          timer?.()
          this.pendingTransfers.delete(cancel)
          if (epoch !== this.epoch) return
          this.holding -= 1
          const left = (this.holdingBy.get(src) ?? 1) - 1
          if (left > 0) this.holdingBy.set(src, left)
          else this.holdingBy.delete(src)
        })
    }
  }

  // Null when the offer may be answered now; otherwise what to check first, resolving to null
  // (answer it) or the reason to refuse.
  private offerGate(intent: Intent, from: string): Promise<'relay' | 'missing' | null> | null {
    if (intent.kind !== 'file') return null
    const relay = this.file(intent.id)?.relay
    const plan = this.relays.resolve(relay ?? AUTO)
    const ask =
      !hidesIp(plan) &&
      this.relays.prefs.ask &&
      unknownHosts(intent.relays, this.relays.known()).length > 0
    if (relay === undefined && !ask) return null
    const epoch = this.epoch
    return this.tokenUser(intent.token, intent.id, from).then(async user => {
      if (epoch !== this.epoch || user === null) return 'missing'
      if (!ask) return null
      return (await this.relays.consent(intent.relays, `user:${user}`)) === null ? null : 'relay'
    })
  }

  private offerPlan(intent: Intent): { config: RTCConfiguration; pinned: string | null } {
    switch (intent.kind) {
      case 'call':
        return { config: this.callIce?.config ?? this.relays.autoConfig(), pinned: null }
      case 'bad':
        return { config: NO_PATH, pinned: null }
      case 'auto':
        return { config: this.relays.autoConfig(), pinned: null }
      case 'file': {
        const relay = this.file(intent.id)?.relay
        if (relay === undefined) return { config: this.relays.autoConfig(), pinned: null }
        const r = this.relays.resolve(relay)
        return r.ok ? { config: r.config, pinned: intent.id } : { config: NO_PATH, pinned: null }
      }
    }
  }

  // The offer a connection was answered on; one that didn't come through the hook was answered
  // on the auto config.
  private takeOffer(conn: DataConnection): Offer {
    return (
      this.offers.get(String(conn.connectionId)) ?? {
        intent: intentOf('data', conn.label, conn.metadata),
        pinned: null,
      }
    )
  }

  // The plan for this side of the next P2P call, from its relay choice; null clears it.
  setCallIce(plan: (Resolved & { ok: true }) | null) {
    this.callIce = plan
  }

  callPlan() {
    return this.callIce
  }

  // Another tab holds the stored id: use a fresh one for this tab only, so the
  // other tab keeps its id and this one doesn't retry the taken id forever.
  // If someone takes the broker id during a call, the server's call binding stays on the old id.
  // The call breaks, but this has no security impact.
  private taken(peer: Peer) {
    this.id = randomHex(16)
    this.serveKey = null
    peer.destroy()
    if (this.peer === peer) this.peer = null
    this.announce()
  }

  // Whether `peer` (the user a token was issued to) may start another transfer now: a few at a
  // time overall, and a limited number of requests per user per minute.
  private admit(peer: string) {
    if (this.serving >= SERVE_MAX || (this.servingBy.get(peer) ?? 0) >= PEER_SERVE_MAX) return false
    const now = time().now()
    const recent = (this.asks.get(peer) ?? []).filter(t => now - t < 60_000)
    if (recent.length >= ASKS_PER_MIN) {
      this.asks.set(peer, recent)
      return false
    }
    recent.push(now)
    this.asks.set(peer, recent)
    if (this.asks.size > 256) {
      for (const [key, times] of this.asks)
        if (!times.some(t => now - t < 60_000)) this.asks.delete(key)
    }
    return true
  }

  // A request needs a token from the server for this file, this tab and the connecting peer.
  // Limits apply per user the token names. A slot is held from the request until the transfer
  // ends or the connection closes, whichever comes first, so a send stuck on a dead peer still
  // gives its slot back.
  private serve(conn: DataConnection, offer: Offer = this.takeOffer(conn)) {
    const from = String(conn.peer)
    const epoch = this.epoch
    let peer = from
    let answered = false
    let held = false
    const release = () => {
      if (!held) return
      held = false
      this.serving -= 1
      const n = (this.servingBy.get(peer) ?? 1) - 1
      if (n > 0) this.servingBy.set(peer, n)
      else this.servingBy.delete(peer)
    }
    let timer = time().after(ASK_MS, () => conn.close())
    const closed = () => {
      timer?.()
      this.pendingTransfers.delete(cancel)
      release()
    }
    const cancel = () => {
      closed()
      conn.close()
    }
    this.pendingTransfers.add(cancel)
    conn.on('close', closed)
    // Bytes the downloader stored, or null when it doesn't send acks.
    const flow: { acked: number | null } = { acked: null }
    conn.on('data', d => {
      const msg = d as WireMsg
      if (answered && msg?.type === 'ack' && flow.acked !== null) {
        if (Number.isSafeInteger(msg.got) && msg.got > flow.acked) flow.acked = msg.got
        return
      }
      if (answered || msg?.type !== 'get' || typeof msg.id !== 'string') return
      answered = true
      if (msg.acks === true) flow.acked = 0
      timer?.()
      const id = msg.id
      void this.tokenUser(msg.token, id, from).then(user => {
        if (epoch !== this.epoch) return
        const refuse = (type: 'busy' | 'missing') => {
          void Promise.resolve(conn.send({ type, id })).catch(() => {})
          timer = time().after(1000, () => conn.close())
        }
        // A file served through a chosen relay only goes to a connection answered on that plan.
        const planned = this.file(id)?.relay === undefined || offer.pinned === id
        if (user === null || !conn.open || !planned) return refuse('missing')
        peer = user
        if (!this.admit(peer)) return refuse('busy')
        held = true
        this.serving += 1
        this.servingBy.set(peer, (this.servingBy.get(peer) ?? 0) + 1)
        void this.send(conn, id, msg.chunked === true, flow)
          .catch(() => conn.close())
          .finally(release)
      })
    })
  }

  // Current peers get chunks, so a large file streams and only a stall times out. 0.2.x peers (no
  // `chunked`) get one base64 message. We send the type the bytes are recognized as, so older
  // receivers never get an active type.
  private async send(
    conn: DataConnection,
    id: string,
    chunked: boolean,
    flow: { acked: number | null }
  ) {
    const epoch = this.epoch
    const f = servable(this.file(id), nowS())
    const blob = f ? await this.blob(id) : null
    if (epoch !== this.epoch) return
    if (!f || !blob || (!chunked && blob.size > LEGACY_MAX)) {
      await conn.send({ type: 'missing', id })
      return
    }
    const live = () => epoch === this.epoch && unexpired(f.expires_at, nowS())
    const mime = safeType(await headOf(blob))
    if (!live()) return conn.close()
    if (!chunked) {
      const data = f.data ?? (await blobToBase64(blob))
      if (live()) await conn.send({ type: 'file', id, name: f.name, mime, data })
      return
    }
    const deadline = Math.min(
      time().now() + this.deadlineMs(blob.size),
      (f.expires_at ?? Infinity) * 1000
    )
    const cutoff = time().after(deadline - time().now(), () => conn.close())
    const cancel = () => cutoff()
    this.pendingTransfers.add(cancel)
    try {
      await conn.send({ type: 'meta', id, mime, size: blob.size })
      for (let at = 0; at < blob.size; at += CHUNK_BYTES) {
        if (!(await this.drained(conn, deadline, () => at - (flow.acked ?? at)))) {
          conn.close()
          return
        }
        const data = await blob.slice(at, at + CHUNK_BYTES).arrayBuffer()
        if (!live()) return conn.close()
        await conn.send({ type: 'chunk', id, data })
      }
      if (live()) await conn.send({ type: 'end', id })
    } finally {
      this.pendingTransfers.delete(cancel)
      cancel()
    }
  }

  // Waits until the downloader takes what was sent (with acks: stores all but ACK_WINDOW).
  // Returns false on a STALL_MS stall, a passed deadline or a closed connection.
  private async drained(conn: DataConnection, deadline: number, unacked: () => number) {
    let last = [buffered(conn), unacked()]
    let moved = time().now()
    while (conn.open && (last[0] > BUFFERED_MAX || last[1] > ACK_WINDOW)) {
      const now = time().now()
      if (now - moved > this.stallMs || now > deadline) return false
      await pause(20)
      const left = [buffered(conn), unacked()]
      if (left[0] < last[0] || left[1] < last[1]) moved = time().now()
      last = left
    }
    return conn.open && time().now() <= deadline
  }

  // Kept downloads by copy key. Entries from before copies were matched on their hoster and
  // hash are dropped.
  received(): Record<string, Received> {
    if (this.account === null) return {}
    if (this.got === null) {
      const all = readJson<Received>(this.key('rchat_p2p_got'))
      const old = Object.keys(all).filter(key => !validReceived(all[key]))
      for (const key of old) delete all[key]
      this.got = all
      if (old.length) {
        this.saveReceived(all)
        for (const key of old)
          void blobs()
            .remove(this.gotKey(key))
            .catch(() => {})
      }
    }
    return this.got
  }

  hasReceived(id: string, hoster: string, sha256: string | null): boolean {
    const r = this.received()[copyKey(id, hoster, sha256)]
    return !!r && unexpired(r.expires_at ?? null, nowS())
  }

  // A kept download of this exact file (same id, hoster and hash), rebuilt with its checked type.
  async receivedFile(id: string, hoster: string, sha256: string | null): Promise<Download | null> {
    const key = copyKey(id, hoster, sha256)
    const epoch = this.epoch
    const got = this.received()
    const r = Object.hasOwn(got, key) ? got[key] : null
    if (!r || r.id !== id || r.hoster !== hoster || r.sha256 !== sha256) return null
    const blob = await blobs()
      .get(this.gotKey(key))
      .catch(() => null)
    if (epoch !== this.epoch) return null
    if (this.received()[key] !== r) return null
    if (!blob || blob.size !== r.size || !unexpired(r.expires_at ?? null, nowS())) {
      this.dropReceived(key)
      return null
    }
    const type = kindOf(r.type) !== null ? r.type : NEUTRAL_TYPE
    return {
      blob: blob.type === type ? blob : new Blob([blob], { type }),
      type,
      verified: r.verified === true,
    }
  }

  private saveReceived(got: Record<string, Received>) {
    writeLocal(this.key('rchat_p2p_got'), JSON.stringify(got))
    this.got = got
  }

  private dropReceived(key: string) {
    const got = { ...this.received() }
    if (Object.hasOwn(got, key)) {
      const { message_id } = got[key]
      if (message_id !== null) this.dropPreview(message_id)
      delete got[key]
      this.saveReceived(got)
    }
    void blobs()
      .remove(this.gotKey(key))
      .catch(() => {})
  }

  private keepReceived(key: string, r: Received) {
    const got = { ...this.received(), [key]: r }
    const order = Object.entries(got).sort((a, b) => a[1].at - b[1].at)
    let bytes = order.reduce((n, [, x]) => n + x.size, 0)
    let count = order.length
    for (const [old, x] of order) {
      if (old === key || (count <= RECEIVED_MAX && bytes <= RECEIVED_BYTES)) continue
      delete got[old]
      if (x.message_id !== null) this.dropPreview(x.message_id)
      void blobs()
        .remove(this.gotKey(old))
        .catch(() => {})
      bytes -= x.size
      count -= 1
    }
    this.saveReceived(got)
  }

  // Fetches a file from its hoster straight into the blob store: stops at the size and hash
  // the message gives (and when storage runs out), never trusts the type the peer sends.
  async download(peerId: string, id: string, opts: DownloadOpts): Promise<Download> {
    const { size, sha256, hoster, signal, expiresAt = null } = opts
    const epoch = this.epoch
    const live = () => !signal?.aborted && epoch === this.epoch && unexpired(expiresAt, nowS())
    if (!live()) throw new Error(CANCELED)
    if (this.account === null) throw new Error('Sign in to download P2P files')
    const limit = size ?? LEGACY_MAX
    if (!Number.isSafeInteger(limit) || limit < 0)
      throw new Error('P2P download failed: file too large')
    const expect = validSha256(sha256) ? sha256 : null
    const copy = copyKey(id, hoster, sha256)
    const room = await blobs()
      .room()
      .catch(() => null)
    if (room !== null && limit > room) throw new Error(NO_ROOM)
    if (!live()) throw new Error(CANCELED)
    const plan = this.relays.resolve()
    if (!plan.ok) throw new Error(plan.error)
    if (!hidesIp(plan) && (await this.relays.consent(opts.relays ?? [])) !== null)
      throw new Error(DENIED_DOWNLOAD)
    if (!live()) throw new Error(CANCELED)
    const key = this.gotKey(copy)
    const writer: BlobWriter = await blobs().create(key)
    if (!live()) {
      await writer.abort()
      throw new Error(CANCELED)
    }
    const metadata = {
      f: id,
      ...(plan.declared.length ? { r: plan.declared } : {}),
      ...(opts.token !== undefined ? { t: opts.token } : {}),
    }
    let conn: DataConnection
    try {
      const peer = this.ensurePeer(true)
      conn = withConfig(peer, plan.config, () => peer.connect(peerId, { reliable: true, metadata }))
    } catch (err) {
      await writer.abort()
      throw err
    }
    return new Promise<Download>((resolve, reject) => {
      const waiting = `${peerId}:${String(conn.connectionId)}`
      // A manual relay that never got the connection up is named in the error.
      let opened = false
      const lost = (text: string) =>
        new Error(!opened && plan.manual !== null ? failedText(plan.manual) : text)
      const sha = new Sha256()
      const head = new Uint8Array(SNIFF_BYTES)
      let headLen = 0
      let total: number | null = null
      let got = 0
      let state: 'open' | 'ending' | 'done' = 'open'
      let chain: Promise<void> = Promise.resolve()
      // The writes not yet stored, in bytes; bounded by PENDING_MAX.
      let pending = 0
      let stored = 0
      // Set once the file is complete: settles after the writer finished (and the copy was kept).
      let ending: Promise<unknown> | null = null
      let timer: Cancel | null = null
      const finish = (err: Error | null, out?: Download) => {
        if (state === 'done') return
        state = 'done'
        timer?.()
        timer = null
        stopExpiry()
        signal?.removeEventListener('abort', canceled)
        this.pendingTransfers.delete(canceled)
        this.refusals.delete(waiting)
        conn.close()
        if (err) {
          void (ending ?? chain)
            .catch(() => {})
            .then(() => writer.abort())
            .then(() => blobs().remove(key))
            .catch(() => {})
          reject(err)
        } else if (out) resolve(out)
      }
      const canceled = () => finish(new Error(CANCELED))
      const stopExpiry = onDeadline(time(), expiresAt, canceled)
      this.pendingTransfers.add(canceled)
      signal?.addEventListener('abort', canceled)
      const idle = () => {
        timer?.()
        timer = time().after(
          opened || plan.declared.length === 0 ? IDLE_MS : CONSENT_WAIT_MS,
          () => {
            if (state === 'open') finish(lost('P2P download timed out'))
          }
        )
      }
      const take = (bytes: Uint8Array) => {
        sha.update(bytes)
        if (headLen < SNIFF_BYTES) {
          const part = bytes.subarray(0, SNIFF_BYTES - headLen)
          head.set(part, headLen)
          headLen += part.length
        }
        got += bytes.byteLength
        pending += bytes.byteLength
        if (pending > PENDING_MAX) {
          finish(new Error(SLOW_STORE))
          return
        }
        chain = chain.then(async () => {
          await writer.write(bytes)
          pending -= bytes.byteLength
          stored += bytes.byteLength
          if (state === 'open')
            void Promise.resolve(conn.send({ type: 'ack', id, got: stored })).catch(() => {})
        })
        chain.catch(() => finish(new Error(NO_ROOM)))
        opts.onProgress?.(got, total ?? got)
      }
      const end = () => {
        state = 'ending'
        timer?.()
        const done = chain.then(async () => {
          if (expect !== null && sha.hex() !== expect) throw new Error(MISMATCH)
          const type = safeType(head.subarray(0, headLen), opts.audio === true)
          const blob = await writer.finish(type)
          if (state === 'done' || !live()) throw new Error(CANCELED)
          const verified = expect !== null
          this.keepReceived(copy, {
            id,
            hoster,
            sha256,
            message_id: opts.messageId ?? null,
            ...(expiresAt == null ? {} : { expires_at: expiresAt }),
            size: got,
            type,
            verified,
            at: time().now(),
          })
          return { blob, type, verified }
        })
        ending = done
        done.then(
          out => {
            if (state === 'done') this.dropReceived(copy)
            else finish(null, out)
          },
          (e: unknown) => finish(e instanceof Error ? e : new Error(String(e)))
        )
      }
      idle()
      this.refusals.set(waiting, reason => {
        if (opened || state !== 'open') return
        if (reason === 'relay') finish(new Error(REFUSED_RELAY))
        else if (reason === 'busy') finish(new Error('The sender is busy, try again in a moment'))
        else finish(new Error('File not available'))
      })
      conn.on('open', () => {
        opened = true
        const get: WireMsg = { type: 'get', id, chunked: true, acks: true }
        if (opts.token !== undefined) get.token = opts.token
        void conn.send(get)
      })
      conn.on('data', d => {
        if (state !== 'open') return
        if (!live()) return canceled()
        const msg = d as WireMsg
        idle()
        if (msg?.type === 'file' && total === null) {
          const cap = Math.min(limit, LEGACY_MAX)
          if (typeof msg.data !== 'string' || msg.data.length > Math.ceil(cap / 3) * 4) {
            finish(new Error('P2P download failed: file too large'))
            return
          }
          let bytes: Uint8Array
          try {
            bytes = fromBase64(msg.data)
          } catch {
            finish(new Error('P2P download failed: bad data'))
            return
          }
          if (bytes.length > cap || (size !== null && bytes.length !== size)) {
            finish(new Error('P2P download failed: wrong size'))
            return
          }
          total = bytes.length
          take(bytes)
          end()
        } else if (msg?.type === 'meta' && total === null) {
          if (!Number.isSafeInteger(msg.size) || msg.size < 0 || msg.size > limit)
            finish(new Error('P2P download failed: file too large'))
          else if (size !== null && msg.size !== size)
            finish(new Error('P2P download failed: wrong size'))
          else total = msg.size
        } else if (msg?.type === 'chunk' && total !== null) {
          const data: unknown = msg.data
          if (!(data instanceof ArrayBuffer || data instanceof Uint8Array))
            finish(new Error('P2P download failed: bad data'))
          else if (got + data.byteLength > total)
            finish(new Error('P2P download failed: too much data'))
          else take(data instanceof Uint8Array ? data : new Uint8Array(data))
        } else if (msg?.type === 'end' && total !== null) {
          if (got === total) end()
          else finish(new Error('P2P download failed: incomplete file'))
        } else if (msg?.type === 'busy') {
          finish(new Error('The sender is busy, try again in a moment'))
        } else finish(new Error('File not available'))
      })
      conn.on('close', () => {
        if (state === 'open') finish(lost('P2P download interrupted'))
      })
      conn.on('error', err => {
        if (state === 'open') finish(lost(`P2P download failed: ${err.type}`))
      })
    })
  }

  mediaActive(): boolean {
    return this.local !== null
  }

  // The stats of the call's connection, once it is up.
  async callStats(): Promise<Iterable<unknown> | null> {
    const pc = this.media?.peerConnection
    if (pc?.connectionState !== 'connected') return null
    const [result] = await this.reports.sample([
      {
        name: '',
        connection: pc,
        read: async () => (await pc.getStats()).values(),
        current: () => this.media?.peerConnection === pc && pc.connectionState === 'connected',
      },
    ])
    return result?.[1] ?? null
  }

  // The share's system audio was left out; see shareAudio.
  get audioNote(): boolean {
    return this.screen?.audioNote ?? false
  }

  // The share carries the audio of what is shared.
  get sharingAudio(): boolean {
    return this.screen?.audio != null
  }

  async startMedia(muted = false) {
    this.endMedia()
    const gen = this.gen
    const inputs = new CallInputs(this.micFrom, this.gate, muted)
    this.inputs = inputs
    const mic = await inputs.open('call').catch((e: unknown) => {
      if (gen !== this.gen) throw new Error(CANCELED)
      this.endMedia()
      throw e
    })
    if (gen !== this.gen) throw new Error(CANCELED)
    try {
      this.offShare = this.shareFrom.subscribe(() => this.retune())
      this.muted = muted
      this.videoSlots()
      const local = new MediaStream(mic.getAudioTracks())
      this.local = local
      this.silentSlot(local.getAudioTracks()[0])
      inputs.attach({
        stream: local,
        choices: this.choices,
        camera: () => this.cameraTrack,
        useCamera: track => this.setCamera(track),
        useMic: track => {
          this.silentSlot(track)
          this.detector.watch('local', local)
          this.place('mic')
          this.onChange()
        },
      })
      this.detector.watch('local', local)
      this.ensurePeer()
      this.onChange()
    } catch (error) {
      if (gen === this.gen) this.endMedia()
      throw error
    }
  }

  // PeerJS takes the layout from the initial stream. A disabled copy reserves
  // the screen's audio slot without opening a second audio context.
  private silentSlot(mic: MediaStreamTrack) {
    this.silence?.stop()
    this.silence = mic.clone()
    this.silence.enabled = false
  }

  private videoSlots() {
    try {
      const canvas = document.createElement('canvas')
      canvas.width = 2
      canvas.height = 2
      canvas.getContext('2d')?.fillRect(0, 0, 2, 2)
      this.placeholder = canvas.captureStream(1).getVideoTracks()[0] ?? null
      if (this.placeholder) {
        this.placeholder.enabled = false
        this.screenPlaceholder = this.placeholder.clone()
        this.screenPlaceholder.enabled = false
      }
    } catch {
      // Some embedded browsers can make audio calls but cannot reserve video slots.
      this.placeholder?.stop()
      this.placeholder = null
      this.screenPlaceholder?.stop()
      this.screenPlaceholder = null
    }
  }

  private get sources(): MediaSources {
    return { camera: this.cameraId, screen: this.shareId }
  }

  watchControl(source: WatchSource) {
    const conn = this.control
    return this.mediaWatch.control(source, watch => {
      if (!conn?.open || this.control !== conn) return
      this.hear()
      void conn.send({ type: 'watch', watch })
      this.follow()
      this.onChange()
    })
  }

  // A still picture of the other side's share, while we are not watching it and one was kept.
  get remotePicture(): string | null {
    return this.picture.of(this.remoteShareId)
  }

  // Keeps a still picture of the other side's share while it runs and we are not watching it.
  private follow() {
    const share =
      this.remoteScreenOn && !this.mediaWatch.viewing('screen') ? this.remoteShareId : null
    this.picture.follow(share, {
      ask: id => {
        if (this.control?.open) void this.control.send({ type: 'preview', share: id })
      },
      receiver: () =>
        this.media?.peerConnection?.connectionState === 'connected'
          ? (this.transceivers().screen?.receiver ?? null)
          : null,
      changed: () => this.onChange(),
    })
  }

  // The other side is not watching our share and asked for a still picture of it.
  private sendPreview(share: string) {
    if (share !== this.shareId || !this.screen || !this.shareFrom.preview()) return
    if (this.mediaWatch.sends('screen', share)) return
    const place = () => this.place('screen')
    if (this.turn.start(place)) place()
  }

  // What our screen sender spends: the share's own budget while the other side watches it, a
  // still picture's otherwise.
  private screenBudget(): SendBudget {
    if (this.mediaWatch.sends('screen', this.shareId)) return this.shareFrom.target()
    const video = this.screen?.video
    return previewBudget(
      typeof video?.getSettings === 'function' ? video.getSettings().height : undefined
    )
  }

  get watchingScreen() {
    return this.mediaWatch.viewing('screen')
  }

  private trackFor(slot: Slot): MediaStreamTrack | null {
    if (slot === 'mic') return this.local?.getAudioTracks()[0] ?? null
    if (slot === 'cam')
      return this.mediaWatch.sends('camera', this.cameraId) ? this.cameraTrack : null
    if (this.mediaWatch.sends('screen', this.shareId))
      return (slot === 'screenAudio' ? this.screen?.audio : this.screen?.video) ?? null
    // A still picture for a side that is not watching: the picture for a moment, never the audio.
    return slot === 'screen' && this.turn.sending ? (this.screen?.video ?? null) : null
  }

  // PeerJS infers its slots from this first stream. Only these placeholders are
  // needed to negotiate the layout; after connecting, idle slots have no sender track.
  private callStream(): MediaStream {
    return new MediaStream(
      [this.trackFor('mic'), this.silence, this.placeholder, this.screenPlaceholder].filter(
        (track): track is MediaStreamTrack => track !== null
      )
    )
  }

  private transceivers(): Partial<Record<Slot, RTCRtpTransceiver>> {
    const all = this.media?.peerConnection?.getTransceivers() ?? []
    const at = slotLayout(
      all.map(t => t.receiver.track.kind),
      true
    )
    const out: Partial<Record<Slot, RTCRtpTransceiver>> = {}
    for (const [slot, i] of Object.entries(at) as [Slot, number][]) out[slot] = all[i]
    return out
  }

  private place(...slots: Slot[]) {
    const call = this.media
    const pc = call?.peerConnection
    if (!call || !pc) return
    void this.outputSteps
      .run(async () => {
        if (this.media !== call) return
        const at = this.transceivers()
        await Promise.all(
          slots.map(async slot => {
            const sender = at[slot]?.sender
            if (!sender) return
            const track = this.trackFor(slot)
            await setOutputTrack(pc, sender, track)
            if (slot === 'screen' && track && track === this.screen?.video)
              await tuneScreen(sender, this.screenBudget())
          })
        )
      })
      .catch(error => {
        if (this.media === call) {
          logError('call media', cause(error))
          this.onError("Couldn't update this call's media.")
        }
      })
  }

  setMediaChoices({ cameraAllowed: camera, screenAllowed: screen }: MediaSelection) {
    if (!this.choices.set(camera, screen)) return
    if (!camera && this.camOn) this.setCamera(null)
    if (!screen && this.shareOn) this.stopShare()
    if (!this.choices.receives('cam', this.remoteLegacy !== false)) this.remoteCamOn = false
    if (!screen) {
      this.remoteScreenOn = false
    }
    this.updateRemoteOffers()
    if (this.media) this.hear()
    this.onChange()
  }

  get cameraPreview() {
    return this.choices.preview
  }

  async toggleCamera() {
    if (!this.local) return
    if (this.camOn) {
      this.choices.camera.cancel()
      return this.setCamera(null)
    }
    if (!this.placeholder) throw new Error('Video is unavailable in direct calls on this device.')
    await pickCamera(this.choices, this.inputs?.devices, cam => this.setCamera(cam))
  }

  private setCamera(track: MediaStreamTrack | null) {
    this.cameraTrack?.stop()
    this.cameraTrack = track
    this.cameraId = track ? (this.cameraId ?? captureId()) : null
    this.camOn = track !== null
    this.camView = track ? new MediaStream([track]) : null
    if (track)
      track.onended = () => {
        if (this.cameraTrack !== track) return
        this.choices.camera.cancel()
        this.inputs?.devices?.problem(
          'videoinput',
          'Camera disconnected. Choose a camera to try again.'
        )
        this.setCamera(null)
      }
    this.place('cam')
    this.sendCam()
    this.onChange()
  }

  async toggleShare() {
    if (!this.local) return
    if (this.shareOn) return this.stopShare()
    if (!this.screenPlaceholder)
      throw new Error('Screen sharing is unavailable in direct calls on this device.')
    await this.choices.screen.pick(
      () => this.capture(),
      capture => this.startShare(capture, captureId()),
      stopScreen
    )
  }

  // Asks for something else to share and puts it in place of the running share. The other side
  // keeps watching; a closed picker leaves the share as it is.
  async changeShare() {
    if (!this.local || !this.shareOn) return
    await this.choices.screen.pick(
      () => this.capture(),
      capture => {
        const id = this.shareId
        if (!this.screen || id === null) return stopScreen(capture)
        stopScreen(this.screen)
        this.startShare(capture, id)
      },
      stopScreen
    )
  }

  private capture() {
    return captureScreen(this.shareFrom.target(), this.shareFrom.audio(), this.shareFrom.from())
  }

  private startShare(capture: ScreenCapture, id: string) {
    capture.video.onended = () => {
      if (this.screen === capture) this.stopShare()
    }
    this.screen = capture
    this.screenView = new MediaStream([capture.video])
    this.shareId = id
    this.shareOn = true
    this.place('cam', 'screen', 'screenAudio')
    this.sendCam()
    this.onChange()
  }

  // A running share takes the picture and budget this device's share setting names now.
  private retune() {
    const capture = this.screen
    if (!capture) return
    void retuneCapture(capture, this.shareFrom.target())
    this.place('screen')
  }

  private stopShare() {
    if (this.screen) stopScreen(this.screen)
    this.screen = null
    this.screenView = null
    this.shareId = null
    this.shareOn = false
    this.turn.end()
    this.place('cam', 'screen', 'screenAudio')
    this.sendCam()
    this.onChange()
  }

  // Captures are announced independently of whether this listener is watching.
  private sendCam() {
    const { control } = this
    if (control?.open)
      void control.send({
        type: 'cam',
        on: this.camOn,
        share: this.shareOn,
        screen: this.shareOn,
        muted: this.muted,
        sources: this.sources,
      })
  }

  private updateRemoteOffers(ids?: MediaSources) {
    const watch = this.mediaWatch.offer(this.remoteCamOn, this.remoteScreenOn, ids)
    this.remoteShareId = this.mediaWatch.available.screen
    if (watch && this.control?.open) void this.control.send({ type: 'watch', watch })
    this.follow()
  }

  private setLegacy(legacy: boolean | undefined) {
    if (legacy === this.remoteLegacy) return
    this.remoteLegacy = legacy
    if (this.media) this.hear()
    this.place('cam', 'screen')
    if (this.shareOn) this.sendCam()
  }

  // The user accepted a P2P call: until the server names the caller, a connection from it may
  // already arrive. Those are held for a moment and checked once the call is bound.
  expectCall() {
    this.awaiting?.()
    this.awaiting = time().after(HOLD_MS, () => {
      this.awaiting = null
      if (this.binding === null) this.dropHeld()
    })
  }

  // Binds the call the server set up. False when it was already bound to this call.
  bind(b: CallBinding): boolean {
    if (!this.local || this.binding?.callId === b.callId) return false
    this.binding = { ...b }
    this.awaiting?.()
    this.awaiting = null
    const media = this.heldMedia
    const control = this.heldControl
    this.heldMedia = []
    this.heldControl = []
    for (const call of media) this.incomingMedia(call)
    for (const conn of control) this.incomingControl(conn)
    return true
  }

  private dropHeld() {
    for (const c of [...this.heldMedia, ...this.heldControl]) c.close()
    this.heldMedia = []
    this.heldControl = []
  }

  // From the peer the server named for the call we answer, carrying that call's id.
  private fromCaller(conn: MediaConnection | DataConnection) {
    const b = this.binding
    const meta: unknown = conn.metadata
    const callId =
      typeof meta === 'object' && meta !== null ? (meta as { call?: unknown }).call : undefined
    return b !== null && !b.dial && conn.peer === b.peer && callId === b.callId
  }

  private hold<T extends MediaConnection | DataConnection>(list: T[], conn: T) {
    if (this.binding !== null || this.awaiting === null) return false
    const same = list.findIndex(c => c.peer === conn.peer)
    if (same >= 0) list.splice(same, 1)[0].close()
    list.push(conn)
    while (list.length > HELD_MAX) list.shift()?.close()
    return true
  }

  // Never answered without a call the user accepted: anything else is closed without asking.
  private incomingMedia(call: MediaConnection) {
    if (!this.local) return call.close()
    if (this.hold(this.heldMedia, call)) return
    if (!this.fromCaller(call) || this.media !== null) return call.close()
    const peer = this.peer
    const config = this.callIce?.config ?? this.relays.autoConfig()
    if (peer) withConfig(peer, config, () => call.answer(this.callStream()))
    else call.answer(this.callStream())
    this.attach(call)
  }

  private incomingControl(conn: DataConnection) {
    if (!this.local) return conn.close()
    if (this.hold(this.heldControl, conn)) return
    if (!this.fromCaller(conn) || this.control !== null) return conn.close()
    this.attachControl(conn)
  }

  private attachControl(conn: DataConnection) {
    this.control?.close()
    this.control = conn
    this.mediaWatch = new MediaWatch()
    this.place('cam', 'screen', 'screenAudio')
    this.setLegacy(undefined)
    conn.on('open', () => this.sendCam())
    if (conn.open) this.sendCam()
    conn.on('data', d => {
      const msg = d as WireMsg
      if (this.control !== conn) return
      if (msg?.type === 'watch') {
        const watch = readSources(msg.watch)
        if (watch && this.mediaWatch.accept(watch, this.sources)) {
          this.turn.reset()
          this.place('cam', 'screen', 'screenAudio')
        }
        return
      }
      if (msg?.type === 'preview') {
        const asked = previewAsked(msg.share)
        if (asked !== null) this.sendPreview(asked)
        return
      }
      if (msg?.type !== 'cam') return
      this.setLegacy(!('screen' in msg))
      const screen = msg.screen === true && this.choices.screen.allowed
      this.remoteCamOn =
        msg.on === true && this.choices.receives('cam', this.remoteLegacy !== false)
      this.remoteScreenOn = screen
      this.remoteMuted = msg.muted === true
      this.updateRemoteOffers(readSources(msg.sources) ?? undefined)
      if (this.media) this.hear()
      this.onChange()
    })
    conn.on('close', () => {
      if (this.control === conn) {
        this.control = null
        this.remoteCamOn = false
        this.remoteScreenOn = false
        this.remoteMuted = false
        this.remoteShareId = null
        this.mediaWatch = new MediaWatch()
        this.turn.end()
        this.follow()
        this.place('cam', 'screen', 'screenAudio')
        if (this.media) this.hear()
        this.onChange()
      }
    })
  }

  // The caller connects to the callee's tab the server named, with the call's id.
  dial() {
    const b = this.binding
    if (!this.local || b === null || !b.dial || this.media !== null) return
    const peer = this.ensurePeer(true)
    const metadata = { call: b.callId }
    const config = this.callIce?.config ?? this.relays.autoConfig()
    withConfig(peer, config, () => {
      this.attach(peer.call(b.peer, this.callStream(), { metadata }))
      this.attachControl(peer.connect(b.peer, { label: 'call', reliable: true, metadata }))
    })
  }

  private attach(call: MediaConnection) {
    this.media?.close()
    this.media = call
    call.on('stream', () => {
      if (this.media !== call) return
      this.place('cam', 'screen', 'screenAudio')
      this.hear()
      this.onChange()
    })
    call.on('close', () => {
      if (this.media === call) {
        this.media = null
        this.detector.unwatch('remote')
        this.remote = null
        this.remoteScreen = null
        this.onChange()
      }
    })
    call.on('error', err => {
      const manual = this.callIce?.manual ?? null
      this.onError(manual !== null ? failedText(manual) : `P2P call failed: ${err.type}`)
    })
  }

  // The remote side's mic and camera make the stream we show and play; its
  // screen and the screen's audio make the other one.
  private hear() {
    const at = this.transceivers()
    const track = (slot: Slot) =>
      this.choices.track(
        slot,
        at[slot]?.receiver.track ?? null,
        this.remoteLegacy !== false,
        slot === 'mic' || this.mediaWatch.viewing(slot === 'cam' ? 'camera' : 'screen')
      )
    const mic = track('mic')
    this.remote = syncStream(this.remote, [mic, track('cam')])
    this.remoteScreen = syncStream(this.remoteScreen, [track('screen'), track('screenAudio')])
    this.detector.watch('remote', this.remote)
  }

  setMuted(muted: boolean) {
    this.muted = muted
    this.inputs?.setMuted(muted)
    this.sendCam()
    this.onChange()
  }

  endMedia() {
    this.gen += 1
    this.outputSteps = new Serial()
    this.choices.cancelPickers()
    this.binding = null
    this.callIce = null
    this.awaiting?.()
    this.awaiting = null
    this.dropHeld()
    this.remoteLegacy = undefined
    this.mediaWatch = new MediaWatch()
    this.cameraId = null
    this.detector.clear()
    this.media?.close()
    this.media = null
    this.reports.cancel()
    this.control?.close()
    this.control = null
    this.remoteCamOn = false
    this.remoteScreenOn = false
    this.remoteMuted = false
    this.remoteShareId = null
    this.turn.end()
    this.picture.clear()
    this.localSpeaking = false
    this.remoteSpeaking = false
    this.offShare?.()
    this.offShare = null
    for (const track of this.local?.getTracks() ?? []) track.stop()
    this.inputs?.close()
    this.inputs = null
    this.placeholder?.stop()
    this.placeholder = null
    this.screenPlaceholder?.stop()
    this.screenPlaceholder = null
    this.silence?.stop()
    this.silence = null
    this.cameraTrack?.stop()
    this.cameraTrack = null
    if (this.screen) stopScreen(this.screen)
    this.screen = null
    this.camView = null
    this.screenView = null
    this.shareId = null
    this.local = null
    this.remote = null
    this.remoteScreen = null
    this.muted = false
    this.camOn = false
    this.shareOn = false
    this.onChange()
  }
}
