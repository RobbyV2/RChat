// End-to-end encryption on this tab: once the account has an encryption device bound to this
// session and the instance has encryption on, it keeps the device's groups in sync, answers the
// delivery service's requests and keeps its KeyPackages stocked. The groups' states show here.
import { sendTo } from '../asks'
import type {
  Annotation,
  Device,
  DeviceCert,
  EncryptionApplication,
  EncryptionApplicationKeys,
  EncryptionChat,
  Directory,
  DmSummary,
  E2eeSend,
  Evidence,
  Message,
  ReAuthBody,
  UserRef,
} from '../api/gen'
import { refusalOf, statusOf } from '../api_errors'
import { cleanFile, keepsPhotoDetails } from '../photo_details'
import type { AccountSession } from '../client/session'
import { e2eeApi, treeOf } from '../e2ee/api'
import { parseCallFrame, wireFrame, type SeenOffers } from '../e2ee/call_frames'
import { defaultChoice, type DmCallChoice } from '../e2ee/call_mode'
import { dmCalls, type DmCallView } from '../e2ee/dm_call'
import type { CallLinks } from '../rtc'
import { e2eeSupported } from '../sfu/e2ee'
import {
  deviceLabel,
  unapprovedAlarms,
  type Alarm,
  type ApproveQr,
  type Checked,
  type Revoked,
  type Setup,
} from '../e2ee/devices'
import {
  approveByPhrase,
  currentHeader,
  fillGap,
  makeBackup,
  resealBackup,
  restore,
  uploadEpochs,
  type BackupApi,
  type BackupDeps,
  type PhraseApproval,
} from '../e2ee/backup'
import { seed as phraseSeed } from '../backup_phrase'
import { ask as asks } from '../asks'
import { mls, scopeOf, type Mls } from '../e2ee/mls_client'
import type { PageHandler } from '../e2ee/owner_tab'
import { E2EE_PREFS, e2eePrefsSetting, type E2eePrefs } from '../e2ee/prefs'
import { RESUME_GAP_MS, resumed } from '../e2ee/resume'
import { resumeAfter } from '../platform/background'
import {
  incomingSas,
  parseSasFrame,
  startSas,
  type Sas,
  type SasDeps,
  type SasState,
} from '../e2ee/sas'
import {
  stateOf,
  trustBook,
  type AccountTrust,
  type TrustBook,
  type TrustRecord,
} from '../e2ee/trust'
import { b64u, unb64u } from '../e2ee/bytes'
import { messageInner, openMessage, proofOf, type ContentDeps, type Shown } from '../e2ee/content'
import { checkForward, forwardOf, revealOf, type Forward } from '../e2ee/forward'
import { encodedFits } from '../e2ee/envelope'
import { FILE_KEY, imageFacts, openFile, sealFile } from '../e2ee/file_seal'
import { mediaBlobOf } from '../asks'
import {
  MissingEpoch,
  NOTE_ROW,
  noteInner,
  noteKind,
  openNote,
  view,
  type Note,
  type NoteBody,
  type SealedView,
} from '../e2ee/annotations'
import type { Inner, Row } from '../e2ee/envelope'
import { sealedPoll } from '../e2ee/polls'
import type { PeerPoll, PollDef } from '../p2p/polls'
import type { FileKey } from '../e2ee/file_seal'
import {
  DM_MODES,
  decide,
  dmModesSetting,
  localOf,
  withLocal,
  withOwnSend,
  type DmModes,
  type DmView,
  type HoldReason,
} from '../e2ee/dm_mode'
import {
  SYNC_EVENT,
  type GroupStatus,
  type Holds,
  type Progress,
  type SyncEvent,
  type SyncSite,
} from '../e2ee/sync'
import { exportKeys, importKeys, type KeysImported } from '../e2ee/keys_file'
import { defaultKdf, kdfBounds, type KdfWatch } from '../p2p/transfer'
import { limitsFor } from '../p2p/user_limits'
import type { Local } from '../p2p/limits'
import { limitsOf } from '../instance_limits'
import type { RChatState } from '../store_types'
import { errorText, type GetState, type Handlers, type SetState } from './ctx'
import { ops } from '../api/gen'

export interface E2eeState {
  groups: Record<string, GroupStatus>
  // This device's DM call with signed frames, while it rings or runs.
  call: DmCallView | null
  // Groups catching up after this device was away, while it lasts.
  progress: Progress | null
  holds: Record<string, Holds>
  // This browser's device for the account, once it is set up and bound to this session.
  device: { id: string; state: 'pending' | 'active'; shared?: boolean } | null
  // The account's devices as the directory lists them, with their names.
  own: Device[]
  // The account's record says only approved devices may read.
  approvedOnly: boolean
  // This device holds the account's key.
  holdsKey: boolean
  // The encrypted group of each DM this device knows.
  dms: Record<number, string>
  // The account's key isn't the one this device holds and no rotation it can check explains it.
  keyAlarm: Alarm | null
  // `needs_key`: the account has no encryption key yet and making one needs a confirmation.
  setup: 'idle' | 'working' | 'needs_key'
  // This device was set up again because the account keys became hybrid; shown once.
  renewed: boolean
  // What this pending device shows to be approved.
  ask: string | null
  // An approval arrived that didn't come from the device that read this one's code.
  badApproval: boolean
  dialog: E2eeDialog | null
  // The account's key as the directory lists it.
  ownAek: string | null
  // This tab runs the device's encryption.
  owned: boolean
  // This tab can open encrypted content: its device's sync started here or in another tab.
  reads: boolean
  // What this device trusts about other accounts, by username.
  trust: Record<string, TrustRecord>
  // The emoji check under way with another account, or the one that just ended.
  verify: VerifyView | null
  prefs: E2eePrefs
  // The lock of each DM, and this account's own encrypted sends.
  modes: DmModes
  // Encrypted messages as this device opened them, by message id.
  shown: Record<number, Shown>
  // The edits, reactions, votes and poll closes of encrypted messages as this device opened
  // them: by message id, then annotation id.
  notes: Record<number, Record<number, Note>>
  // Other accounts' devices as the directory lists them: live ones and unapproved ones.
  peers: Record<string, { live: string[]; pending: string[] }>
  // A send held, waiting for an answer: send it plain or keep it.
  hold: HeldSend | null
  // DMs where this device confirmed sending after the peer's key changed.
  confirmed: Record<number, true>
  // DMs where an own encrypted send came back plain.
  downgraded: Record<number, true>
  // The first encrypted send in a DM, waiting until what encryption means here was read.
  intro: E2eeIntro | null
  backup: BackupView
  // Restoring history from the key backup, while it lasts.
  restoring: { done: number; total: number } | null
}

// The account's key backup as this device knows it.
export interface BackupView {
  // The account has a backup phrase; null until read.
  phrase: boolean | null
  // A backup header is on the server.
  live: boolean
  // The newest header's version, kept after a header is removed; 0 without one ever.
  version: number
  // This device holds the newest items key and backs up what it keeps.
  held: boolean
  // The account reached its backup limit.
  full: boolean
  // The instance keeps no backups.
  off: boolean
}

export const BACKUP_EMPTY: BackupView = {
  phrase: null,
  live: false,
  version: 0,
  held: false,
  full: false,
  off: false,
}

// Where a forward goes: a DM or a channel.
export type ForwardTarget = { kind: 'dm'; id: number } | { kind: 'channel'; id: number }

export interface E2eeIntro {
  dm: number
  send: () => void
  // Cancelled: nothing is sent.
  kept?: () => void
}

export interface HeldSend {
  dm: number
  peer: string
  reason: HoldReason
  // The send, once answered: plain, or encrypted after the reason was cleared.
  plain: () => void
  encrypted?: () => void
  // The send stays unsent.
  kept?: () => void
}

export interface VerifyView {
  peer: string
  txn: string
  state: SasState
  emoji: number[] | null
  reason: string | null
}

// Another account's key and devices as this device sees them.
export interface PeerView {
  aek: string
  trust: AccountTrust
  devices: Device[]
}

// The encryption dialogs: making the account's key, the code this pending device shows,
// scanning another device's code, revoking or renaming a device, and replacing the key. They
// open over whatever dialog is open.
export type E2eeDialog =
  | { kind: 'setup' }
  | { kind: 'ask' }
  | { kind: 'scan' }
  | { kind: 'revoke'; id: string; label: string | null }
  | { kind: 'rename'; id: string; label: string | null }
  | { kind: 'new_key' }
  | { kind: 'verify'; user: UserRef; tab?: VerifyTab }
  | { kind: 'backup' }
  | { kind: 'phrase_approve' }
  | { kind: 'export_keys' }
  | { kind: 'import_keys' }
  | { kind: 'forget_keys' }

export type VerifyTab = 'number' | 'show' | 'scan' | 'emoji'

const NOT_SET_UP = 'Set up encryption on this device first'

export const E2EE_EMPTY: E2eeState = {
  call: null,
  groups: {},
  progress: null,
  holds: {},
  device: null,
  own: [],
  approvedOnly: false,
  holdsKey: false,
  dms: {},
  keyAlarm: null,
  setup: 'idle',
  renewed: false,
  ask: null,
  badApproval: false,
  dialog: null,
  ownAek: null,
  owned: false,
  reads: false,
  trust: {},
  verify: null,
  prefs: E2EE_PREFS,
  modes: DM_MODES,
  shown: {},
  notes: {},
  peers: {},
  hold: null,
  confirmed: {},
  downgraded: {},
  intro: null,
  backup: BACKUP_EMPTY,
  restoring: null,
}

const renewedOf = (s: Setup) => (s.kind === 'registered' || s.kind === 'first') && !!s.renewed

export interface E2eeActions {
  e2eeLetterDevice(): Pick<Mls, 'newLetterKey' | 'signLetterKey' | 'openLetter'> | null
  e2eeDialog(d: E2eeDialog | null): void
  // Sets this browser's device up; `reauth` confirms making the account's first key.
  e2eeSetUp(reauth?: ReAuthBody): Promise<void>
  // Marks the device the next sign-in sets up as a shared computer.
  e2eeSharedNext(on: boolean): void
  // A device approval code as pasted or scanned; null when it isn't one or this tab has no
  // device running.
  e2eeReadQr(text: string): Promise<ApproveQr | null>
  // Reads a scanned code: a pending device of this account the directory lists with that key.
  e2eeCheckScan(q: ApproveQr): Promise<Checked>
  e2eeApprove(q: ApproveQr): Promise<'approved' | 'mismatch' | 'not_pending'>
  e2eeCertifyApplication(
    keys: EncryptionApplicationKeys,
    app: EncryptionApplication,
    seq: number,
    groups: EncryptionChat[]
  ): Promise<DeviceCert>
  // Revokes another device of the account, signed with the account's key when this device
  // holds it, else with `reauth`.
  e2eeRevoke(deviceId: string, reason: 'lost' | 'retired', reauth?: ReAuthBody): Promise<Revoked>
  // Replaces the account's key with a new one made on this device; with the key backup on,
  // `words` (the backup phrase) seal its header again with the new key.
  e2eeNewKey(reauth: ReAuthBody, words?: string[]): Promise<void>
  // Turns the key backup on with the backup phrase `words`.
  e2eeBackupOn(words: string[]): Promise<void>
  // Stops offering to turn the key backup on.
  e2eeBackupNotNow(): void
  // Approves this pending device with the backup phrase `words`.
  e2eePhraseApprove(words: string[]): Promise<PhraseApproval>
  // The backup phrase was set to `words`: the key backup follows it. Whether a new encryption
  // key is worth offering (an earlier phrase could open the earlier backup).
  e2eePhraseChanged(words: string[]): Promise<boolean>
  // This device's keys sealed under `password`, as a keys file; with `identity`, the account's
  // key too.
  e2eeExportKeys(password: string, identity: boolean, watch?: KdfWatch): Promise<Blob>
  // Merges the keys file `text`, opened with `password`, into this device.
  e2eeImportKeys(text: string, password: string, watch?: KdfWatch): Promise<KeysImported>
  // The passphrase rules of keys files: the account's own P2P transfer limits.
  e2eeKeysLimits(): Local['transfer']
  // Forgets the keys of epochs that ended more than `age` seconds ago; answers how many went.
  e2eeForgetKeys(age: number): Promise<number>
  e2eeApprovedOnly(on: boolean): Promise<void>
  e2eeRename(deviceId: string, label: string): Promise<void>
  // Renews this device's keys in the encrypted group of DM `dm`.
  e2eeRotateNow(dm: number): Promise<void>
  // `username`'s key and devices, read again from the directory.
  e2eePeer(username: string): Promise<PeerView | null>
  // Marks `username`'s key `aek` verified, after comparing numbers or scanning their code.
  e2eeMarkVerified(username: string, aek: string): Promise<void>
  e2eeVerifyStart(username: string): void
  e2eeVerifyAccept(): void
  e2eeVerifyConfirm(): void
  e2eeVerifyCancel(): void
  // Hides the notice that this device was set up again.
  e2eeRenewedSeen(): void
  e2eeVerifyDismiss(): void
  e2eeBlockDevice(username: string, device: string, on: boolean): Promise<void>
  e2eeVerifiedOnly(on: boolean): void
  // The lock of DM `dm` for its next messages.
  e2eeDmLock(dm: number, on: boolean): void
  // Encrypt new messages in DMs without a choice of their own.
  e2eeDmDefault(on: boolean): void
  // Opens an encrypted DM message on this device; `again` retries one that failed.
  e2eeOpen(m: Message, again?: boolean): void
  // Drops what this tab opened of messages `ids`: they are gone.
  e2eeForget(ids: readonly number[]): void
  // Seals `text` for DM `dm` and posts it with `post`, waiting while the group gets ready;
  // with `poll` the message is a poll asking `text`.
  e2eeSendDm(
    dm: number,
    text: string,
    replyTo: number | null,
    post: (e2ee: E2eeSend) => Promise<Message>,
    extra?: { poll?: PollDef; file?: FileKey; fwd?: Forward; exp?: number }
  ): Promise<Message>
  // How a forward of encrypted message `m` goes to `to`: sealed for an encrypted DM, else as a
  // plain copy the server can read (which asks first).
  e2eeForwardMode(to: ForwardTarget): 'encrypted' | 'plain'
  // How a call in DM `dm` goes when its frames apply: the DM's default mode; null for a call
  // without frames (a side without a device, or encryption off).
  e2eeCallChoice(dm: number): DmCallChoice | null
  // Signs the offer of a call in `dm`: how its links carry media (no keys for a plain call), and
  // the offer to send once the server knows the call.
  e2eeCallPlace(
    dm: number,
    choice: DmCallChoice
  ): Promise<{ links: CallLinks; sendOffer: () => Promise<unknown> } | null>
  // Answers the ringing call in `dm`: how its links carry media and the signed answer to send.
  e2eeCallAnswer(dm: number): Promise<{ links: CallLinks; sendAnswer: () => Promise<unknown> }>
  // The call ended here: its keys are wiped.
  e2eeCallEnd(): void
  // "Refresh call keys".
  e2eeCallRekey(): Promise<boolean>
  // "Switch call mode": plain by choice, or back to encrypted.
  e2eeCallSwitch(): Promise<boolean>
  // Continue the call without end-to-end encryption, as the plain prompt asks.
  e2eeCallConsent(): Promise<void>
  // "Require encrypted calls" in DMs, on this device.
  e2eeRequireEncryptedCalls(on: boolean): void
  // "Search encrypted messages" on this device. Turning it on also turns on the palette index
  // (in memory) when it is off.
  e2eeLocalSearch(on: boolean): void
  // "Show message text in notifications" for encrypted messages, on this device.
  e2eeNotifyText(on: boolean): void
  // The text a notification of encrypted message `m` shows: its opened text when this device
  // shows text, else null (opened here first, waiting up to `NOTIFY_OPEN_MS`).
  e2eeNotifyBody(m: Message): Promise<string | null>
  // Forwards encrypted message `m` to `to` as `e2eeForwardMode` says, with its file unless
  // `files` is false.
  e2eeForward(m: Message, to: ForwardTarget, files: boolean): Promise<void>
  // The reveal a report of encrypted message `m` carries, with those of the encrypted messages
  // of `context` this device opened; null when `m` doesn't open here.
  e2eeEvidence(m: Message, context: readonly Message[]): Promise<Evidence | null>
  // Opens the annotations encrypted message `m` carries, and follows its new ones.
  e2eeNotes(m: Message): void
  // Seals an edit of your encrypted message `m` and saves it.
  e2eeEdit(m: Message, text: string): Promise<Message>
  // Seals a reaction, vote or poll close of encrypted message `m` and posts it.
  e2eeAnnotate(m: Message, body: Exclude<NoteBody, { kind: 'edit' }>): Promise<void>
  // Takes back your reaction or vote `aid` on encrypted message `m`.
  e2eeUnannotate(m: Message, aid: number): Promise<void>
  // Adds your reaction `emoji` to encrypted message `m`, or takes it back.
  e2eeReact(m: Message, emoji: string): Promise<void>
  e2eeHold(h: HeldSend | null): void
  e2eeIntro(i: E2eeIntro | null): void
  // Stops showing what encryption means before a DM's first encrypted message.
  e2eeIntroSeen(): void
  // Lets sends go on in DM `dm` after the peer's key changed, or after their new device.
  e2eeConfirm(dm: number, device?: { username: string; id: string }): Promise<void>
  e2eeDowngraded(dm: number): void
}

// What the DM with `dm.other` shows this device now, for the lock and the hold.
export const dmViewOf = (s: RChatState, dm: DmSummary, file = false): DmView => {
  const e = s.e2ee
  const peer = dm.other.username
  const devices = e.peers[peer]
  const rec = e.trust[peer]
  const gid = e.dms[dm.id]
  const holds = gid ? e.holds[gid] : undefined
  const unacked = holds?.dmUnapproved.find(d => !rec?.acked_devices.includes(d))
  const unackedApplication = holds?.dmApplications?.find(app => app.device === unacked)
  const blocked = !!rec && !!devices?.live.some(d => rec.blocked_devices.includes(d))
  const verified = !!rec && stateOf(rec, rec.first_aek) === 'verified'
  return {
    switchOn: s.settings.e2ee === true && s.instance?.e2ee === true,
    known: devices !== undefined,
    peerHasDevice: (devices?.live.length ?? 0) > 0,
    trustedAek: !!rec,
    paused: !!gid && e.groups[gid]?.state === 'paused',
    keyChanged: !!rec && stateOf(rec, rec.first_aek) === 'changed' && !e.confirmed[dm.id],
    ...(unacked ? { unackedDevice: unacked } : {}),
    ...(unackedApplication ? { unackedApplication } : {}),
    blocked,
    unverified: e.prefs.verifiedOnly && (!verified || (devices?.pending.length ?? 0) > 0),
    file,
    ready: e.device?.state === 'active',
    elsewhere: e.device?.state === 'active' && !e.owned,
  }
}

// How the next message of DM `dm` goes, with the lock at `want`.
export const dmSendOf = (s: RChatState, dm: DmSummary, want: boolean, file = false) =>
  decide(s.e2ee.modes.dms[dm.id], want, dmViewOf(s, dm, file))

export const dmLockOf = (s: RChatState, dm: number) => localOf(s.e2ee.modes, dm)

// The current lock and directory decide for the composer, polls and hosted scheduling alike.
export const dmDelivery = (s: RChatState, dm: DmSummary, peerFile = false) =>
  dm.is_self || s.guest
    ? { send: 'plain' as const }
    : dmSendOf(s, dm, dmLockOf(s, dm.id).encrypt, peerFile)

// Acknowledging one device must never approve a second application or a changed account key.
export async function confirmHeldSend(
  account: Pick<AccountSession, 'store'>,
  hold: HeldSend,
  device?: string
) {
  const get = account.store.getState
  try {
    if (hold.reason === 'new_device' && device)
      await get().e2eeConfirm(hold.dm, { username: hold.peer, id: device })
    if (hold.reason === 'key_changed') await get().e2eeConfirm(hold.dm)
    const s = get()
    const dm = s.dms.find(d => d.id === hold.dm && d.other.username === hold.peer)
    if (!dm || !s.me) return hold.kept?.()
    const next = dmSendOf(s, dm, true)
    if ('hold' in next && !(next.hold === 'unverified' && hold.reason === 'unverified'))
      return s.e2eeHold({ ...hold, reason: next.hold })
    hold.encrypted?.()
  } catch (error) {
    hold.kept?.()
    get().setError(errorText(error))
  }
}

// An open DM needs a directory read before its first encrypted group can deliver device events.
export function watchDmPeer(
  acct: Pick<AccountSession, 'store' | 'time'>,
  username: string,
  page: EventTarget & { readonly hidden: boolean }
) {
  const hasDevice = (s: RChatState) => !!s.e2ee.peers[username]?.live.length
  const firstDelay = 2_000
  let delay = firstDelay
  let cancel: (() => void) | undefined
  let opened = false
  let reading = false
  let watching = true
  function retry() {
    cancel?.()
    if (watching && !reading && !page.hidden && !hasDevice(acct.store.getState())) {
      cancel = acct.time.after(delay, refresh)
      delay = Math.min(60_000, delay * 2)
    }
  }
  async function refresh() {
    if (!watching || page.hidden || reading) return
    opened = true
    reading = true
    await acct.store
      .getState()
      .e2eePeer(username)
      .catch(() => {})
    reading = false
    retry()
  }
  const visibility = () => {
    cancel?.()
    delay = firstDelay
    if (!opened || !hasDevice(acct.store.getState())) void refresh()
  }
  const off = acct.store.subscribe((s, prev) => {
    if (hasDevice(s) !== hasDevice(prev)) {
      delay = firstDelay
      retry()
    }
  })
  page.addEventListener('visibilitychange', visibility)
  visibility()
  return () => {
    watching = false
    cancel?.()
    off()
    page.removeEventListener('visibilitychange', visibility)
  }
}

const NO_NOTES: Record<number, Note> = {}
const views = new WeakMap<object, { me: string | null; author: string; v: SealedView }>()

// What the opened annotations of encrypted message `m` show: the same value until they change.
export const sealedViewOf = (
  s: RChatState,
  m: Pick<Message, 'id' | 'author'>
): SealedView | null => {
  const notes = s.e2ee.notes[m.id]
  if (!notes) return null
  const me = s.me?.username ?? null
  const author = m.author.username
  const held = views.get(notes)
  if (held && held.me === me && held.author === author) return held.v
  const v = view(author, Object.values(notes), me)
  views.set(notes, { me, author, v })
  return v
}

// The text encrypted message `m` shows now: its newest edit, else what it was sent with.
// The timer signed inside encrypted message `m`, once opened here.
export const sealedTimerOf = (s: RChatState, m: Message): number | undefined => {
  const shown = s.e2ee.shown[m.id]
  return shown?.kind === 'ok' && typeof shown.inner.exp === 'number' ? shown.inner.exp : undefined
}

// How long a notification waits for its encrypted message to open.
export const NOTIFY_OPEN_MS = 5_000

export const sealedTextOf = (s: RChatState, m: Message): string | null => {
  const shown = s.e2ee.shown[m.id]
  if (shown?.kind !== 'ok') return null
  return sealedViewOf(s, m)?.text ?? shown.text
}

// Whether your encrypted message `m` takes an edit here: opened, and not a poll.
export const sealedEditable = (s: RChatState, m: Message) => {
  const shown = s.e2ee.shown[m.id]
  return shown?.kind === 'ok' && shown.inner.poll === undefined
}

const polls = new WeakMap<object, WeakMap<object, { me: string | null; p: PeerPoll | undefined }>>()

// The poll encrypted message `m` carries, counted from the votes this device opened.
export const sealedPollOf = (s: RChatState, m: Message): PeerPoll | undefined => {
  const shown = s.e2ee.shown[m.id]
  if (shown?.kind !== 'ok' || shown.inner.poll === undefined) return undefined
  const notes = s.e2ee.notes[m.id] ?? NO_NOTES
  const me = s.me?.username ?? null
  const byShown = polls.get(shown) ?? new WeakMap()
  polls.set(shown, byShown)
  const held = byShown.get(notes)
  if (held && held.me === me) return held.p
  const v = view(m.author.username, Object.values(notes), me)
  const p = sealedPoll({
    question: shown.text,
    def: shown.inner.poll,
    sentMs: shown.inner.ts,
    votes: v.votes,
    closedBy: v.closedBy,
    me: me ?? '',
    nowMs: 0,
  })
  byShown.set(notes, { me, p })
  return p
}

// What should show on every screen of an approved device: unapproved devices of the account a
// commit put into a group, and a replaced account key.
export const alarms = (e: E2eeState): Alarm[] => {
  if (e.device?.state !== 'active') return []
  const leaves = Object.values(e.holds).flatMap(h => h.ownUnapproved)
  return [...(e.keyAlarm ? [e.keyAlarm] : []), ...unapprovedAlarms(leaves, e.own)]
}

// Whether this device offers to turn the key backup on: an approved device holding the
// account's key, with a backup phrase set and no backup yet, until the offer is put off.
export const backupOffered = (s: RChatState) => {
  const e = s.e2ee
  return (
    e.device?.state === 'active' &&
    e.holdsKey &&
    e.owned &&
    e.backup.phrase === true &&
    !e.backup.live &&
    !e.backup.off &&
    !e.prefs.backupAsked
  )
}

const UPKEEP_MS = 3_600_000
// How long after a merge this device backs up the new epochs.
const BACKUP_AFTER_MS = 30_000
const OWNER_CHECK_MS = 5_000

// Whether this tab should run encryption for the signed-in account now.
export const e2eeWanted = (s: RChatState) =>
  !!s.token && !!s.me && !s.guest && s.settings.e2ee === true && s.wsStatus === 'green'

export function e2eeSlice(set: SetState, get: GetState, { acct }: { acct: AccountSession }) {
  // The account's sync on this tab. Only the tab that owns the device's worker runs it; the
  // others take over when that tab goes.
  let running: {
    mls: Mls
    scope: string
    owned: boolean
    username: string
    device: string
    book: TrustBook
  } | null = null
  // Signed DM calls of this device, made for the running engine.
  let calls: ReturnType<typeof dmCalls> | null = null
  let callsFor: object | null = null
  const seenOffers: SeenOffers = new Map()
  // Since when the realtime connection is up, for a call's return to encrypted.
  let upSince: number | null = null
  const epochSubs = new Set<(gid: string) => void>()
  // The emoji check under way.
  let sas: Sas | null = null
  let starting: string | null = null
  // The account this tab found without a device; it looks again when asked to (`refresh`).
  let idle: string | null = null
  let upkeep: (() => void) | null = null
  let resumeOff: (() => void) | null = null
  let watch: (() => void) | null = null
  // The next device this tab sets up is a shared computer.
  let sharedNext = false
  // The account whose local choices the state holds.
  let localFor: string | null = null

  const ask = <T>(request: Parameters<typeof sendTo<T>>[1]) => sendTo<T>(acct, request)

  const patch = (fn: (e: E2eeState) => E2eeState) => set(s => ({ e2ee: fn(s.e2ee) }))

  const directory = (username: string) => ask(e2eeApi.userDevices(username))

  // The instance's facts as the device's sync reads them.
  const siteOf = (): SyncSite => {
    const st = get()
    const limits = limitsOf(st.instance).e2ee
    return {
      host: (st.instance?.host ?? '').toLowerCase(),
      dsKey: st.instance?.e2ee_ds_key ?? null,
      complianceKey: st.settings.e2ee_compliance_key ?? null,
      limits,
    }
  }

  // The routes the device asks this tab to make for it, by name, with the arguments its worker
  // sends; a route that answers nothing gives null.
  type Body<F extends (...a: never[]) => unknown> = Parameters<F>[1]
  const text = (v: unknown) => String(v)
  const none = async (p: Promise<unknown>) => (await p, null)
  const routes: Record<string, (a: unknown[]) => Promise<unknown>> = {
    me: () => ask(e2eeApi.me()),
    putIdentity: a => ask(e2eeApi.putIdentity(a[0] as Parameters<typeof e2eeApi.putIdentity>[0])),
    registerDevice: a =>
      ask(e2eeApi.registerDevice(a[0] as Parameters<typeof e2eeApi.registerDevice>[0])),
    announceCertificates: a =>
      none(ask(e2eeApi.rename(text(a[0]), { cert_versions: Number(a[1]) }))),
    bindChallenge: a => ask(e2eeApi.bindChallenge(text(a[0]))),
    bind: a => none(ask(e2eeApi.bind(text(a[0]), a[1] as Body<typeof e2eeApi.bind>))),
    directory: a => directory(text(a[0])),
    approve: a => ask(e2eeApi.approve(text(a[0]), a[1] as Body<typeof e2eeApi.approve>)),
    approval: a => ask(e2eeApi.approval(text(a[0]))),
    share: a => ask(e2eeApi.share(text(a[0]))),
    revoke: a => none(ask(e2eeApi.revoke(text(a[0]), a[1] as Body<typeof e2eeApi.revoke>))),
    putAccount: a =>
      none(ask(e2eeApi.putAccount(a[0] as Parameters<typeof e2eeApi.putAccount>[0]))),
    group: a => ask(e2eeApi.group(text(a[0]))),
    handshakes: a => ask(e2eeApi.handshakes(text(a[0]), { after: Number(a[1]) })),
    welcomes: () => ask(e2eeApi.welcomes()),
    deleteWelcome: a => none(ask(e2eeApi.deleteWelcome(Number(a[0])))),
    tree: a => ask(treeOf(text(a[0]), Number(a[1]))),
    groupInfo: a => ask(e2eeApi.groupInfo(text(a[0]), a[1] === true ? { resync: 1 } : {})),
    createGroup: a =>
      none(ask(e2eeApi.createGroup(text(a[0]), a[1] as Body<typeof e2eeApi.createGroup>))),
    commit: a => ask(e2eeApi.commit(text(a[0]), a[1] as Body<typeof e2eeApi.commit>)),
    externalCommit: a =>
      ask(e2eeApi.externalCommit(text(a[0]), a[1] as Body<typeof e2eeApi.externalCommit>)),
    selfUpdate: a => ask(e2eeApi.selfUpdate(text(a[0]))),
    leave: a => none(ask(e2eeApi.leave(text(a[0])))),
    problem: a => none(ask(e2eeApi.problem(text(a[0]), a[1] as Body<typeof e2eeApi.problem>))),
    uploadKeyPackages: a =>
      none(
        ask(e2eeApi.uploadKeyPackages(text(a[0]), a[1] as Body<typeof e2eeApi.uploadKeyPackages>))
      ),
    site: async () => {
      await get().loadInstance(undefined, 'no-cache')
      return siteOf()
    },
  }

  // This tab's page for the device's worker: its requests, and the sync's news.
  const page: PageHandler = {
    ask: (route, args) => {
      const fn = Object.hasOwn(routes, route) ? routes[route] : null
      return fn ? fn(args) : Promise.reject(new Error(`No route ${route} here`))
    },
    event: ev => {
      const read = SYNC_EVENT.parse(ev)
      if (read.ok) news(read.value)
    },
  }

  const deviceName = () => deviceLabel(typeof navigator === 'undefined' ? '' : navigator.userAgent)

  const backupApi: BackupApi = {
    me: () => ask(e2eeApi.me()),
    get: () =>
      ask(e2eeApi.getBackup()).catch(e => {
        if (statusOf(e) === 404) return null
        throw e
      }),
    put: body => ask(e2eeApi.putBackup(body)),
    items: cursor => ask(e2eeApi.backupItems(cursor ? { cursor } : {})),
    putItems: items => ask(e2eeApi.putBackupItems({ items })),
    challenge: username => ask(asks.call(ops.challenge, { body: { username } })),
    approve: (id, body) => ask(e2eeApi.approve(id, body)),
  }

  const backupOf = (engine: Mls, username: string): BackupDeps => ({
    ds: backupApi,
    mls: engine,
    username,
    now: () => acct.time.now(),
    wait: ms => new Promise(done => acct.time.after(ms, done)),
  })

  // The key backup as the server and this device hold it.
  const readBackup = async (engine: Mls) => {
    if (limitsOf(get().instance).e2ee.backup_max_mib === 0) {
      patch(e => ({ ...e, backup: { ...BACKUP_EMPTY, off: true } }))
      return
    }
    const [status, me, live, held] = await Promise.all([
      ask(asks.call(ops.recovery_status, {})).catch(() => null),
      backupApi.me(),
      backupApi.get(),
      engine.backup(),
    ])
    patch(e => ({
      ...e,
      backup: {
        ...e.backup,
        phrase: status ? status.set : e.backup.phrase,
        live: live !== null && currentHeader(live),
        version: me.backup?.version ?? 0,
        held:
          live !== null &&
          currentHeader(live) &&
          held !== null &&
          held.itemsVersion >= live.version,
        off: false,
      },
    }))
  }

  let uploadTimer: (() => void) | null = null
  // Backs up the new epochs soon after a merge; only the tab that runs the sync does.
  const uploadSoon = () => {
    if (uploadTimer || !running?.owned) return
    uploadTimer = acct.time.after(BACKUP_AFTER_MS, () => {
      uploadTimer = null
      void upload()
    })
  }
  const upload = async () => {
    const r = running
    if (!r?.owned || !get().e2ee.backup.held) return
    const out = await uploadEpochs(backupOf(r.mls, r.username)).catch(() => null)
    if (out === 'full' || out === 'stale' || out === 'done')
      patch(e => ({
        ...e,
        backup: { ...e.backup, full: out === 'full', held: out !== 'stale' && e.backup.held },
      }))
  }

  // Messages that waited for an epoch this device didn't have are opened again.
  const reopenMissing = () =>
    patch(e => ({
      ...e,
      shown: Object.fromEntries(
        Object.entries(e.shown).filter(
          ([, v]) => !(v.kind === 'failed' && v.reason === 'missing_epoch')
        )
      ),
    }))

  // Fills this device's history from the key backup, showing how far it got.
  const restoreNow = async (r: NonNullable<typeof running>) => {
    try {
      for await (const p of restore(backupOf(r.mls, r.username))) {
        if (running !== r) return
        patch(e => ({ ...e, restoring: { done: p.done, total: p.total } }))
      }
    } finally {
      patch(e => ({ ...e, restoring: null }))
    }
    reopenMissing()
  }

  // The account's devices and key as the directory lists them, checked against the key this
  // device holds.
  const readOwn = async (engine: Mls, username: string) => {
    const { dir, keyAlarm, holdsKey } = await engine.ownDevices(username)
    patch(e => ({
      ...e,
      own: dir.devices,
      ownAek: dir.identity_pub,
      approvedOnly: dir.account?.approved_only ?? false,
      holdsKey,
      keyAlarm,
    }))
  }

  // What this device shows while it waits for approval, or takes the approval that waits.
  const followApproval = async (engine: Mls, username: string, id: string, active: boolean) => {
    if (active) {
      if (await engine.identity()) return
      const got = await engine.receiveApproval(username, id).catch(e => {
        if (statusOf(e) === 404) return null
        throw e
      })
      if (got) patch(e => ({ ...e, badApproval: got === 'bad_code', ask: null }))
      if (got === 'installed') {
        reopenMissing()
        const r = running
        if (r?.mls === engine && (await engine.backup())) void restoreNow(r).catch(() => {})
      }
      return
    }
    const qr = await engine.askQr(username)
    if (qr) patch(e => ({ ...e, ask: qr }))
  }

  // `local`: what this device keeps for the account (its choices, trust and what it opened)
  // stays, as when the instance turns encryption off.
  const stop = (local = false) => {
    upkeep?.()
    upkeep = null
    uploadTimer?.()
    uploadTimer = null
    watch?.()
    watch = null
    starting = null
    sas?.cancel()
    sas = null
    synced.clear()
    opening.clear()
    missing.clear()
    dirs.clear()
    if (!local) followed.clear()
    calls?.end()
    calls = null
    resumeOff?.()
    resumeOff = null
    if (!running) return
    running.mls.close()
    running = null
    if (!local) localFor = null
    patch(e =>
      local
        ? {
            ...E2EE_EMPTY,
            modes: e.modes,
            prefs: e.prefs,
            trust: e.trust,
            shown: e.shown,
            notes: e.notes,
          }
        : E2EE_EMPTY
    )
  }

  const scheduleUpkeep = () => {
    upkeep?.()
    upkeep = acct.time.after(UPKEEP_MS, () => {
      upkeep = null
      if (running?.owned) void running.mls.upkeep().catch(() => {})
      scheduleUpkeep()
    })
  }

  const catchUp = (r: NonNullable<typeof running>) => void r.mls.catchUp().catch(() => {})

  // Runs the sync once this tab owns the device's worker, reading what the worker kept first.
  const takeOver = async () => {
    watch?.()
    watch = null
    const r = running
    if (!r || r.owned) return
    if (!r.mls.isOwner()) {
      watch = acct.time.after(OWNER_CHECK_MS, () => {
        watch = null
        void takeOver()
      })
      return
    }
    r.owned = true
    patch(e => ({ ...e, owned: true }))
    const device = await r.mls.device()
    if (running !== r || !device) return
    await r.mls.syncStart(
      { username: r.username, device: r.device, signaturePub: device.signaturePub },
      siteOf()
    )
    if (running !== r) return
    scheduleUpkeep()
    catchUp(r)
  }

  // What the device's sync tells this tab as it goes.
  const news = (ev: SyncEvent) => {
    const r = running
    if (!r?.owned) return
    switch (ev.kind) {
      case 'status': {
        const { gid, status: st } = ev
        const moved = !!st && get().e2ee.groups[gid]?.epoch !== st.epoch
        if (moved) uploadSoon()
        patch(e => {
          const groups = { ...e.groups }
          if (st) groups[gid] = st
          else delete groups[gid]
          return { ...e, groups }
        })
        if (moved) for (const cb of epochSubs) cb(gid)
        return
      }
      case 'progress':
        return patch(e => ({ ...e, progress: ev.progress }))
      case 'holds':
        return patch(e => ({ ...e, holds: { ...e.holds, [ev.gid]: ev.holds } }))
      case 'dm':
        return patch(e =>
          e.dms[ev.dm] === ev.gid ? e : { ...e, dms: { ...e.dms, [ev.dm]: ev.gid } }
        )
      case 'gap':
        if (!get().e2ee.backup.live) return
        void fillGap(backupOf(r.mls, r.username), ev.gid)
          .then(n => {
            if (n > 0) reopenMissing()
          })
          .catch(() => {})
        return
      case 'trust':
        return r.book.take(ev.record)
    }
  }

  // The encrypted group of DM `dm` as the sync last told it, and whether it is live.
  const groupOfDm = (dm: number) => get().e2ee.dms[dm] ?? null
  const liveGroup = (dm: number) => {
    const gid = groupOfDm(dm)
    return gid && get().e2ee.groups[gid]?.state === 'live' ? gid : null
  }

  const start = async (username: string) => {
    const scope = scopeOf(acct.conn.origin, username)
    if (starting === scope || running?.scope === scope || idle === scope) return
    starting = scope
    const current = () => starting === scope && get().me?.username === username
    let engine: Mls | null = null
    try {
      engine = await mls(scope, true, page)
      let device = await engine.device()
      let me = device && current() ? await ask(e2eeApi.me()) : null
      if (
        current() &&
        engine.isOwner() &&
        (!device || me?.device?.id !== device.id || device.shared || (await engine.older()))
      ) {
        patch(e => ({ ...e, setup: 'working' }))
        const done = await engine
          .setUp(username, sharedNext, deviceName(), limitsOf(get().instance).e2ee, {
            fresh_session: true,
          })
          .catch(e => {
            if (statusOf(e) === 401 || statusOf(e) === 400) return { kind: 'first' as const }
            throw e
          })
        sharedNext = false
        patch(e => ({
          ...e,
          setup: done.kind === 'first' ? 'needs_key' : 'idle',
          renewed: e.renewed || renewedOf(done),
        }))
        device = await engine.device()
        me = device && current() ? await ask(e2eeApi.me()) : null
      }
      const mine = me?.device
      if (!device || !current() || !mine || mine.id !== device.id) {
        engine.close()
        if (starting === scope) {
          starting = null
          idle = scope
        }
        return
      }
      const bound = {
        id: device.id,
        shared: device.shared,
        state: mine.state === 'active' ? 'active' : 'pending',
      } as const
      patch(e => ({ ...e, device: bound }))
      await followApproval(engine, username, bound.id, bound.state === 'active')
      await readOwn(engine, username).catch(() => {})
      await readBackup(engine).catch(() => {})
      const book = trustBook(engine, trust => patch(e => ({ ...e, trust })))
      await book.load().catch(() => {})
      patch(e => ({
        ...e,
        prefs: e2eePrefsSetting.read(acct.conn, username),
        modes: dmModesSetting.read(acct.conn, username),
      }))
      if (!current()) {
        engine.close()
        return
      }
      running = { mls: engine, scope, owned: false, username, device: device.id, book }
      starting = null
      patch(e => ({ ...e, reads: true }))
      await takeOver()
    } catch {
      engine?.close()
      if (starting === scope) starting = null
    }
  }

  // Starts or stops with the session, the switch and the connection; a reconnect reads every
  // group's log again and tops the KeyPackages up.
  const follow = (s: RChatState, prev: RChatState) => {
    if (s.wsStatus !== 'green') upSince = null
    else if (upSince === null) upSince = acct.time.now()
    const username = s.me?.username
    if (username && !s.guest && localFor !== username) {
      localFor = username
      patch(e => ({
        ...e,
        prefs: e2eePrefsSetting.read(acct.conn, username),
        modes: dmModesSetting.read(acct.conn, username),
      }))
    }
    if (!username) localFor = null
    if (!e2eeWanted(s) || !username) {
      if (!s.token || !username) stop()
      else if (s.settings.e2ee !== true) stop(true)
      if (!s.token) idle = null
      return
    }
    const scope = scopeOf(acct.conn.origin, username)
    if (running && running.scope !== scope) stop()
    if (!running) {
      void start(username)
      return
    }
    resumeOff ??= resumeAfter(
      RESUME_GAP_MS,
      () =>
        resumed({
          owned: () => !!running?.owned,
          connected: () => get().wsStatus === 'green',
          reconnect: () => acct.conn.ws.reconnectAfterGap(),
          call: () => calls,
        }),
      () => acct.time.now()
    )
    if (prev.wsStatus !== 'green' && running.owned) catchUp(running)
    if (running.owned && s.instance !== prev.instance)
      void running.mls.syncSite(siteOf()).catch(() => {})
  }

  const owned = () => (running?.owned ? running.mls : null)
  const CALL_GROUP_WAIT_MS = 20_000
  const callsOf = () => {
    const r = running
    if (!r) return null
    if (calls && callsFor === r) return calls
    calls?.end()
    callsFor = r
    const live = liveGroup
    const wait = (ms: number) => new Promise<void>(done => acct.time.after(ms, done))
    calls = dmCalls({
      me: { username: r.username, device: r.device },
      mls: r.mls,
      devices: async username =>
        ((await dirOf(username))?.devices ?? [])
          .filter(d => d.state !== 'revoked')
          .map(d => ({ username, device: d.id, approved: d.state === 'active' })),
      signerOf: contentOf(r).signerOf,
      send: (scope, frame) =>
        acct.conn.ws.sendCallFrame({
          type: 'e2ee_call',
          scope,
          payload: wireFrame(frame),
        }),
      group: async (dm, create) => {
        if (live(dm) || !create) return live(dm)
        if (!groupOfDm(dm))
          await ask(
            e2eeApi.dmGroup(dm, { compliance_seen: !!get().settings.e2ee_compliance_key })
          ).catch(e => {
            if (statusOf(e) !== 409) throw e
          })
        const until = acct.time.now() + CALL_GROUP_WAIT_MS
        while (!live(dm) && acct.time.now() < until && running === r) await wait(250)
        return live(dm)
      },
      onEpoch: cb => (epochSubs.add(cb), () => epochSubs.delete(cb)),
      ever: dm => localOf(get().e2ee.modes, dm).ever,
      now: () => acct.time.now(),
      wait,
      show: v => patch(e => ({ ...e, call: v })),
      seen: seenOffers,
      supported: e2eeSupported,
      requireEncrypted: () => get().e2ee.prefs.requireEncryptedCalls,
      links: (dm, links) => get().callLinks(dm, links),
      every: (ms, fn) => acct.time.every(ms, fn),
      connectedSince: () => upSince,
    })
    return calls
  }
  const handlers = {
    e2ee_call: ev => {
      const c = callsOf()
      const dm = Number(ev.scope.startsWith('d:') ? ev.scope.slice(2) : NaN)
      const frame = parseCallFrame(ev.payload)
      if (!c || !Number.isSafeInteger(dm) || !frame) return
      const peer = get().dms.find(d => d.id === dm)?.other.username
      if (!peer) return
      void c.receive(dm, peer, ev.from, ev.device, frame).catch(() => {})
    },
    e2ee_handshake: ev =>
      void owned()
        ?.onHandshake(ev)
        .catch(() => {}),
    e2ee_commit_request: ev =>
      void owned()
        ?.onCommitRequest(ev)
        .catch(() => {}),
    e2ee_create_request: ev =>
      void owned()
        ?.onCreateRequest(ev)
        .catch(() => {}),
    e2ee_welcome: ev =>
      void owned()
        ?.onWelcome(ev)
        .catch(() => {}),
    e2ee_keypackages_low: ev =>
      void owned()
        ?.onKeyPackagesLow(ev)
        .catch(() => {}),
    e2ee_device: ev => {
      const r = running
      void owned()
        ?.directoryChanged(ev.username)
        .catch(() => {})
      if (dirs.delete(ev.username)) void dirOf(ev.username)
      if (!r || ev.username !== r.username) return
      if (ev.device_id === r.device && ev.state === 'revoked') return void signedOut(r)
      if (ev.device_id === r.device && ev.state === 'active') void approved(r)
      void readOwn(r.mls, r.username).catch(() => {})
    },
    e2ee_identity: ev => {
      const r = running
      void owned()
        ?.directoryChanged(ev.username)
        .catch(() => {})
      dirs.delete(ev.username)
      if (r && ev.username === r.username) void readOwn(r.mls, r.username).catch(() => {})
      else if (r?.book.get(ev.username))
        void directory(ev.username)
          .then(dir => r.book.see(ev.username, dir))
          .catch(() => {})
    },
    e2ee_annotation: ev => {
      const r = running
      const m = followed.get(ev.message_id)
      if (!r || !m || get().e2ee.notes[m.id]?.[ev.annotation.id]) return
      void noteOf(r, m, ev.annotation).then(n => {
        if (n && running === r) putNotes(m.id, x => ({ ...x, [n.id]: n }))
      })
    },
    e2ee_annotation_removed: ev => {
      if (!get().e2ee.notes[ev.message_id]?.[ev.id]) return
      putNotes(ev.message_id, n => {
        const next = { ...n }
        delete next[ev.id]
        return next
      })
    },
    e2ee_approval: ev => {
      const r = running
      if (r && ev.device_id === r.device) void approved(r)
    },
    e2ee_verify: ev => {
      const r = running
      if (!r || ev.from === r.username) return
      const f = parseSasFrame(ev.payload)
      if (!f) return
      if (ev.to_device !== null && ev.to_device !== r.device) {
        // Another device of this account took the check up.
        if (sas?.txn === ev.txn && sas.state() === 'incoming') {
          sas = null
          patch(e => ({ ...e, verify: null }))
        }
        return
      }
      if (f.kind === 'start') {
        if (sas && live(sas)) return
        void sasDeps(r, ev.from).then(d => {
          if (!d || (sas && live(sas))) return
          sas = incomingSas(d, f, ev.device)
          showSas()
        })
        return
      }
      if (sas && sas.txn === ev.txn && sas.peer === ev.from) sas.onFrame(f, ev.device)
    },
  } satisfies Handlers

  const live = (x: Sas) => x.state() !== 'verified' && x.state() !== 'failed'

  const showSas = () =>
    patch(e => ({
      ...e,
      verify: sas
        ? {
            peer: sas.peer,
            txn: sas.txn,
            state: sas.state(),
            emoji: sas.emoji(),
            reason: sas.reason(),
          }
        : null,
    }))

  // What an emoji check with `peer` runs on: this approved device's keys, and the peer's
  // devices as the directory lists them, certified under the key this device trusts for them.
  const sasDeps = async (r: NonNullable<typeof running>, peer: string): Promise<SasDeps | null> => {
    const st = get().e2ee
    const own = await r.mls.device().catch(() => null)
    const aek = st.ownAek ? unb64u(st.ownAek) : null
    const sig = own ? unb64u(own.signaturePub) : null
    if (st.device?.state !== 'active' || !aek || !sig) return null
    return {
      me: { username: r.username, device: r.device, aek, signaturePub: sig },
      peer,
      send: (payload, toDevice, txn) =>
        void acct.conn.ws.sendVerify({
          type: 'e2ee_verify',
          to: peer,
          device: toDevice,
          txn,
          payload,
        }),
      keys: async device => {
        const dir = await directory(peer).catch(() => null)
        if (!dir) return null
        await r.book.see(peer, dir).catch(() => {})
        const key = r.book.get(peer)?.first_aek
        const dev = dir.devices.find(d => d.id === device)
        const pub = dev ? unb64u(dev.signature_pub) : null
        const k = key ? unb64u(key) : null
        if (!dev || dev.state === 'revoked' || !key || !k || !pub) return null
        return (await r.mls.certified(peer, dev, key)) ? { aek: k, signaturePub: pub } : null
      },
      time: acct.time,
      changed: showSas,
      verified: aek => void r.book.verify(peer, b64u(aek)).catch(() => {}),
    }
  }

  // This pending device was approved: it takes the key the approving device left.
  const approved = async (r: NonNullable<typeof running>) => {
    patch(e => (e.device ? { ...e, device: { ...e.device, state: 'active' } } : e))
    await followApproval(r.mls, r.username, r.device, true).catch(() => {})
    await readOwn(r.mls, r.username).catch(() => {})
    await readBackup(r.mls).catch(() => {})
  }

  // Another device of the account revoked this one: its keys go, and it stays without a device
  // until set up again.
  const signedOut = async (r: NonNullable<typeof running>) => {
    const engine = r.mls
    idle = r.scope
    stop()
    await engine.forget().catch(() => {})
  }

  const scopeNow = () => {
    const username = get().me?.username
    return username ? { username, scope: scopeOf(acct.conn.origin, username) } : null
  }

  // Other accounts' directory entries, read once until an event says they changed.
  const dirs = new Map<string, Directory | null | Promise<Directory | null>>()
  const dirOf = async (username: string, fresh = false): Promise<Directory | null> => {
    const held = dirs.get(username)
    if (held !== undefined && (!fresh || held instanceof Promise)) return held
    const read = directory(username)
      .catch(() => null)
      .then(dir => {
        if (dirs.get(username) !== read) return null
        dirs.set(username, dir)
        if (dir) notePeer(username, dir)
        return dir
      })
    dirs.set(username, read)
    return read
  }
  const notePeer = (username: string, dir: Directory) =>
    patch(e => ({
      ...e,
      peers: {
        ...e.peers,
        [username]: {
          live: dir.devices.filter(d => d.kind === 'device' && d.state === 'active').map(d => d.id),
          pending: dir.devices
            .filter(d => d.kind === 'device' && d.state === 'pending')
            .map(d => d.id),
        },
      },
    }))

  const saveModes = (fn: (m: DmModes) => DmModes) => {
    const username = get().me?.username
    if (!username) return
    const modes = fn(get().e2ee.modes)
    dmModesSetting.write(acct.conn, modes, username)
    patch(e => ({ ...e, modes }))
  }

  // Checks the source of an encrypted forward once it is shown.
  const checkFwd = (r: NonNullable<typeof running>, id: number, shown: Shown) => {
    if (shown.kind !== 'ok' || shown.inner.fwd === undefined) return
    void checkForward(shown.inner.fwd, shown.text, contentOf(r).signerOf).then(f => {
      if (running !== r) return
      patch(e => {
        const now = e.shown[id]
        return now?.kind === 'ok'
          ? {
              ...e,
              shown: {
                ...e.shown,
                [id]: { ...now, fwd: { author: f.author, created_at: f.created_at } },
              },
            }
          : e
      })
    })
  }

  const opening = new Map<number, symbol>()
  const missing = new Map<number, number>()
  const OPEN_TRIES = 8
  const OPEN_RETRY_MS = 1000
  const SEND_WAIT_MS = 60_000

  const contentOf = (r: NonNullable<typeof running>): ContentDeps => ({
    open: (f, env, frank, signer) => r.mls.openContent(f, env, frank, signer),
    signerOf: async (username, device) => {
      const find = (dir: Directory | null) => dir?.devices.find(d => d.id === device)
      const dev = find(await dirOf(username)) ?? find(await dirOf(username, true))
      return dev ? unb64u(dev.signature_pub) : null
    },
  })

  // Seals what `inner` makes for DM `dm` at its group's current epoch and posts it, waiting
  // while the group gets ready and sealing again when the group moved on. `create` asks for the
  // DM's group when it has none.
  const sealedPost = async <T>(
    dm: number,
    about: { row: Row; target: number },
    inner: (r: NonNullable<typeof running>) => Inner,
    post: (e2ee: E2eeSend) => Promise<T>,
    create: boolean
  ): Promise<{ out: T; inner: Inner }> => {
    const r = running
    if (!r?.owned) throw new Error('Encryption runs in another tab')
    const started = acct.time.now()
    let asked = !create
    for (let attempt = 0; ; attempt++) {
      const gid = groupOfDm(dm)
      if (!gid && !asked) {
        asked = true
        await ask(
          e2eeApi.dmGroup(dm, { compliance_seen: !!get().settings.e2ee_compliance_key })
        ).catch(e => {
          if (statusOf(e) !== 409) throw e
        })
      }
      if (gid && liveGroup(dm) === gid) {
        const made = inner(r)
        const sealed = await r.mls.sealContent(gid, `d:${dm}`, made, about)
        if (sealed) {
          try {
            const timer = typeof made.exp === 'number' && made.exp > 0 ? made.exp : 0
            const e2ee = { env: sealed.env, frank: sealed.frank }
            return {
              out: await post(timer ? { ...e2ee, expires_in: timer } : e2ee),
              inner: made,
            }
          } catch (e) {
            const why = refusalOf(e)
            if (why.status !== 409 || why.kind !== 'encryption') throw e
          }
        }
      }
      if (acct.time.now() - started > SEND_WAIT_MS)
        throw new Error("Can't send right now. Try again.")
      await new Promise<void>(done =>
        acct.time.after(Math.min(4000, 250 * 2 ** Math.min(attempt, 4)), done)
      )
    }
  }

  // Encrypted messages whose annotations this tab follows, and the list each was read from.
  const followed = new Map<number, Message>()
  const synced = new Map<number, Annotation[] | undefined>()

  const putNotes = (id: number, fn: (n: Record<number, Note>) => Record<number, Note>) => {
    if (!followed.has(id) && !get().e2ee.shown[id]) return
    patch(e => ({ ...e, notes: { ...e.notes, [id]: fn(e.notes[id] ?? {}) } }))
  }

  // Opens annotation `a` of `m`, trying again while its epoch arrives.
  const noteOf = async (
    r: NonNullable<typeof running>,
    m: Message,
    a: Annotation
  ): Promise<Note | null> => {
    for (let tries = 0; ; tries++) {
      try {
        return await openNote(m, a, contentOf(r))
      } catch (e) {
        if (!(e instanceof MissingEpoch) || tries >= OPEN_TRIES || running !== r)
          return { id: a.id, kind: kindOf(a), author: a.author, at: a.created_at, inner: null }
        await new Promise<void>(done => acct.time.after(OPEN_RETRY_MS * (tries + 1), done))
      }
    }
  }

  const kindOf = (a: Annotation) => noteKind(a.kind) ?? 'react'

  const ownNote = (m: Message, a: Annotation, inner: Inner) =>
    putNotes(m.id, n => ({
      ...n,
      [a.id]: { id: a.id, kind: kindOf(a), author: a.author, at: a.created_at, inner },
    }))

  const annotating = new Set<string>()

  const actions: E2eeActions = {
    e2eeLetterDevice: () => {
      const r = running
      const { me, e2ee } = get()
      if (
        !r ||
        r.username !== me?.username ||
        e2ee.device?.state !== 'active' ||
        r.device !== e2ee.device.id ||
        e2ee.keyAlarm ||
        !e2ee.holdsKey ||
        !e2ee.backup.held
      )
        return null
      const { newLetterKey, signLetterKey, openLetter } = r.mls
      return { newLetterKey, signLetterKey, openLetter }
    },
    e2eeDialog: d => patch(e => ({ ...e, dialog: d })),
    e2eeSetUp: async reauth => {
      const at = scopeNow()
      if (!at) return
      patch(e => ({ ...e, setup: 'working' }))
      const engine = running?.scope === at.scope ? running.mls : await mls(at.scope, true, page)
      try {
        const done = await engine.setUp(
          at.username,
          sharedNext,
          deviceName(),
          limitsOf(get().instance).e2ee,
          reauth ?? null
        )
        sharedNext = false
        patch(e => ({
          ...e,
          setup: done.kind === 'first' ? 'needs_key' : 'idle',
          renewed: e.renewed || renewedOf(done),
        }))
      } catch (e) {
        patch(x => ({ ...x, setup: 'needs_key' }))
        throw e
      } finally {
        if (running?.mls !== engine) engine.close()
      }
      idle = null
      if (running?.scope === at.scope) stop()
      follow(get(), get())
    },
    e2eeSharedNext: on => {
      sharedNext = on
    },
    e2eeReadQr: async text => (running ? running.mls.readQr(text) : null),
    e2eeCheckScan: async q => {
      const r = running
      if (!r) return { kind: 'mismatch' }
      return r.mls.checkScan(r.username, q)
    },
    e2eeApprove: async q => {
      const r = running
      if (!r) return 'mismatch'
      const out = await r.mls.approveByQr(r.username, q)
      await readOwn(r.mls, r.username).catch(() => {})
      return out
    },
    e2eeCertifyApplication: async (keys, app, seq, groups) => {
      const r = running
      const e = get().e2ee
      if (!r || !e.holdsKey || e.device?.state !== 'active' || e.device.id !== r.device)
        throw new Error(NOT_SET_UP)
      const signed = await r.mls.certifyApplication(keys, app, seq, groups)
      if (r !== running) throw new Error(NOT_SET_UP)
      return signed
    },
    e2eeRevoke: async (deviceId, reason, reauth) => {
      const r = running
      if (!r) return 'needs_reauth'
      const st = get().e2ee
      const approvedOne = st.own.some(d => d.id === deviceId && d.state === 'active')
      const out = await r.mls.revokeOther(deviceId, reason, reauth ?? null)
      await readOwn(r.mls, r.username).catch(() => {})
      const aek = get().e2ee.ownAek
      if (out === 'revoked' && approvedOne && st.backup.live && st.holdsKey && aek) {
        await resealBackup(backupOf(r.mls, r.username), { identityPub: aek }).catch(() => {})
        await readBackup(r.mls).catch(() => {})
      }
      return out
    },
    e2eeNewKey: async (reauth, words) => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      const sealing = words ? await phraseSeed(words) : null
      await r.mls.makeNewKey(r.username, reauth)
      await readOwn(r.mls, r.username).catch(() => {})
      if (sealing) {
        await makeBackup(backupOf(r.mls, r.username), sealing).catch(e =>
          get().setError(errorText(e))
        )
        await readBackup(r.mls).catch(() => {})
      }
    },
    e2eeBackupOn: async words => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      await makeBackup(backupOf(r.mls, r.username), await phraseSeed(words))
      await readBackup(r.mls)
      await upload()
    },
    e2eeBackupNotNow: () => {
      const username = get().me?.username
      if (!username) return
      const prefs = { ...get().e2ee.prefs, backupAsked: true }
      e2eePrefsSetting.write(acct.conn, prefs, username)
      patch(e => ({ ...e, prefs }))
    },
    e2eePhraseApprove: async words => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      const out = await approveByPhrase(backupOf(r.mls, r.username), await phraseSeed(words))
      if (out !== 'approved') return out
      patch(e => ({
        ...e,
        ask: null,
        badApproval: false,
        device: e.device ? { ...e.device, state: 'active' } : e.device,
      }))
      await readOwn(r.mls, r.username).catch(() => {})
      await readBackup(r.mls).catch(() => {})
      reopenMissing()
      void restoreNow(r).catch(() => {})
      return out
    },
    e2eePhraseChanged: async words => {
      const r = running
      const st = get().e2ee
      const before = st.backup.version > 0
      patch(e => ({ ...e, backup: { ...e.backup, phrase: true } }))
      if (!r || st.device?.state !== 'active' || !st.holdsKey || st.backup.off) return false
      await makeBackup(backupOf(r.mls, r.username), await phraseSeed(words))
      await readBackup(r.mls).catch(() => {})
      void upload()
      return before
    },
    e2eeExportKeys: async (password, identity, watch) => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      const t = limitsFor(r.username, acct.conn).transfer
      return exportKeys(
        { mls: r.mls, kdf: defaultKdf(t), bounds: kdfBounds(t), ...(watch ? { watch } : {}) },
        password,
        identity
      )
    },
    e2eeImportKeys: async (text, password, watch) => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      const dir = await directory(r.username)
      const t = limitsFor(r.username, acct.conn).transfer
      const deps = {
        mls: r.mls,
        kdf: defaultKdf(t),
        bounds: kdfBounds(t),
        ...(watch ? { watch } : {}),
      }
      const out = await importKeys(deps, text, password, {
        identityPub: dir.identity_pub,
        identitySeq: dir.identity_seq ?? 0,
      })
      await readOwn(r.mls, r.username).catch(() => {})
      reopenMissing()
      return out
    },
    e2eeKeysLimits: () => limitsFor(get().me?.username ?? '', acct.conn).transfer,
    e2eeForgetKeys: async age => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      const n = await r.mls.forgetBefore(Math.floor(acct.time.now() / 1000) - age)
      if (n > 0) {
        // Messages opened before are opened again; the ones whose keys went fail at once.
        for (const id of Object.keys(get().e2ee.shown)) missing.set(Number(id), OPEN_TRIES)
        patch(e => ({ ...e, shown: {} }))
      }
      return n
    },
    e2eeApprovedOnly: async on => {
      const r = running
      if (!r) return
      await r.mls.setApprovedOnly(on)
      await readOwn(r.mls, r.username).catch(() => {})
    },
    e2eeRename: async (deviceId, label) => {
      const r = running
      if (!r) return
      await ask(e2eeApi.rename(deviceId, { label }))
      await readOwn(r.mls, r.username).catch(() => {})
    },
    e2eeRotateNow: async dm => {
      const m = owned()
      const gid = groupOfDm(dm)
      if (m && gid) await m.rotateNow(gid)
    },
    e2eePeer: async username => {
      if (!get().me) return null
      const dir = await dirOf(username, true)
      const r = running
      if (!dir) return null
      if (r && username !== r.username) await r.book.see(username, dir)
      const rec = r?.book.get(username)
      const aek = rec?.first_aek ?? dir.identity_pub
      if (!aek) return null
      return { aek, trust: rec ? stateOf(rec, aek) : 'unverified', devices: dir.devices }
    },
    e2eeMarkVerified: async (username, aek) => {
      await running?.book.verify(username, aek)
    },
    e2eeVerifyStart: username => {
      const r = running
      if (!r || (sas && live(sas))) return
      void sasDeps(r, username).then(d => {
        if (!d || (sas && live(sas))) return
        sas = startSas(d)
        showSas()
      })
    },
    e2eeVerifyAccept: () => sas?.accept(),
    e2eeVerifyConfirm: () => sas?.confirm(),
    e2eeVerifyCancel: () => sas?.cancel(),
    e2eeRenewedSeen: () => patch(e => ({ ...e, renewed: false })),
    e2eeVerifyDismiss: () => {
      if (sas && live(sas)) sas.cancel()
      sas = null
      showSas()
    },
    e2eeBlockDevice: async (username, device, on) => {
      await running?.book.block(username, device, on)
    },
    e2eeDmLock: (dm, on) => saveModes(m => withLocal(m, dm, { encrypt: on })),
    e2eeDmDefault: on => saveModes(m => ({ ...m, def: on })),
    e2eeForget: ids =>
      patch(e => {
        const shown = { ...e.shown }
        const notes = { ...e.notes }
        for (const id of ids) {
          opening.delete(id)
          missing.delete(id)
          synced.delete(id)
          followed.delete(id)
          delete shown[id]
          delete notes[id]
        }
        return { ...e, shown, notes }
      }),
    e2eeOpen: (m, again = false) => {
      const r = running
      const dm = m.dm_id
      if (!r || !m.e2ee || dm === null || opening.has(m.id)) return
      if (!again && get().e2ee.shown[m.id]) return
      const token = Symbol()
      opening.set(m.id, token)
      patch(e => ({ ...e, shown: { ...e.shown, [m.id]: { kind: 'pending' } } }))
      void openMessage(m, contentOf(r))
        .catch((): Shown => ({ kind: 'failed', reason: 'decrypt' }))
        .then(shown => {
          if (running !== r || opening.get(m.id) !== token) return
          opening.delete(m.id)
          // The epoch may arrive with the group's next commit or Welcome: try again a few times.
          const tries = missing.get(m.id) ?? 0
          if (shown.kind === 'failed' && shown.reason === 'missing_epoch' && tries < OPEN_TRIES) {
            missing.set(m.id, tries + 1)
            acct.time.after(OPEN_RETRY_MS * (tries + 1), () => {
              if (running === r && missing.get(m.id) === tries + 1) get().e2eeOpen(m, true)
            })
            return
          }
          missing.delete(m.id)
          patch(e => ({ ...e, shown: { ...e.shown, [m.id]: shown } }))
          if (shown.kind === 'ok' && !localOf(get().e2ee.modes, dm).ever)
            saveModes(x => withLocal(x, dm, { ever: true }))
          if (shown.kind === 'ok') checkFwd(r, m.id, shown)
        })
    },
    e2eeSendDm: async (dm, text, replyTo, post, extra = {}) => {
      const made = (r: NonNullable<typeof running>, fwd?: Forward) =>
        messageInner({
          username: r.username,
          device: r.device,
          text,
          replyTo,
          now: acct.time.now(),
          ...extra,
          ...(fwd ? { fwd } : {}),
        })
      const { out: sent, inner } = await sealedPost(
        dm,
        { row: 1, target: 0 },
        r => {
          const fwd = extra.fwd
          if (!fwd?.original) return made(r, fwd)
          const full = made(r, fwd)
          if (encodedFits(full, 'standard')) return full
          const { original: _, ...plain } = fwd
          return made(r, plain)
        },
        post,
        true
      )
      const own: Shown = { kind: 'ok', text: inner.text as string, inner, mismatch: false }
      patch(e => ({ ...e, shown: { ...e.shown, [sent.id]: own } }))
      if (running) checkFwd(running, sent.id, own)
      saveModes(x => withOwnSend(withLocal(x, dm, { ever: true }), dm, sent.id))
      return sent
    },
    e2eeCallChoice: dmId => {
      const s = get()
      const dm = s.dms.find(d => d.id === dmId)
      if (!dm || dm.is_self || !running) return null
      const how = dmSendOf(s, dm, true)
      if (!('send' in how) || how.send !== 'encrypted') return null
      return e2eeSupported() ? defaultChoice(localOf(s.e2ee.modes, dmId)) : 'plain'
    },
    e2eeCallPlace: async (dmId, choice) => {
      const peer = get().dms.find(d => d.id === dmId)?.other.username
      const c = callsOf()
      if (!c || !peer) return null
      const placed = await c.place(dmId, peer, choice)
      return { links: placed.links, sendOffer: placed.sendOffer }
    },
    e2eeCallAnswer: async dmId => {
      const c = callsOf()
      if (!c)
        return { links: { keys: null, plain: [], withheld: [] }, sendAnswer: async () => null }
      const ring = get().e2ee.call?.ring
      const a = await c.answer(dmId)
      if (a.links.keys === null && ring === 'ring_encrypted' && e2eeSupported())
        throw new Error('Waiting for encryption keys')
      return a
    },
    e2eeCallEnd: () => calls?.end(),
    e2eeCallRekey: async () => (await calls?.rekey()) ?? false,
    e2eeCallSwitch: async () => (await calls?.switchMode()) ?? false,
    e2eeCallConsent: async () => {
      await calls?.consent()
    },
    e2eeRequireEncryptedCalls: on => {
      const username = get().me?.username
      if (!username) return
      const prefs = { ...get().e2ee.prefs, requireEncryptedCalls: on }
      e2eePrefsSetting.write(acct.conn, prefs, username)
      patch(e => ({ ...e, prefs }))
    },
    e2eeLocalSearch: on => {
      const username = get().me?.username
      if (!username) return
      const prefs = { ...get().e2ee.prefs, search: on }
      e2eePrefsSetting.write(acct.conn, prefs, username)
      patch(e => ({ ...e, prefs }))
      if (on && acct.palettePrefs.usePaletteUi.getState().prefs.index === 'off') {
        acct.palettePrefs.setIndexMode('loaded')
        acct.indexer.setIndexModeNow('loaded')
      }
    },
    e2eeNotifyText: on => {
      const username = get().me?.username
      if (!username) return
      const prefs = { ...get().e2ee.prefs, notifyText: on }
      e2eePrefsSetting.write(acct.conn, prefs, username)
      patch(e => ({ ...e, prefs }))
    },
    e2eeNotifyBody: async m => {
      if (!m.e2ee || !get().e2ee.prefs.notifyText) return null
      get().e2eeOpen(m)
      const done = () => get().e2ee.shown[m.id]?.kind !== 'pending'
      if (!done())
        await new Promise<void>(resolve => {
          const finish = () => {
            off()
            stopWait()
            resolve()
          }
          const off = acct.store.subscribe(() => {
            if (done()) finish()
          })
          const stopWait = acct.time.after(NOTIFY_OPEN_MS, finish)
        })
      return sealedTextOf(get(), m)
    },
    e2eeForwardMode: to => {
      const s = get()
      if (to.kind !== 'dm') return 'plain'
      const dm = s.dms.find(d => d.id === to.id)
      if (!dm || dm.is_self) return 'plain'
      const how = dmSendOf(s, dm, localOf(s.e2ee.modes, dm.id).encrypt)
      return 'send' in how && how.send === 'encrypted' ? 'encrypted' : 'plain'
    },
    e2eeForward: async (m, to, files) => {
      const r = running
      if (!r) throw new Error(NOT_SET_UP)
      const proof = await proofOf(m, contentOf(r))
      if (!proof || proof.inner.k !== 'msg' || typeof proof.inner.text !== 'string')
        throw new Error("This message can't be forwarded")
      const text = proof.inner.text
      const key = FILE_KEY.parse(proof.inner.file)
      const media = m.e2ee?.media
      const blob =
        files && key.ok && media && !media.removed
          ? await mediaBlobOf(acct, media.id).then(sealed => openFile(sealed, key.value))
          : null
      if (files && key.ok && media && !media.removed && !blob)
        throw new Error("This message's file couldn't be opened")
      const named =
        blob && key.ok ? new File([blob], key.value.name, { type: key.value.mime }) : null
      if (get().e2eeForwardMode(to) === 'encrypted') {
        const dm = to.id
        let file: FileKey | undefined
        if (named) {
          const sent = await cleanFile(named, keepsPhotoDetails(acct.conn, get().me?.username))
          const sealing = await sealFile(sent, (await imageFacts(sent)) ?? {})
          const up = await ask(asks.uploadSealed(sealing.sealed, `d:${dm}`))
          file = { ...sealing.key, media_id: up.id }
        }
        const fwd = forwardOf(proof, m.created_at, 'dm', () => true)
        await get().e2eeSendDm(
          dm,
          text,
          null,
          e2ee =>
            ask(
              asks.sendDmMessage(dm, '', {
                e2ee,
                ...(file?.media_id ? { media_id: file.media_id } : {}),
              })
            ),
          { fwd, ...(file ? { file } : {}) }
        )
        return
      }
      const place = to.kind === 'dm' ? `d:${to.id}` : `c:${to.id}`
      const keep = keepsPhotoDetails(acct.conn, get().me?.username)
      const up = named ? await ask(asks.uploadMedia(named, place, { keep })) : null
      await ask(
        e2eeApi.forwardPlain(m.id, {
          target: to.kind === 'dm' ? { dm_id: to.id } : { channel_id: to.id },
          inner: revealOf(proof),
          fk: String(proof.inner.fk),
          ...(up ? { media_id: up.id } : {}),
        })
      )
    },
    e2eeEvidence: async (m, context) => {
      const r = running
      if (!r || !m.e2ee) return null
      const reveal = async (x: Message) => {
        const proof = await proofOf(x, contentOf(r))
        return proof && typeof proof.inner.fk === 'string'
          ? { message_id: x.id, inner: revealOf(proof), fk: proof.inner.fk }
          : null
      }
      const own = await reveal(m)
      if (!own) return null
      const earlier = await Promise.all(context.filter(x => x.e2ee).map(reveal))
      return { ...own, context: earlier.filter(x => x !== null) }
    },
    e2eeNotes: m => {
      const r = running
      if (!r || !m.e2ee || m.dm_id === null) return
      followed.set(m.id, m)
      if (synced.has(m.id) && synced.get(m.id) === m.annotations) return
      synced.set(m.id, m.annotations)
      void (async () => {
        const list = [...(m.annotations ?? [])]
        let after = Math.max(0, ...list.filter(a => a.kind !== 'edit').map(a => a.id))
        for (let more = !!m.annotations_more; more;) {
          const page = await ask(e2eeApi.annotations(m.id, { after })).catch(() => [])
          if (running !== r || !followed.has(m.id)) return
          list.push(...page)
          more = page.length >= 50
          after = page.at(-1)?.id ?? after
        }
        const top = Math.max(0, ...list.map(a => a.id))
        const held = get().e2ee.notes[m.id] ?? {}
        const opened = await Promise.all(list.filter(a => !held[a.id]).map(a => noteOf(r, m, a)))
        if (running !== r) return
        const fresh = new Map(opened.flatMap(n => (n ? [[n.id, n] as const] : [])))
        putNotes(m.id, cur => {
          const next: Record<number, Note> = {}
          for (const n of Object.values(cur)) if (n.id > top) next[n.id] = n
          for (const a of list) {
            const n = cur[a.id] ?? fresh.get(a.id)
            if (n) next[a.id] = n
          }
          return next
        })
      })()
    },
    e2eeEdit: async (m, text) => {
      const dm = m.dm_id
      if (dm === null || !m.e2ee) throw new Error('This message is no longer here')
      const { out: saved, inner } = await sealedPost(
        dm,
        { row: NOTE_ROW.edit, target: m.id },
        r =>
          noteInner(
            { username: r.username, device: r.device, now: acct.time.now(), exp: m.e2ee?.timer },
            { kind: 'edit', text }
          ),
        e2ee => ask(e2eeApi.edit(m.id, e2ee)),
        false
      )
      const edit = saved.annotations?.findLast(a => a.kind === 'edit')
      if (edit) ownNote(m, edit, inner)
      return saved
    },
    e2eeAnnotate: async (m, body) => {
      const dm = m.dm_id
      if (dm === null || !m.e2ee) throw new Error('This message is no longer here')
      const { out, inner } = await sealedPost(
        dm,
        { row: NOTE_ROW[body.kind], target: m.id },
        r =>
          noteInner(
            { username: r.username, device: r.device, now: acct.time.now(), exp: m.e2ee?.timer },
            body
          ),
        e2ee => ask(e2eeApi.annotate(m.id, { kind: body.kind, ...e2ee })),
        false
      )
      ownNote(m, out.annotation, inner)
    },
    e2eeUnannotate: async (m, aid) => {
      await ask(e2eeApi.removeAnnotation(m.id, aid))
      putNotes(m.id, n => {
        const next = { ...n }
        delete next[aid]
        return next
      })
    },
    e2eeReact: async (m, emoji) => {
      const me = get().me?.username
      const key = `${m.id}:${emoji}`
      if (!me || annotating.has(key)) return
      annotating.add(key)
      try {
        const mine = Object.values(get().e2ee.notes[m.id] ?? {}).filter(
          n => n.kind === 'react' && n.author === me && n.inner?.emoji === emoji
        )
        if (!mine.length) return await get().e2eeAnnotate(m, { kind: 'react', emoji })
        for (const n of mine) await get().e2eeUnannotate(m, n.id)
      } finally {
        annotating.delete(key)
      }
    },
    e2eeHold: h => patch(e => ({ ...e, hold: h })),
    e2eeIntro: i => patch(e => ({ ...e, intro: i })),
    e2eeIntroSeen: () => saveModes(m => ({ ...m, told: true })),
    e2eeConfirm: async (dm, device) => {
      if (device) await running?.book.ack(device.username, device.id)
      else patch(e => ({ ...e, confirmed: { ...e.confirmed, [dm]: true } }))
    },
    e2eeDowngraded: dm =>
      patch(e => (e.downgraded[dm] ? e : { ...e, downgraded: { ...e.downgraded, [dm]: true } })),
    e2eeVerifiedOnly: on => {
      const username = get().me?.username
      if (!username) return
      const prefs = { ...get().e2ee.prefs, verifiedOnly: on }
      e2eePrefsSetting.write(acct.conn, prefs, username)
      patch(e => ({ ...e, prefs }))
    },
  }

  return {
    handlers,
    actions,
    follow,
    forget: () => {
      idle = null
      stop()
    },
    // Looks for this account's device again, once one was set up or bound.
    refresh: () => {
      idle = null
      follow(get(), get())
    },
  }
}
