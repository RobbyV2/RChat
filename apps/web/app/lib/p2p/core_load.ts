import type { CheckedWire2 } from './event_v2'
// The P2P core (`crates/p2p`), in its own module (`crates/p2p-wasm`) that a device loads when
// an account first uses P2P. It has no JavaScript build: a device that cannot run WebAssembly
// has no P2P.
import { probeWasm, unavailable } from '../capabilities'
import { rulesBase } from '../perms_load'
import { appModule } from '../api/assets'
import { getBasePath } from '../basePath'
import { anything, parseJson } from '../schema'

export const P2P_MODULE = 'rchat_p2p_wasm'
export const NO_P2P = unavailable('P2P needs WebAssembly, which is turned off here.')

type Bytes = Uint8Array<ArrayBuffer>

// A key chain the module read. Heads, records and keys cross as JSON text.
export interface ChainRead {
  creation(): string
  heads(): string
  top(): number
  frozen(): boolean
  has(d: string): boolean
  verifies(record: string): boolean
  counts(d: string): boolean
  dead(d: string): boolean
  deadKey(key: string): boolean
  under(a: string, b: string): boolean
  primary(head: string): string
  primaryKey(head: string): string
  inForce(head: string): string
  inForceKey(head: string): string
  trusted(head: string): string
  signer(d: string): string
  record(d: string): string | undefined
  records(): string
  recoveryKeys(head: string): string
  atHead(record: string): boolean
  revokes(head: string, revocation: string): boolean
  trustedDevices(certs1: string, certs2: string, revs2: string): string
  tokenOk(token: string): string
  free(): void
}

// What one contact holds about an identity, kept in the module.
export interface Claims {
  receive(m: string, src: string, now: number): void
  setNow(now: number): void
  chain(): ChainRead | undefined
  trusted(): string
  name(cardName?: string): string | undefined
  half(): string | undefined
  accept(ref: string): boolean
  verify(ref: string): boolean
  undo(ref: string): boolean
  held(): string
  warnings(name: string): string
  toJSON(): string
  free(): void
}

// One direction of a session's key epoch, kept in the module.
export interface FrameCipher {
  counter(): number
  bytes(): number
  seal(pt: Uint8Array): Bytes
  open(counter: number, ct: Uint8Array): Bytes
  free(): void
}

// The chunks of one message, put back together in the module.
export interface Reassembler {
  push(pt: Uint8Array): Bytes | undefined
  free(): void
}

// A handshake side, kept in the module. Results with several parts are JSON text.
export interface HsInitiator {
  version(): number
  h1(): Bytes
  agreeH1(bytes: Uint8Array): void
  h2(bytes: Uint8Array): string
  free(): void
}

export interface HsResponder {
  h1(bytes: Uint8Array): Bytes
  h3(bytes: Uint8Array): string
  free(): void
}

// What one session computes, kept in the module.
export interface SessionCore {
  start(): Bytes | undefined
  handshake(kind: number, payload: Uint8Array): string
  install(now: number): void
  open(payload: Uint8Array): Bytes
  assemble(pt: Uint8Array): Bytes | undefined
  seal(msg: Uint8Array): string
  sealChunk(pt: Uint8Array): Bytes
  throttle(now: number): number
  needsRekey(now: number, rekeyMs: number, rekeyBytes: number): boolean
  rekeying(): boolean
  rekeyGen(): number
  rekey(): Bytes | undefined
  onRekey(t: string, h: Uint8Array): string
  switchKeys(now: number): void
  end(): void
  epoch(): number
  hasKeys(): boolean
  answered(): boolean
  bulkKeys(epoch: number): Bytes | undefined
  free(): void
}

// Per-node dial attempts and relay checks, kept in the module.
export interface NodeDialerCore {
  free(): void
  available(ik: string, now: number, immediate: boolean): boolean
  begin(ik: string): number | undefined
  current(ik: string, generation: number): boolean
  dialing(ik: string): boolean
  end(ik: string, generation: number, retry: boolean, now: number, backoff: string): void
  fallback(peer: string, until: number): void
  forget(ik: string): void
  halt(): void
  offered(peer: string, now: number, pinned: boolean): number
  ready(ik: string): void
  remember(ik: string, nonce: string): void
  reset(): void
  slots(live: number, max: number, in_flight: number, priority: boolean): number
  verified(ik: string, nonce: string): boolean
}

export interface OfferGateCore {
  free(): void
  check(now: number, per_minute: number): boolean
  hold(who: string, max: number, per_peer: number): boolean
  release(who: string): void
}

// One room link and the gossip overlay, kept in the module. Frames cross as JSON text.
export interface SyncLinkCore {
  free(): void
  ack(list: string): void
  announce(frontier: string, options: string): string
  answer(now: number, held: string | undefined, query: string): string | undefined
  askCp(at: number): void
  asking(): boolean
  begin(from: string, state: boolean, others: number): string | undefined
  clear(): void
  cpAt(): number | undefined
  cpDone(): void
  cpLate(): boolean
  cp(): boolean
  enqueue(bytes: number): boolean
  events(rid: number, count: number, bytes: number, more: boolean, denied: boolean): string
  expand(from: string, have: string, raw: string, state: boolean): string | undefined
  expects(rid: number): boolean
  fetchNeed(held: string): string | undefined
  finish(rid: number, added?: number): string
  fresh(now: number): boolean
  get(want: string): string | undefined
  hd(): boolean
  held(): boolean
  horizon(): boolean
  inFlight(): string
  later(id: string): void
  need(): string | undefined
  peer(): string
  pending(): boolean
  processed(bytes: number): void
  pulling(): boolean
  push(id: string, bytes: number): boolean
  question(): string | undefined
  receive(frame: string, now: number): string
  reconcile(now: number, heads: number): boolean
  refuse(id: string): void
  reset(): void
  retry(list?: string): void
  rs(): boolean
  serveCp(n: number): boolean
  serve(): boolean
  served(): void
  start(now: number, held: string): boolean
  state(): boolean
  take(rid: number, answer: string): boolean
  unavailable(id: string): boolean
  valid(query: string): boolean
  want(rid: number, held: string, others: string): string | undefined
}

export interface GossipOverlayCore {
  free(): void
  allow(session: number, now: number, incoming: boolean): boolean
  answered(room: string, ik: string, now: number, busy: boolean): void
  ask(room: string, ik: string, now: number): void
  busy(room: string, ik: string, now: number): boolean
  clear(key: string): void
  close(ik: string): void
  keeps(room: string, ik: string, now: number, needs: boolean): boolean
  leave(room: string): void
  need(room: string, now: number, cap: number, target: number, live: number, flying: number): number
  outgoing(room: string, ik: string, linked: boolean): void
  prefer(room: string, ik: string, now: number): void
  preferred(room: string, now: number): string
  prefers(room: string, ik: string, now: number): boolean
  prune(now: number): void
  relay(key: string, now: number, on: boolean, changed: boolean, direct: boolean): boolean
  requested(room: string, ik: string, now: number): boolean
  resample(room: string, keep: string, now: number): string
  settled(room: string, ik: string): void
  victims(room: string, ranked: string, links: string, count: number): string
}

// A peer's filter of the event ids it holds, read in the module.
export interface HaveFilterRead {
  mayHave(id: string): boolean
  free(): void
}

// A sorted set of event ids with their fingerprints, kept in the module.
export interface IdSetCore {
  ids(): string
  size(): number
  has(id: string): boolean
  at(bound?: string): number
  fp(a: number, b: number): string
  split(lo: string, hi?: string): string
  answer(ranges: string): string
  follow(ranges: string): string
  free(): void
}

// The asking side of a reconciliation, kept in the module.
export interface ReconcilerCore {
  next(): string | undefined
  take(answer: string): void
  learned(): string
  free(): void
}

// Who is online in a room, kept in the module. Links are numbers.
export interface PresenceCore {
  seen(ik: string, at: number, hops: number): void
  newer(ik: string, n: number): boolean
  proven(ik: string, at: number, hops: number, n: number, dk: string, sig: string): boolean
  online(now: number): string
  prune(now: number): boolean
  forget(link: number): void
  frame(link: number, now: number, me: boolean, only?: string): string
  signedFrame(link: number, now: number, mine?: string, only?: string): string
  take(list: string, now: number, ok?: string): boolean
  signedNews(entry: string, now: number): number | undefined
  takeProven(entry: string, at: number): boolean
  heard(): string
  free(): void
}

// The ACL evaluator's rooms, kept in the module (resolve_host.ts). Requests and replies cross as
// JSON text.
export interface AclRoomsCore {
  run(request: string): string
  free(): void
}

export interface SealPolicy {
  all(): boolean
  room(room: string): boolean
  rooms(): string
  setRoom(room: string, on: boolean): void
  setAll(on: boolean): void
  seal(room: string, available: boolean, wasSealed: boolean): boolean
  fileSealed(available: boolean, room?: string): boolean | undefined
  free(): void
}

export interface HistoryWalk {
  request(): string | undefined
  visit(id: string, depth: number, parents: string, size?: number): void
  finish(): string
  free(): void
}

export interface PurgeRule {
  fields(): string
  names(at: number, id: string, ts: number, author: string, thread?: string): boolean
  free(): void
}

export interface SearchScan {
  recent(room: string, id: string, sk: string): void
  merge(indexed: string, more: boolean): void
  take(): string
  allows(ch: string, sender: string, file: boolean, ms: number): boolean
  free(): void
}

export interface SearchCandidates {
  intersect(ids: string): void
  any(): boolean
  finish(room: string, max: number): string
  free(): void
}

export interface EvictionScan {
  more(): boolean
  consider(body: string): boolean
  take(bytes: number): void
  finish(): string
  free(): void
}

// The server room keeps checked objects by reference while waiting for ACL parents or time.
export interface ServerQueue {
  clear(): void
  pending(): number
  held(): number
  rejected(id: string): boolean
  waiting(id: string): boolean
  barrier(id: string): boolean
  first(id: string, now: number): number
  missing(): string
  park(id: string, wire: CheckedWire2, received: number, request: string): void
  reject(id: string, keep: number): void
  release(id: string): string
  take(id: string): CheckedWire2 | undefined
  hold(
    id: string,
    wire: CheckedWire2,
    received: number,
    device: string,
    due: number,
    max: number
  ): void
  due(now: number): string
  resume(id: string): CheckedWire2 | undefined
  free(): void
}

export interface CheckpointFetch {
  take(from: string, at: number, n: number, size: number, max: number): number
  free(): void
}

export interface ServerSeals {
  adopt(loaded: ServerSeals): void
  gap(dev: string, id: string, seq: number): void
  covered(dev: string, id: string): number | undefined
  complete(dev: string, id: string): void
  restore(): string
  owed(): boolean
  resume(): void
  clear(): void
  owe(kind: string, after: number): 'now' | 'soon' | 'timer' | 'none'
  free(): void
}

export interface CallAdmission {
  ring(peer: string, now: number, max: number): boolean
  unknown(session: number, id: string, now: number, max: number, remember: number): boolean
  free(): void
}

export interface DirectCall {
  active(): boolean
  bound(): boolean
  matches(peer: string, dk: string): boolean
  view(): string
  pending(now: number): string
  log(outcome: string, now: number): string
  incoming(id: string, peer: string): string
  control(id: string, peer: string, dk: string, op: string): string
  rtc(id: string, peer: string, dk: string, frame: import('./signal').RtcFrame, max: number): string
  activate(now: number): import('./signal').RtcFrame[]
  free(): void
}

export interface VoiceCapacity {
  refresh(limit: number, present: string): void
  has(ik: string): boolean
  over(): boolean
  limit(): number
  free(): void
}

export interface VoiceBudget {
  receive(now: number, rate: number, burst: number): boolean
  send(now: number, max: number): boolean
  free(): void
}

export interface VoiceSeats {
  starts(room: string, ch: string, now: number): string
  apply(
    room: string,
    ik: string,
    frame: string,
    now: number,
    direct: boolean,
    skew: number,
    observedStart: number
  ): boolean
  state(room: string, ik: string, now: number): string
  entries(room: string, ch: string, now: number): string
  count(room: string, ch: string, now: number): number
  channel(room: string, ch: string, now: number): string
  channels(room: string, now: number): string
  demote(room: string, ik: string): void
  roomsOf(ik: string): string
  forget(room: string, ik: string | undefined, gone: boolean): void
  prune(now: number): string
  free(): void
}

export interface ServerGuests {
  apply(room: string, frame: string, via: string, now: number): boolean
  state(room: string, g: string, now: number): string
  channel(room: string, ch: string, now: number): string
  count(room: string, ch: string, now: number): number
  all(room: string, now: number): string
  vias(room: string, ch: string, now: number): string
  forget(room: string, guest?: string): void
  prune(now: number): string
  free(): void
}

export interface ServerNotices {
  keep(id: string, notice: unknown): boolean
  dismiss(id: string): boolean
  rows(): import('./server/notices').LocalNotice[]
  free(): void
}

export interface ServerTimers {
  record(row: string): void
  restore(timers: string, receipts: string, now: number): string
  note(id: string, at: number): number
  sweep(now: number): string
  committed(ids: string): void
  free(): void
}

interface ServerLoad {
  record(
    id: string,
    imported: boolean,
    content: boolean,
    under: number | undefined,
    admitted: boolean
  ): boolean
  header(id: string, imported: boolean, header?: string): boolean
  compact(id: string, wire: string, metadata: string): string
  repairs(): string
  seals(): ServerSeals
  free(): void
}

interface ServerOrder {
  request(): string | undefined
  visit(kind: string | undefined, own: boolean, parents: string, previous: string | undefined): void
  finish(): string
  free(): void
}

interface ServerRoster {
  apply(changes: string): string
  page(cursor: number, full: boolean): string
  free(): void
}
interface ServerSection {
  update(rows: string): string
  free(): void
}

export interface ServerInvites {
  waiting(): boolean
  syncing(ik: string, now: number): boolean
  paused(code: string, now: number): boolean
  settle(links: ServerLinks): void
  decide(
    links: ServerLinks,
    request: string,
    now: number
  ): 'joined' | 'existing' | 'post' | 'used' | 'banned' | 'paused' | 'busy'
  posted(
    ik: string,
    code: string | undefined,
    add: string | undefined,
    now: number,
    ttl: number
  ): void
  due(now: number): string | undefined
  lapse(
    ik: string,
    adds: string,
    now: number,
    limit: number,
    pause: number
  ): 'skip' | 'withdraw' | 'pause'
  free(): void
}

export interface ServerLinks {
  others(): string
  candidates(): string
  settling(now: number, settle: number): boolean
  active(now: number, cut: number): boolean
  lost(now: number, cut: number): boolean
  cutOut(ik: string, now: number, cut: number): boolean
  coMember(ik: string, preferred: boolean): boolean
  access(
    ik: string,
    preferred: boolean,
    redeeming: boolean,
    now: number,
    cut: number
  ): 'full' | 'state' | undefined
  free(): void
}

export interface ServerTransferMarks {
  note(dev: string, seq: number): void
  chunks(members: string, bans: string, per: number): string
  free(): void
}

export interface ServerEffects {
  holds(kind: string, content: string, id: string, me: string, ts: number, now: number): boolean
  free(): void
}

export interface ServerReplay {
  renamed(old: string, next: string): void
  rewrite(content: string): string
  free(): void
}

export interface ServerBanDeadlines {
  sync(rows: string): string
  free(): void
}

interface ServerRoleWrite {
  refusal(): 'permission' | 'noSpace' | 'mention' | 'timer' | undefined
  kind(): string
  target(): string | undefined
  content(seen: string | undefined, signedMs: number): string
  free(): void
}

export interface BulkServiceCore {
  enqueue(h: string, block: number, max: number): 'queued' | 'duplicate' | 'busy'
  begin(): string | undefined
  active(): boolean
  release(): void
  revoke(h: string): number | undefined
  cancel(h: string, block: number): boolean
  control(): number
  beginControl(max: number): boolean
  endControl(): void
  excessive(cancel: boolean, now: number, period: number, free: number): boolean
  strike(now: number, period: number, count: number): number
  granted(h: string, now: number, grace: number): void
  recent(h: string, now: number): boolean
}

export interface BulkPipeCore extends BulkServiceCore {
  free(): void
  start(epoch: number): Bytes | undefined
  handshake(wire: Uint8Array): number | undefined
  install(send: Uint8Array, recv: Uint8Array): Bytes | undefined
  seal(part: Uint8Array): Bytes
  block(hash: Uint8Array, index: number, offset: number, data: Uint8Array): Bytes
  message(body: Uint8Array): void
  take(): Bytes | undefined
  receive(wire: Uint8Array): string
  hash(): string | undefined
  index(): number | undefined
  offset(): number | undefined
  data(): Bytes
  bytes(): number
}

export interface FileMetadataCore {
  offset(): number
  receive(answer: string): 'more' | 'complete' | 'mismatch' | 'denied' | 'unavailable' | 'malformed'
  // Consumes this table, returning bytes only for a verified root.
  verified(): Bytes | undefined
}

export interface FileBlocksCore {
  readonly size: number
  readonly pending: number
  readonly received: number
  reserve(): number | undefined
  release(i: number): void
  add(i: number): void
  has(i: number): boolean
}

export interface PictureGateCore {
  free(): void
  candidate(ik: string, h: string): boolean
  offers(ik: string, h: string, stored: string): string
  holders(h: string): string
  received(
    ik: string,
    h: string,
    pixels: number,
    animated: boolean,
    bytes: number,
    offers: string
  ): string
}

export interface MoveFrameCore {
  size(): number
  last(): boolean
  header(): Bytes
  nonce(): Bytes
  aad(id: string): Bytes
  free(): void
}

export interface MoveFileCore {
  meta(): string
  index(): number
  complete(): boolean
  append(length: number, hash: Uint8Array): boolean
  verified(): Bytes | undefined
  free(): void
}

export interface MoveDumpCore {
  chunk(bytes: Uint8Array): string | undefined
  newer(): boolean
  finish(): string | undefined
  free(): void
}

export interface HostedServeCore {
  admit(user: string, now: number): boolean
  release(user: string): void
  active(): number
  free(): void
}

export interface HostedUploadCore {
  ack(bytes: number): void
  poll(now: number, buffered: number): number
  free(): void
}

export interface HostedDownloadCore {
  legacyCap(): number
  meta(size: number, legacy: boolean): void
  check(count: number): void
  chunk(bytes: Uint8Array): number
  stored(count: number): number
  end(): void
  finish(): boolean
  free(): void
}

export interface P2pModule {
  HostedServe: new () => HostedServeCore
  HostedUpload: new (
    bytes: number,
    acks: boolean,
    deadline: number,
    stall: number
  ) => HostedUploadCore
  HostedDownload: new (bytes?: number, hash?: string) => HostedDownloadCore
  hostedTokenUser(
    key: Uint8Array,
    token: string,
    id: string,
    user: string,
    local: string,
    from: string,
    now: number
  ): string | undefined
  hostedDeadline(bytes: number): number
  MoveDump: new (max: number) => MoveDumpCore
  readPeerSignal(kind: string, text: string): string
  moveDumpHeader(id: string, at: number): string | undefined
  moveSectionAad(kdf: string, salt: string): Bytes | undefined
  validMoveIdentity(ik: Uint8Array, dk: Uint8Array, facts: string): boolean
  rotateMoveDevice(
    ik: Uint8Array,
    next: Uint8Array,
    history: string,
    at: number,
    label: string,
    kept: number
  ): string | undefined
  moveFilesHeader(id: string, salt: string): Bytes | undefined
  parseMoveHeader(line: Uint8Array): string | undefined
  moveFrame(index: bigint, body: number, last: boolean): MoveFrameCore | undefined
  parseMoveFrame(index: bigint, header: Uint8Array): MoveFrameCore | undefined
  parseMoveFile(body: Uint8Array, max: number): MoveFileCore | undefined
  BulkPipe: new (opener: boolean, nonce: Uint8Array) => BulkPipeCore
  FileBlocks: new (size: number) => FileBlocksCore
  FileMetadata: new (root: string, size: number, limit: number) => FileMetadataCore
  fileCredit(credit: number): number | undefined
  fileHashPage(size: number, data: Uint8Array, from: number, limit: number): string | undefined
  fileFits(bytes: number): boolean
  fileBlockLength(bytes: number, i: number): number | undefined
  PictureGate: new (facts: string) => PictureGateCore
  fileKeepOk(seconds: number): boolean
  filesExpired(seconds: number, at: number, now: number): boolean
  serverReportsPending(rows: string, sent: string, now: number): string
  serverReportsAdmit(rows: string, from: string): string
  serverLogged(kind: string, rules?: number): boolean
  serverRoleHistory(events: string, page: string): string
  serverPurgeFields(raw: string, composing: boolean): string | undefined
  serverPurgeAuthors(senders: string, max: number): string
  serverMemberPlan(roster: string, gate: string): string
  serverWaiting(roster: string, role: string): string
  serverAdmissionBatch(): number
  serverHeld(rows: string): string
  serverAcceptsAnswers(raw: string, questions: number, choices: number): boolean
  CallAdmission: new () => CallAdmission
  DirectCall: new (
    id: string,
    room: string,
    peer: string,
    video: boolean,
    start: number,
    source?: string
  ) => DirectCall
  recoverCall(id: string, video: boolean, since: number | undefined, now: number): string
  signVoice(sk: Uint8Array, ik: string, frame: string): string
  verifyVoice(ik: string, frame: string): string
  VoiceCapacity: new (
    limit: number,
    me: string,
    joined: number,
    incumbents: string
  ) => VoiceCapacity
  VoiceBudget: new () => VoiceBudget
  VoiceSeats: new (ttl: number) => VoiceSeats
  ServerGuests: new (ttl: number) => ServerGuests
  ServerNotices: new () => ServerNotices
  serverGuestStatus(rows: string, now: number, voice: boolean): string
  serverInviteParse(text: string, link: boolean): string | undefined
  serverInviteEncode(raw: string, link: boolean): string | undefined
  serverInviteHash(secret: string): string | undefined
  ServerInvites: new () => ServerInvites
  ServerRoleWrite: new (request: string, facts: string) => ServerRoleWrite
  serverDenyEnded(kind: string, body: string, version: number | undefined, now: number): boolean
  ServerEffects: new (summary: string) => ServerEffects
  ServerTransferMarks: new () => ServerTransferMarks
  serverMigrated(owners: string, records: string): string
  serverMigrationDiff(expected: string, actual: string): string
  serverCarryAck(state: string, now: number): string
  serverCarryMember(kind: string, ik: string, state: string, now: number): string
  serverGuardText(message: string): string
  serverGuardEvent(draft: string, facts: string): string
  ServerReplay: new () => ServerReplay
  serverUnbanWait(mine: boolean, random: number): number
  ServerBanDeadlines: new () => ServerBanDeadlines
  serverSupportsTimeout(version?: number): boolean
  serverSupportsAdmin(version?: number): boolean
  serverPermissions(request: string | undefined, facts: string): string
  serverLayout(request: string, state: string): string
  serverRolePosition(positions: string, cap: number, step: number): number | undefined
  ServerLinks: new (snapshot: string) => ServerLinks
  ServerRoster: new () => ServerRoster
  ServerSection: new () => ServerSection
  ServerSeals: new () => ServerSeals
  ServerTimers: new () => ServerTimers
  ServerLoad: new (room: string, rules: number) => ServerLoad
  ServerOrder: new (parents: string, device: string | undefined, kinds: string) => ServerOrder
  serverRefusal(
    kind: string,
    acl: boolean,
    conflict: boolean,
    upgraded: boolean,
    verifying: boolean
  ): 'conflict' | 'transferred' | 'verifying' | undefined
  serverAction(
    plan: string,
    chain: string,
    content: boolean
  ): 'unknown' | 'conflict' | 'sync' | 'mark' | 'sign'
  serverPosition(plan: string, chain: string, heads: string): string
  serverSignedMs(now: number, parent: number, after?: number): number
  serverCommand(intent: string, facts: string): string
  serverSeparator(id: string, row: string): string
  serverRoleMeta(id: string, row: string, patch: string, max: number): string
  serverSealState(
    rules: number | undefined,
    vouched: boolean,
    received: number,
    now: number,
    wait: number
  ): 'verified' | 'pending' | 'unverified' | undefined
  serverSealCovers(raw: string, room: string, dev: string, seq: number): boolean
  serverSealHead(
    raw: string,
    room: string,
    dev: string,
    me: string,
    outbox: string | undefined
  ): boolean
  ServerQueue: new () => ServerQueue
  serverTick(request: string, now: number, storeAt: number, wantAt: number): string
  serverRestore(request: string): string
  serverPurge(
    hidden: string,
    previous: string,
    partial: boolean,
    pressure: boolean,
    now: number,
    after: number
  ): string
  serverGate(
    member: string,
    passage: boolean,
    joinedOnly: boolean
  ): 'all' | 'joined' | 'acl' | 'none'
  serverPushable(gate: string, acl: boolean, visible: boolean): boolean
  serverPage(rows: string, bytes: number, now: number, more: boolean): string
  CheckpointFetch: new () => CheckpointFetch
  checkpointChunk(): number
  checkpointWanted(request: string, now: number, retry: number): boolean
  checkpointOffer(request: string): string | undefined
  EvictionScan: new (
    ballots: boolean,
    need: number,
    max: number,
    walk: number,
    grace: number,
    now: number
  ) => EvictionScan
  historyRemoval(mode: string, unreadable: boolean, timed: boolean, purged: boolean): string
  pingRecord(input: string): string
  historyPosition(entry: string): string | undefined
  historyFrontier(current: string, arrival: string): string
  historyFull(current: string, incoming?: number): string | undefined
  historyChain(current: string, id: string, seq: number, acl: boolean): string
  evictionOrder(keys: string, amounts: string, me: string): string
  HistoryWalk: new (
    start: string,
    stop: string,
    targets: string,
    steps: number,
    count: number,
    bytes: number
  ) => HistoryWalk
  copyReceipt(follow: string, original: string): string
  expiresMs(sent: number, received: number, seconds: number): number | undefined
  historyExpired(deadline: number | undefined, already: boolean, now: number): boolean
  historyShorten(deadline: number | undefined, until: number | undefined): number | undefined
  historyCopyStep(
    relation: 'event' | 'target' | 'thread',
    sameRoom: boolean,
    timed: boolean,
    expired: boolean,
    followEdit: boolean,
    target: boolean,
    thread: boolean
  ): 'target' | 'thread' | 'omit' | 'keep'
  shareLive(rows: string, now: number, hourMs: number, hours: number): string
  shareTotal(rows: string): string
  shareAdd(rows: string, now: number, bytes: number, hourMs: number): string
  withinShare(rows: string, bytes: number, fraction: number, cap: number, space: number): boolean
  PurgeRule: { read(content: string): PurgeRule | undefined }
  searchRowBytes(room: string, token: string, id: string, head: string): number
  searchPlanned(words: string, held: string, max: number): string
  SearchScan: new (max: number, filters: string) => SearchScan
  SearchCandidates: new (rows: string, before?: string) => SearchCandidates
  pingRetention(rows: string, existing: number, now: number, keepMs: number, max: number): string
  markablePings(log: string, opened: string, counters: string): string
  storeSchema(): string
  searchRow(key: Uint8Array, id: number, room: string, word: string): string
  searchRows(key: Uint8Array, id: number, room: string, word: string, exact: number): string
  SealPolicy: new (all: boolean, rooms: string) => SealPolicy
  sealBatch(): number
  partKey(root: string, block: number): string | undefined
  sealPhase(rekey: boolean, current: string, advance: boolean): string | undefined
  resyncRoom(kept: string, joined: string, now: number): string
  p2pVersion(): string
  limitFit(name: string, value: number): number | undefined
  canonicalOf(text: string): string | undefined
  keyBytes(id: string): Bytes | undefined
  signTagged(sk: Uint8Array, tag: string, body: string): string
  verifyTagged(pk: string, tag: string, body: string, sig: string): boolean
  verifyTaggedStrict(pk: string, tag: string, body: string, sig: string): boolean
  signCert(ik: Uint8Array, dk: Uint8Array, created: number, label: string): string
  isCert(x: string): boolean
  verifyCert(x: string, ik?: string): boolean
  hybridPublicOf(sk: Uint8Array): Bytes
  hybridSign(sk: Uint8Array, msg: Uint8Array): Bytes
  upgradeStatement(sk: Uint8Array): Bytes
  signHcert(ik: Uint8Array, dk: Uint8Array): string
  verifyHybrid(ik: string, dk: string, statement: Uint8Array, hcert: string): Bytes | undefined
  verifyHybridSig(key: Uint8Array, msg: Uint8Array, sig: Uint8Array): boolean
  verifyCofactored(pk: Uint8Array, msg: Uint8Array, sig: Uint8Array): boolean
  runSigJob(hybrid: boolean, key: Uint8Array, msg: Uint8Array, sig: Uint8Array): boolean
  pinDigest(pin: Uint8Array): string
  keyDigest(keyh: string): string | undefined
  hybridKeyOf(id: string, keyh: string): Bytes | undefined
  isHybridSig(x: string): boolean
  hybridSignTagged(sk: Uint8Array, tag: string, body: string): string
  verifyHybridTagged(keyh: string, tag: string, body: string, sig: string): boolean
  signRevocation(ik: Uint8Array, dk: string, revokedAt: number, successor?: string): string
  verifyRevocation(x: string, ik?: string): boolean
  cleanName(raw: string): string
  signProfile(ik: Uint8Array, name: string, updated: number, color?: string): string
  verifyProfile(x: string, ik?: string): boolean
  signSuccession(old: Uint8Array, next: Uint8Array, at: number): string
  verifySuccession(x: string): boolean
  bindingMessage(sub: string, ts: number): Bytes
  bindingProof(ik: Uint8Array, sub: string, ts: number): string
  fingerprint(ik: string): string
  base32(bytes: Uint8Array): string
  peerId(dk: Uint8Array): string
  joinToken(dk: Uint8Array, id: string, challenge: string): string
  recordId(record: string): string | undefined
  isCreation(x: string): boolean
  isChainRecord(x: string): boolean
  chainKeyOf(sk: Uint8Array): string
  makeCreation(ik: Uint8Array, rk: Uint8Array, pk: string, at: number): string
  makeRecord(
    kind: 'recovery' | 'reset' | 'removal',
    ik: string,
    rk: Uint8Array,
    next: Uint8Array | undefined,
    prev: string,
    pk: string,
    keep: string,
    at: number
  ): string
  readKeys(x: string): string | undefined
  readChain(cr: string, records: string): ChainRead
  signCertV2(
    pk: Uint8Array,
    ik: string,
    n: number,
    dk: string,
    created: number,
    label: string
  ): string
  verifyCertV2(x: string, ik?: string): boolean
  signRevocationV2(
    by: Uint8Array,
    ik: string,
    pk: string,
    n: number,
    dk: string,
    revokedAt: number,
    successor?: string
  ): string
  isRevocationV2(x: string, ik?: string): boolean
  verifyRevocationV2(x: string, by: string, ik?: string): boolean
  revocationSigner(r: string, keys: string): string | undefined
  signProfileV2(
    pk: Uint8Array,
    ik: string,
    n: number,
    name: string,
    updated: number,
    color?: string
  ): string
  verifyProfileV2(x: string, ik?: string): boolean
  signSuccessionV1(old: Uint8Array, newRk: Uint8Array, newCr: string, at: number): string
  signSuccessionV2(
    oldKey: Uint8Array,
    old: string,
    head: string,
    newRk: Uint8Array,
    newCr: string,
    at: number
  ): string
  isSuccessionV1(x: string): boolean
  verifySuccessionV1(x: string, newCr: string): boolean
  isSuccessionV2(x: string): boolean
  verifySuccessionV2New(x: string, newCr: string): boolean
  succession2SignedBy(x: string, by: string): boolean
  verifySuccessionV2(x: string, newCr: string, by: string): boolean
  readSuccession(x: string): string | undefined
  bindingProof2(pk: Uint8Array, sub: string, ik: string, head: string, ts: number): string
  bindingHead2(sub: string, request: string): string | undefined
  safetyKey(ik: string, rk?: string): Bytes
  safetyHalf(ik: string, rk?: string): string
  Claims: {
    new (ik: string, src: string, first: string, now: number, lim: string): Claims
    parse(x: string, lim: string): Claims | undefined
  }
  warningText(code: string, name: string): string
  serverSuccClaims(writes: string): string
  rankRestore(rk: string, ids: string, crs: string, recs: string): string
  protection(events: string, ids: string, ghosts: string): string
  droppedBy(
    events: string,
    ids: string,
    ghosts: string,
    r: string,
    set: string,
    devCap: number
  ): string
  voidDevice(events: string, cut: string, ids: string, a: string, dev: string): boolean
  creationOf(e: string, a: string): string | undefined
  carriedOf(e: string, a: string): string
  signerOf(e: string): string
  contentHash(c: string): string | undefined
  sizeOf(x: string): number
  isAttachment(x: string): boolean
  checkContent(kind: string, c: string): boolean
  contentMax(c: string): number
  fitContent(c: string): string | undefined
  fitForward(c: string): string
  filesOf(kind: string, c: string): string
  copyFiles(c: string): string
  readFwdSrc(fwd: string): string
  eventId1(core: string): string | undefined
  eventIdBytes1(core: string): Bytes | undefined
  buildEvent1(
    ik: Uint8Array,
    dk: Uint8Array,
    room: string,
    kind: string,
    c: string,
    prev: string,
    depth: number,
    ts: number
  ): string
  validate1(raw: string, room: string, members: string | undefined, devices: string): string
  claimedId1(raw: string): string | undefined
  authorizeTarget(ev: string, target?: string): boolean
  targetOf(kind: string, c: string): string | undefined
  effTsOf(ts: number, receivedAt: number, prev: Float64Array): number
  sortKeyOf(effTs: number, depth: number, id: string): string
  newerEvent(ev: string): boolean
  refusedFor(why: string, id?: string): string
  eventId2(core: string): string | undefined
  eventIdBytes2(core: string): Bytes | undefined
  identitySigned(rules: string | undefined, L: string, t: string): boolean
  buildEvent2(
    ik: Uint8Array,
    dk: Uint8Array,
    srv: string | undefined,
    t: string,
    L: string,
    c: string,
    chain: string,
    ts: number,
    rules: string | undefined
  ): string
  checkWire2(
    raw: string,
    srv: string | undefined,
    rules: string | undefined,
    signed: boolean
  ): string
  claimedId2(raw: string): string | undefined
  sigJobs(id: string, wire: string): string
  headerOk(id: string, x: string, srv: string, rules?: string): boolean
  upgradeInput(srv: string, g: string): Bytes
  signUpgrade(ik: Uint8Array, srv: string, g: string, rules?: string): string
  upgradeSigOk(ik: string, srv: string, g: string, sig: string, rules?: string): boolean
  revokeInput(srv: string, c: string): Bytes
  signRevocation2(ik: Uint8Array, srv: string, dk: string, seen: number): string
  ownRevocation(ik: Uint8Array, srv: string, dk: string, seen: number, rules?: string): string
  signRevocation6(ik: Uint8Array, srv: string, dk: string, seen: number): string
  signRotation2(
    ik: Uint8Array,
    srv: string,
    dev: string,
    iprev: string | undefined,
    c: string
  ): string
  ownRotation(
    ik: Uint8Array,
    srv: string,
    dev: string,
    iprev: string | undefined,
    c: string,
    rules?: string
  ): string
  aclEvOf(id: string, wire: string): string
  contentEvOf(id: string, wire: string): string
  registerRead(kind: string, c: string): string
  registerKept(kind: string, writes: string, intake?: string): string
  frameOrigin(text: string): string | undefined
  frameLinksOf(raw: string): string
  postMark(c: string): string | undefined
  intakeContent(old: string | undefined, ch: string, change: string): string
  announcementContent(old: string | undefined, ch: string, change: string): string
  parseVisitors(raw: string): string
  visitorsContent(current: string | undefined, change: string): string | undefined
  encodeFrame(kind: number, payload: Uint8Array): Bytes
  frameType(raw: Uint8Array): number
  gcmSeal(key: Uint8Array, nonce: Uint8Array, pt: Uint8Array): Bytes
  gcmOpen(key: Uint8Array, nonce: Uint8Array, ct: Uint8Array): Bytes
  dataPayload(epoch: number, counter: number, ct: Uint8Array): Bytes
  parseData(payload: Uint8Array): string
  chunk(msg: Uint8Array): string
  messageFault(bytes: Uint8Array): string | undefined
  readCaps(x?: string): string | undefined
  blobRootOf(size: number, flat: Uint8Array): string
  haveFilter(ids: string): string
  NodeDialer: new () => NodeDialerCore
  OfferGate: new () => OfferGateCore
  pingWhat(raw: string): string | undefined
  pingLog(raw: string): string
  pingUnread(seen: boolean, thread: boolean, seq: number, read: number): boolean
  pingVisible(
    direct: boolean,
    blocked: boolean,
    peer: boolean,
    contact: boolean,
    joined: boolean,
    channel: boolean
  ): boolean
  pingInView(kind: string, filter: string | undefined, direct: boolean, place?: string): boolean
  pingPage(rows: string, cursor: string | undefined, size: number): string
  pingTargets(list: string, shown: string, filter?: string, place?: string): string
  pingCounts(keys: string): string
  pingDeltas(entries: string): string
  signedRoles(raw: string): string
  threadCandidates(pings: string, events: string): string
  liveThreadPings(rows: string, shown: string): string
  deadThreadCounts(counts: string, pings: string, live: string): string
  badgeState(
    exp: number | undefined,
    waiting: boolean,
    now: number
  ): 'confirmed' | 'unchecked' | 'expired' | undefined
  badgeSlot(raw: string): string | undefined
  badgeVerdict(slot: string, token: string, verdict: string, now: number): string
  badgeTwin(contacts: string, ik: string, sub: string): string | undefined
  badgeAction(
    slot: string,
    limits: string,
    now: number,
    offer?: string
  ): 'warn' | 'check' | 'todo' | 'recheck' | 'forget' | undefined
  ownBadgeAction(
    own: string,
    ik: string,
    sub: string | undefined,
    now: number,
    refreshMs: number
  ): 'disable' | 'refresh' | undefined
  draftTarget(key: string): string | undefined
  readScheduled(raw: string): string | undefined
  changeScheduled(row: string, action: string): string
  scheduledWake(rows: string, now: number): number | undefined
  scheduledDue(
    state: string,
    next: number,
    now: number,
    late: number
  ): 'send' | 'missed' | undefined
  scheduledSplit(row: string): string
  changeCounts(old: string, channel: boolean, change: string): string
  threadPingTotal(threads: string): number
  latestPreview(choices: string): string
  senderPreviews(raw: string, shown?: string): string
  visibleEmbeds(cards: string, removed: string, other: boolean): string
  dmView(marks: string, author: string, me: string, line: boolean, editable: boolean): string
  dmReactionTime(marks: string, me: string, kind: string, key: string): number | undefined
  dmHeader(heads: string, now: number, after?: number): string
  dmDraft(msg: string, peer: string, names: string): string
  mentionsIn(body: string, names: string): boolean
  dmThreadRoot(
    room: string,
    source: string,
    kind: string,
    nested: boolean,
    gone: boolean,
    sending: boolean
  ): boolean
  dmThreads(rows: string): string
  shownNumber(ms: number): number
  shownNumbers(times: Float64Array): Float64Array
  shownCall(sender: string, ms: number, call: string): string
  shownMessage(row: string): string
  dmRoomId(a: string, b: string): string | undefined
  peerConversations(me: string, rows: string, pins: string): string
  pipeAsk(payload: string): string | undefined
  foldName(value: string): string
  cleanIntro(raw: string, max: number): string
  contactLookalike(rows: string, contact: string, before?: string): string | undefined
  mergeCerts(have: string, add: string, ik: string, revs: string, max: number): string
  mergeRevocations(have: string, add: string, ik: string, max: number): string
  blankContact(ik: string, now: number, host: string): string
  changeContact(have: string, change: string): string | undefined
  contactRequest(have: string | undefined, request: string, now: number, limits: string): string
  overflowRequests(rows: string, max: number): string
  identityConflict(dk: string, ours: string, certs: string, revs: string): boolean
  sendHello(peer: string, fields: string, max: number): string
  sendProfile(peer: string, fields: string): string
  readHello(msg: string, ik: string, dk: string, cert: string, max: number): string | undefined
  sendYours(certs: string, revs: string, max: number): string
  checkYours(msg: string, ik: string, dk: string, ours: string, max: number): string
  offerDevice(
    src: string,
    to: string,
    proof: string,
    relays: string,
    now: number,
    skew: number
  ): string | undefined
  sasRoute(
    start: boolean,
    live: boolean,
    mutual: boolean,
    same_peer: boolean,
    same_txn: boolean
  ): string
  nodeBudget(limits: string, rooms: number): string
  nodeVictim(held: string, _new: string, budget: string): number | undefined
  probeOld(
    mine: string,
    peer: string,
    initiated: boolean,
    other: string,
    old_initiated: boolean
  ): boolean
  headsDigest(frontier: string): string
  SyncLink: new (limits: string) => SyncLinkCore
  GossipOverlay: new (limits: string) => GossipOverlayCore
  HaveFilter: { read(raw: string): HaveFilterRead | undefined }
  salted(salt: string, ik: string): number
  weightOf(c: string): number
  rankCandidates(list: string, salt: string): string
  IdSet: new (ids: string) => IdSetCore
  Reconciler: new (ids: string) => ReconcilerCore
  parseRanges(x: string, max: number): string | undefined
  Presence: new (me: string, ttl: number, max: number, step: number) => PresenceCore
  AclRooms: new () => AclRoomsCore
  inflateRaw(input: Uint8Array, max: number): Bytes
  storeRaw(data: Uint8Array): Bytes
  checkCard(x: string): string | undefined
  decodeCard(text: string): string | undefined
  verifyCode(mine: string, theirs: string, nonce: Uint8Array): string | undefined
  parseVerifyCode(text: string): string | undefined
  FrameCipher: new (key: Uint8Array) => FrameCipher
  Reassembler: new (max?: number) => Reassembler
  HsInitiator: new (me: string, dialed: string, purpose: string, version: number) => HsInitiator
  HsResponder: new (me: string, from: string, purpose: string, versions: Uint8Array) => HsResponder
  SessionCore: new (
    initiator: boolean,
    me: string,
    peer: string,
    offer: number,
    framesPerSec: number,
    frameBurst: number,
    now: number
  ) => SessionCore
}

type Built = P2pModule & {
  default: (init: { module_or_path: string | WebAssembly.Module }) => Promise<unknown>
}

// Pages compile the core once. Each worker instantiates it in its own realm,
// without sharing linear memory, keys or state. File-based hosts load by URL.
let compiled: { base: string; module: WebAssembly.Module } | null = null
const sent = new WeakSet<object>()
export function postWithCore(
  worker: { postMessage(m: unknown, transfer?: Transferable[]): void },
  request: { base: string } & Record<string, unknown>,
  transfer: Transferable[] = []
) {
  if (compiled?.base === request.base && !sent.has(worker)) {
    try {
      worker.postMessage({ ...request, compiled: compiled.module }, transfer)
      sent.add(worker)
      return
    } catch (e) {
      if (!(e instanceof DOMException && e.name === 'DataCloneError')) throw e
      // The browser can't clone modules. The worker can still load from its URL.
      sent.add(worker)
    }
  }
  worker.postMessage(request, transfer)
}

export const p2pModule =
  (from: string, wasm = probeWasm, shared?: WebAssembly.Module) =>
  async (): Promise<P2pModule> => {
    if (!wasm()) throw new Error(NO_P2P)
    const path = from + '/' + P2P_MODULE
    const [built, module] = await Promise.all([
      import(/* webpackIgnore: true */ /* turbopackIgnore: true */ path + '.js') as Promise<Built>,
      shared ??
        (from === getBasePath() + '/wasm'
          ? appModule('/wasm/' + P2P_MODULE + '_bg.wasm')
          : undefined),
    ])
    await built.default({ module_or_path: module ?? path + '_bg.wasm' })
    if (module) compiled = { base: from, module }
    return built
  }

let mod: P2pModule | null = null
let loading: Promise<void> | null = null

// Resolves once the core is loaded. A failed load rejects, and a later call tries again.
export const ready = (load: () => Promise<P2pModule> = p2pModule(rulesBase())): Promise<void> =>
  (loading ??= load().then(
    loadedModule => {
      mod = loadedModule
    },
    (e: unknown) => {
      loading = null
      throw e
    }
  ))

export const loaded = () => mod !== null

export const unload = () => {
  compiled = null
  mod = null
  loading = null
}

// The loaded module. Everything of the core needs it loaded first.
export const core = (): P2pModule => {
  if (!mod) throw new Error(NO_P2P)
  return mod
}

// A JSON answer of the module: what its serializer wrote for the type the caller names.
export const answer = <T>(text: string): T => {
  const read = parseJson(text, anything)
  if (!read.ok) throw new Error('The P2P module answered something that is not JSON.')
  return read.value as T
}
