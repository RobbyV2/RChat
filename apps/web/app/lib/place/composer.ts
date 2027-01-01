import { previewTimer } from './timer'
import { postGuestMessage } from './guest_message'
import { p2pTimerKey, timerFor } from '../disappearing'
import { hostedPostRefusal, hostedSlowMode } from '../hosted_slowmode'
import { activeForward } from '../forward'
import type { RChatState } from '../store_types'
import { draftSwitches, hostedSwitches, roomSwitches, offHere } from './features'
import type { AccountSession } from '../client/session'
import { openGifLibrary, type GifLibrary } from '../gif_library'
import type { P2pApp } from '../p2p/app/runtime'
import { time } from '../platform/time'
import { policyOf, messageLimit, uploadLimit } from '../account_policy'
import { limitsOf } from '../instance_limits'
import { chatKey, chatScope, threadKey, threadScope } from '../p2p/app/store'
import { LIMITS as P2P_LIMITS } from '../p2p/content'
import { bodyTooLong, fullNote } from '../p2p/dm'
import { peerServer } from '../actions/p2p_server'
import { canOf, p2pMask } from '../channel_perms'
import { previewUrls } from '../embed_links'
import {
  NO_PREVIEWS,
  buildPreviews,
  draftPreviews,
  senderChip,
  type HeldPreviews,
  type PreviewsState,
} from '../link_previews'
import type { SenderPreview } from '../p2p/sender_previews'
import { guestPostingStatus } from '../guest_chat'
import { outgoing } from '../link_safety'
import {
  handleName,
  nameText,
  p2pName,
  personCalled,
  unnamed,
  type Label,
  type P2pName,
  type PersonName,
} from '../names'
import { displayName } from '../p2p/contacts'
import { TRANSFERRED_TEXT } from '../p2p/flows'
import { channelCan, messageServer, myPerms, userRefFor } from '../selectors'
import { hasPerm, Perm } from '../types'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import type { RichEmbed, UserRef } from '../types'
import { viewKey } from '../view'
import { textOnlyDestination } from '../channel_content'
import {
  fwdSource,
  instanceServer,
  p2pDestination,
  p2pForward,
  type ForwardDestination,
  type ForwardClip,
  FORWARD_FILE_UNAVAILABLE,
} from '../forward'
import { clipAllowed, clipSourceNames, peerClipFiles, peerClipMessage } from '../forward_viewing'
import { identityScopeKey } from '../p2p/app/host'
import { defineFeature } from './feature'
import { dmDelivery, dmLockOf } from '../slices/e2ee'
import { sealedFileCapacity } from '../e2ee/file_seal'
import { hostedSchedule } from '../hosted_schedule'
import { built, type Live } from './live'
import { gateOpen, sendLater } from './send_later'
import { looksAt } from './looks'
import { P2pDm, P2pRoom } from './place'
import { shownOf } from './shown'
import { namePasted } from '../pasted_files'
import { altError } from '../alt_text'
import { previewFor } from '../apps/preview'
import { hasInviteCode, INVITE_POST_TEXT } from '../p2p/flows'
import type { RelayChoice } from '../relays'
import { charCount, messageFilterOn } from '../rules'
import { sedInDraft } from '../sed'
import { eachShownTyper } from '../server_profile'
import { shownUser, type ShownPerson } from '../people'
import { p2pMembersHidden, viewMembersHidden } from '../member_list'
import { loaded as rulesLoaded } from '../perms'
import { samePic } from '../p2p/pictures'
import { ownsP2pServer } from '../p2p/server/types'
import type { OwnLoad } from '../own_loads'
import type { PollTarget } from '../polls_store'
import { pollAtTime, pollSnapshot, forwardedPoll } from '../p2p/polls'
import { RULES_POLLS } from '../p2p/acl/rules'
import {
  BLOCKED,
  type ComposerDraft,
  type ScheduledItem,
  type ScheduledOps,
  type ScheduledSide,
} from '../scheduled'
import type { UploadMode } from '../attachments'
import { roomGuards, type GuardDraft, type GuardHost } from '../p2p/rule_guard'
import { MATCHES, MATCHES_TITLE, SEND_ANYWAY } from '../guard_text'
import { overridden, replyPreference, type ReplyPreference } from '../reply_preference'
import type { Replying as HostedReply } from '../replies'

// Which of a place's lists a composer writes to: the conversation on screen or its open thread.
export type ComposerList = 'main' | 'thread'

export interface PeerPollTarget {
  kind: 'peer'
  place: P2pRoom | P2pDm
  key: string
  list: ComposerList
}
export type CreatePollTarget = PollTarget | PeerPollTarget

export interface ComposeState {
  // What the draft, the reply and the sends go by; null with nothing to write to.
  key: string | null
  text: string
  // The most characters a message holds.
  max: number
  // The message being answered; null while none is.
  replying: Replying | null
  // Rises each time the field is asked to take the focus; 0 while it never was.
  focus: number
  // When slow mode lets the next message through (ms); 0 without a wait.
  slowUntil: number
  slowSeconds: number
  slowExempt: boolean
  // Where a poll made here is posted, if the reader may make one.
  poll: CreatePollTarget | null
  to: WriteTo
  // What the completions of the field draw their people and messages by.
  listKey: string | null
  // The instance's word filter checks what is written here.
  filtered: boolean
  // Written as a P2P identity, to its peers.
  peer: boolean
}

// What a field says it writes to.
export interface WriteTo {
  timer?: number
  threadEnds?: number | null
  // The thread, a channel by its name, or a person; null while not known.
  what:
    | { kind: 'thread' }
    | { kind: 'channel'; name: string }
    | { kind: 'person'; name: PersonName | P2pName }
    | null
  // Your own place: its names are yours to read unmasked.
  own: boolean
  // What stands there while names are hidden; null where the name stays.
  hidden: Label | null
}

const sameTo = (a: WriteTo, b: WriteTo) =>
  a.timer === b.timer &&
  a.threadEnds === b.threadEnds &&
  a.own === b.own &&
  a.hidden === b.hidden &&
  a.what?.kind === b.what?.kind &&
  (a.what?.kind === 'channel' && b.what?.kind === 'channel' ? a.what.name === b.what.name : true) &&
  (a.what?.kind === 'person' && b.what?.kind === 'person'
    ? nameText(a.what.name) === nameText(b.what.name)
    : true)

// `read`, keeping the last value while it says the same.
const keptTo = (read: () => WriteTo) => {
  let held: WriteTo | null = null
  return () => {
    const next = read()
    if (held === null || !sameTo(held, next)) held = next
    return held
  }
}

// The messages scheduled for later, as the chip above a composer and Send later read them.
export interface LaterState {
  side: ScheduledSide
  // Waiting messages stay visible after scheduling is turned off.
  stop: string | null
  items: ScheduledItem[]
  // What a row of the list can do; null where nothing can be scheduled.
  ops: ScheduledOps | null
  // Whether this list's scheduled messages are fetched from where they are kept.
  fetched: boolean
  // What a failed fetch is filed under; null where nothing is fetched.
  notice: OwnLoad | null
}

// Who is typing in a list, as the line above its composer names them.
export interface Typers {
  names: string[]
  pictures: ShownPerson[]
  // The accounts whose look in `server` is not loaded yet.
  ask: string[]
  server: string | null
}

const sameList = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((x, i) => x === b[i])

const samePictures = (a: ShownPerson[], b: ShownPerson[]) =>
  a.length === b.length &&
  a.every((who, i) => {
    const other = b[i]
    return (
      who === other ||
      (who.username === other.username &&
        who.avatar_kind === other.avatar_kind &&
        who.avatar_color === other.avatar_color &&
        who.avatar_image === other.avatar_image &&
        (who.avatar_pic === undefined) === (other.avatar_pic === undefined) &&
        samePic(who.avatar_pic, other.avatar_pic))
    )
  })

// `read`, keeping the last value while it names the same people.
const keptTypers = (read: () => Typers) => {
  let held: Typers | null = null
  return () => {
    const next = read()
    if (
      held === null ||
      held.server !== next.server ||
      !sameList(held.names, next.names) ||
      !samePictures(held.pictures, next.pictures) ||
      !sameList(held.ask, next.ask)
    )
      held = next
    return held
  }
}

// Bound when the picker opens. It cannot be used to schedule a replacement draft.
export type ScheduleSelection = (at: number) => Promise<string | null>

// What the screen around a composer gives Send later.
export interface LaterUi {
  // Opens the date and time picker.
  pick: (save: ScheduleSelection) => void
  // Something is being added to the draft that Send later cannot take.
  busy: boolean
}

// The message a draft answers, as its bar above the composer says it.
export interface Replying {
  // Its author: an account as `server` shows it (null: no server's look), or a name the place
  // gives.
  to:
    { kind: 'account'; user: UserRef; server: string | null } | { kind: 'named'; name: PersonName }
  // Whether the answer pings the author; null where there is nothing to choose (your own
  // message).
  mention: boolean | null
  // What the author asked for, when the answer goes against it.
  against: ReplyPreference | null
}

// Where a forwarded copy goes when it is sent from a list.
export interface ForwardTo {
  // What the choice to name the source and the send under way go by.
  key: string
  destination: ForwardDestination
  // Only text can be written there.
  textOnly: boolean
}

// A file held with a draft until it is sent.
export interface DraftFile {
  id: string
  file: File
  spoiler: boolean
  // "Describe this image", as typed.
  alt: string
  // Which way it goes where there are two; `switchable` while the other way is open to it.
  mode: { now: UploadMode; switchable: boolean } | null
  // What stands under its name: nothing, its size once ready, how far it is prepared (0..1), or
  // why it cannot be sent.
  status:
    | { kind: 'ready'; bytes: number }
    | { kind: 'preparing'; done: number }
    | { kind: 'failed'; why: string }
    | null
}

// Rich embeds held with a draft until it is sent.
export interface EmbedsState {
  held: readonly RichEmbed[]
  // Whether embeds can be added here.
  can: boolean
  // Whether a link from the site's GIF provider can be picked here.
  gifs: boolean
}

const NO_EMBEDS: readonly RichEmbed[] = []

// The embeds held with each draft of one owner's composers, by draft key.
const heldEmbeds = () => {
  let map: Record<string, readonly RichEmbed[]> = {}
  const subs = new Set<() => void>()
  return {
    get: (key: string | null) => (key === null ? NO_EMBEDS : (map[key] ?? NO_EMBEDS)),
    set: (key: string, list: readonly RichEmbed[]) => {
      map = { ...map, [key]: list.length ? list : NO_EMBEDS }
      for (const changed of subs) changed()
    },
    subscribe: (changed: () => void) => {
      subs.add(changed)
      return () => {
        subs.delete(changed)
      }
    },
  }
}

type HeldEmbeds = ReturnType<typeof heldEmbeds>

const linksOf = (text: string) => previewUrls(text).join('\n')

// Calls `changed` when either source changes.
const both =
  (a: (changed: () => void) => () => void, b: (changed: () => void) => () => void) =>
  (changed: () => void) => {
    const offA = a(changed)
    const offB = b(changed)
    return () => {
      offA()
      offB()
    }
  }

export interface FilesState {
  // How many files a draft takes at a time; null where none can be added.
  add: 'one' | 'many' | null
  disabledReason?: string
  // Additional limit at the destination, if the recording needs a server upload.
  recordingBytes?: number
  held: DraftFile[]
  // Held files cannot be sent here.
  stuck: boolean
  // Every file goes peer-to-peer.
  peer: boolean
  // Only the local library of this composer owner, where it may supply files.
  library: GifLibrary | null
}

// The handle is stable across file progress, including while the picker is open. Making
// one does not open storage or read any of the pictures.
const gifLibraryOf = (account: AccountSession, app: P2pApp | null) =>
  built(
    () => {
      const { me, guest } = account.store.getState()
      return [
        account.lifetime.sessionMark(),
        account.conn.origin,
        me?.username,
        guest,
        app?.isCurrent(),
        app?.useP2p.getState().me,
      ] as const
    },
    () => openGifLibrary(account, app)
  )

// Neither a long paste nor a library pick should replace a file already in the draft.
export const hasAttachmentSlot = ({ add, held, stuck }: FilesState) =>
  !stuck && add !== null && held.length < (add === 'one' ? 1 : P2P_LIMITS.att)

const addToDraft = (compose: Compose, make: () => File) => {
  if (!hasAttachmentSlot(compose.files.get())) return null
  const file = make()
  compose.attach([file])
  return compose.files.get().held.some(held => held.file === file) ? file : null
}

export function attachDraftText(compose: Compose, text: string): File | null {
  return addToDraft(compose, () => new File([text], 'message.txt', { type: 'text/plain' }))
}

// Confirming a recording only attaches it. Recheck the destination and its
// permissions after the microphone prompt and playback, before touching a draft.
export function attachDraftRecording(compose: Compose, key: string, file: File): boolean {
  if (compose.state.get().key !== key || !gateOpen(compose.gate.get(), time().now())) return false
  const { recordingBytes } = compose.files.get()
  if (!file.size || (recordingBytes !== undefined && file.size > recordingBytes)) return false
  return addToDraft(compose, () => file) !== null
}

// Re-read both the destination and access after the file is read and authenticated.
// No name, address or other library metadata crosses the attachment boundary.
export async function attachDraftGif(
  compose: Compose,
  key: string,
  library: GifLibrary,
  id: string,
  live: () => boolean
): Promise<boolean> {
  const available = () => {
    if (!live() || compose.state.get().key !== key) return false
    if (!gateOpen(compose.gate.get(), time().now())) return false
    const files = compose.files.get()
    return files.library === library && hasAttachmentSlot(files)
  }
  if (!available()) return false
  const file = await library.attachment(id)
  if (!available() || !addToDraft(compose, () => file)) return false
  // Losing a recent entry cannot undo an accepted attachment.
  void library.used(id).catch(() => {})
  return true
}

const NO_FILES: DraftFile[] = []

// Why nothing can be written to a list, as the bar in the composer's place says it.
export type Gate =
  // Not a member of the server yet; `name` is what the server is called.
  | { kind: 'join'; server: string; name: string }
  // A guest who may write here, in the guest's own field.
  | { kind: 'guestWrite' }
  | { kind: 'guest'; posting: 'off' | 'checking' | 'paused' | 'unavailable' }
  | { kind: 'noSend' }
  | { kind: 'memberPostsOff'; change: (() => void) | null }
  | { kind: 'noThreads' }
  | { kind: 'threadsOff'; line: string }
  // The identity is in use on another device, or this one only reads.
  | { kind: 'elsewhere' }
  | { kind: 'moved'; at: number | null }
  | { kind: 'moving' }
  // No longer (or not yet) a member of the room. `next`: the copy that took the room's place;
  // `forget`: whether the room can be removed from this device.
  | { kind: 'out'; line: string; waiting: boolean; next: string | null; forget: boolean }
  | { kind: 'full'; line: string }
  | { kind: 'noContact' }
  // You blocked the other side of the conversation; `unblock`: whether the block can be lifted
  // from here.
  | { kind: 'blocked'; name: P2pName | PersonName; unblock: boolean }
  | { kind: 'notMutual'; name: P2pName }

export interface GateState {
  // What stands in the composer's place whatever else holds; null with nothing.
  first: Gate | null
  // When a timeout of the reader here ends (ms); null without one.
  until: number | null
  // What stands there once no timeout runs.
  then: Gate | null
}

const OPEN: GateState = { first: null, until: null, then: null }

export { gateOpen } from './send_later'

// A hosted draft's answer as its bar shows it: nothing to choose on your own message.
const hostedReplying = (
  reply: HostedReply,
  server: string | null,
  me: string | undefined
): Replying => {
  const mention = reply.message.author.username === me ? null : reply.mention
  return {
    to: { kind: 'account', user: reply.message.author, server },
    mention,
    against: overridden(mention, replyPreference(reply.message.author.reply_preference)),
  }
}

// The text being written to one list of a place.
export interface Compose {
  state: Live<ComposeState>
  gate: Live<GateState>
  // Opens the copy that took a room's place, and removes a room you are out of from this device.
  openNext: () => void
  forget: () => void
  // Lifts the block that shuts the conversation, where it can be lifted from here.
  unblock: () => void
  // Joins the server whose `join` gate stands, with its password when it asks for one.
  join: (password?: string) => Promise<void>
  // Sends `content` as the guest whose `guestWrite` gate stands.
  sendAsGuest: (content: string) => Promise<void>
  // Sends the draft as written. When a held file needs its storage time chosen first, nothing is
  // sent and `askKeep` is called: `sendKept` then sends it.
  send: (askKeep: () => void) => void
  sendKept: (seconds: number | null, relay: RelayChoice) => void
  later: Live<LaterState>
  fetchLater: () => void
  // The draft as Send later reads it when one of its rows runs.
  laterDraft: (ui: LaterUi) => ComposerDraft | null
  getText: () => string
  setText: (text: string) => void
  // Whether the text is too big to send although its character count fits.
  oversize: (text: string) => boolean
  // Says whether you are typing in `key` (a key of `state`), as often as the place wants it.
  typing: (key: string, active: boolean) => void
  // Starts editing your last message; false when there is none to edit.
  editLast: () => boolean
  cancelReply: () => void
  toggleReplyMention: () => void
  typers: Live<Typers>
  files: Live<FilesState>
  embeds: Live<EmbedsState>
  setEmbeds: (list: readonly RichEmbed[]) => void
  // The link previews of the draft, and the press of their chip: it adds them where the
  // message goes without, and takes them off where it goes with them.
  previews: Live<PreviewsState>
  togglePreview: () => void
  // Adds files to the draft, as many as it takes.
  attach: (files: File[]) => void
  // Takes the files of a paste; false when none of them were taken.
  paste: (files: File[]) => boolean
  detach: (id: string) => void
  describe: (id: string, alt: string) => void
  toggleSpoiler: (id: string) => void
  toggleMode: (id: string) => void
  // A small picture of a held file, where the place made one.
  thumbOf: (id: string) => Promise<string | null>
  // Where a forward sent from this list goes; null with nothing to write to.
  forwardTo: Live<ForwardTo | null>
  // Says that a forward went out to what the screen calls `title`.
  forwarded: (title: Label) => void
  // Sends the message on the forward clipboard here. `showSource`: whether the copy names where
  // it is from (null: the place decides). True once the copy went out.
  forward: (
    showSource: boolean | null,
    signal?: AbortSignal,
    exportFiles?: boolean
  ) => Promise<boolean>
}

export interface Composer {
  at: (list: ComposerList) => Compose
}

const perList = (make: (list: ComposerList) => Compose): Composer => {
  const made = new Map<ComposerList, Compose>()
  return {
    at: list => {
      let known = made.get(list)
      if (!known) {
        known = make(list)
        made.set(list, known)
      }
      return known
    },
  }
}

const never = () => false

const hosted = (account: AccountSession): Composer => {
  const drafts = draftPreviews()
  const held = heldEmbeds()
  const library = gifLibraryOf(account, null)
  return perList(list => {
    const { store } = account
    const keyOf = (initial: boolean) => {
      const s = initial ? store.getInitialState() : store.getState()
      if (list === 'thread') return s.panel?.kind === 'thread' ? `t${s.panel.root.id}` : null
      return s.view ? viewKey(s.view) : null
    }
    // The channel the list writes to; null in a DM.
    const channelOf = (s: ReturnType<typeof store.getState>) =>
      list === 'thread'
        ? s.panel?.kind === 'thread'
          ? s.panel.root.channel_id
          : null
        : s.view?.kind === 'channel'
          ? s.view.channelId
          : null
    const toOf = (initial: boolean) =>
      keptTo((): WriteTo => {
        const s = initial ? store.getInitialState() : store.getState()
        const v = s.view
        const d = v?.kind === 'channel' ? s.servers[v.server] : undefined
        const channel = d?.channels.find(c => c.id === channelOf(s))
        const timer = previewTimer(channel, d?.roles, d?.my_role_ids)
        if (list === 'thread')
          return {
            what: { kind: 'thread' },
            own: false,
            hidden: null,
            timer,
            threadEnds: s.panel?.kind === 'thread' ? s.panel.root.expires_at : null,
          }
        if (v?.kind === 'channel') {
          const creator =
            s.me?.servers.find(x => x.name === v.server)?.creator ?? s.servers[v.server]?.creator
          const name = channel?.name ?? ''
          return {
            timer,
            what: { kind: 'channel', name },
            own: !!s.me && creator === s.me.username,
            hidden: null,
          }
        }
        const dm = v?.kind === 'dm' ? s.dms.find(d => d.id === v.dmId) : undefined
        return {
          what: dm ? { kind: 'person', name: handleName(dm.other.username, dm.is_self) } : null,
          own: dm?.is_self === true,
          hidden: unnamed('Send a direct message'),
        }
      })
    const state = (initial: boolean) => {
      const to = toOf(initial)
      return built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const key = keyOf(initial)
          const slow = hostedSlowMode(s, key)
          return [
            key,
            key === null ? '' : (s.drafts[key] ?? ''),
            messageLimit(s, limitsOf(s.instance).message_chars),
            key === null ? undefined : s.replying[key],
            s.view?.kind === 'channel' ? s.view.server : null,
            s.me?.username,
            key !== null && s.composerFocus?.key === key ? s.composerFocus.n : 0,
            slow.slowUntil,
            slow.slowSeconds,
            slow.slowExempt,
            draftSwitches(s, key).part('polls') === null ||
            !(s.view?.kind !== 'channel' || channelCan(s, s.view.server, channelOf(s)).polls)
              ? null
              : list === 'thread'
                ? s.panel?.kind === 'thread'
                  ? s.panel.root.id
                  : null
                : s.view?.kind === 'channel'
                  ? s.view.channelId
                  : s.view?.kind === 'dm'
                    ? s.view.dmId
                    : null,
            list === 'thread' ? 'thread' : s.view?.kind === 'dm' ? 'dm' : 'channel',
            to(),
            list === 'main' && s.view?.kind === 'channel' && messageFilterOn(s.settings),
          ] as const
        },
        ([
          key,
          text,
          max,
          reply,
          server,
          me,
          focus,
          slowUntil,
          slowSeconds,
          slowExempt,
          poll,
          pollKind,
          to,
          filtered,
        ]): ComposeState => ({
          poll: poll === null ? null : { kind: pollKind, id: poll },
          to,
          listKey: key,
          filtered,
          peer: false,
          key,
          text,
          max,
          focus,
          slowUntil,
          slowSeconds,
          slowExempt,
          replying: reply ? hostedReplying(reply, server, me) : null,
        })
      )
    }
    const get = state(false)
    // The DM the list is in: the one on screen, or the one its thread hangs in.
    const dmOf = (s: RChatState) => {
      const id =
        list === 'thread'
          ? s.panel?.kind === 'thread'
            ? s.panel.root.dm_id
            : null
          : s.view?.kind === 'dm'
            ? s.view.dmId
            : null
      return id === null ? undefined : s.dms.find(d => d.id === id)
    }
    const gate = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const v = s.view
          const root = s.panel?.kind === 'thread' ? s.panel.root : null
          const currentServer = v?.kind === 'channel' ? v.server : null
          const server =
            list === 'thread' && root
              ? root.dm_id !== null
                ? null
                : (messageServer(s, root) ?? currentServer)
              : currentServer
          const channel =
            list === 'thread'
              ? (root?.channel_id ?? null)
              : v?.kind === 'channel'
                ? v.channelId
                : null
          const mine = server === null ? undefined : s.me?.servers.find(x => x.name === server)
          const can = server === null ? null : channelCan(s, server, channel)
          const direct = dmOf(s)
          const other = direct?.other
          return [
            !!direct && !direct.is_self && policyOf(s)?.values.dm_writes === false,
            other !== undefined && s.blocked[other.username] ? other : null,
            server,
            server === null ? null : (s.servers[server]?.display_name ?? server),
            s.guest,
            !s.me || server === null || mine !== undefined,
            server === null ? null : guestPostingStatus(s, server, channel),
            channel !== null && keyOf(initial) !== null,
            mine?.timed_out_until,
            server !== null &&
            s.servers[server]?.channels.find(c => c.id === channel)?.member_posts === false
              ? channel
              : null,
            server !== null && !s.guest && hasPerm(myPerms(s, server), Perm.ManageChannels),
            can === null || can.send,
            can === null || can.threads,
            list === 'thread' && root
              ? offHere(
                  hostedSwitches(s, server, channel),
                  server === null ? 'dm_threads' : 'threads'
                )
              : null,
            list === 'thread' &&
              root !== null &&
              root.reply_count === 0 &&
              !s.messages[`t${root.id}`]?.length,
          ] as const
        },
        ([
          noWrites,
          shut,
          server,
          name,
          guest,
          member,
          posting,
          writable,
          until,
          closedChannel,
          canChange,
          send,
          threads,
          threadLine,
          unstarted,
        ]): GateState => {
          if (noWrites)
            return {
              ...OPEN,
              first: {
                kind: 'full',
                line: 'Sending direct messages is turned off for your account.',
              },
            }
          if (shut !== null)
            return {
              ...OPEN,
              first: {
                kind: 'blocked',
                name: personCalled(shut.display_name, shut.username),
                unblock: true,
              },
            }
          if (server !== null && name !== null && !guest && !member)
            return { ...OPEN, first: { kind: 'join', server, name } }
          const intake: Gate | null =
            closedChannel === null || server === null
              ? null
              : {
                  kind: 'memberPostsOff',
                  change: canChange
                    ? () =>
                        store
                          .getState()
                          .openDialog({ kind: 'channel_features', server, channel: closedChannel })
                    : null,
                }
          if (threadLine !== null && (!guest || posting === 'ready'))
            return { ...OPEN, then: { kind: 'threadsOff', line: threadLine } }
          if (guest) {
            const kind = posting ?? 'unavailable'
            const first: Gate =
              kind === 'ready'
                ? writable
                  ? (intake ?? { kind: 'guestWrite' })
                  : { kind: 'guest', posting: 'unavailable' }
                : { kind: 'guest', posting: kind }
            return { ...OPEN, first }
          }
          if (server === null) return OPEN
          return {
            first: null,
            until: until === undefined || until === null ? null : until * 1000,
            then: !send
              ? { kind: 'noSend' }
              : unstarted && !threads
                ? { kind: 'noThreads' }
                : intake,
          }
        }
      )
    const getGate = gate(false)
    const threadOff = () => {
      if (list !== 'thread') return null
      const stop = getGate().then
      return stop?.kind === 'threadsOff' ? stop.line : null
    }
    const files = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const key = keyOf(initial)
          const v = s.view
          const server = v?.kind === 'channel' ? v.server : null
          const channel = channelOf(s)
          const switches = hostedSwitches(s, server, channel)
          const textOnly = textOnlyDestination(s, key)
          const canAdd =
            !textOnly &&
            (s.settings.asset_uploads || s.settings.p2p_attachments) &&
            (server === null || channelCan(s, server, channel).attach) &&
            switches.part('attachments') !== null
          const max = uploadLimit(s, limitsOf(s.instance).upload_bytes)
          const dm = list === 'main' && canAdd ? dmOf(s) : undefined
          const delivery = dm && dmDelivery(s, dm)
          // A hosted encrypted DM cannot seal a peer-uploaded file. Reserve space
          // for the sealed form even when delivery is waiting for approval.
          const recordingBytes =
            delivery && ('hold' in delivery || delivery.send === 'encrypted')
              ? s.settings.asset_uploads
                ? sealedFileCapacity(max)
                : 0
              : s.settings.asset_uploads
                ? max
                : undefined
          return [
            key === null ? undefined : s.pending[key],
            textOnly,
            s.settings.asset_uploads,
            s.settings.p2p_attachments,
            !s.settings.asset_uploads && !s.settings.p2p_attachments && policyOf(s) !== null,
            max,
            recordingBytes,
            canAdd,
            canAdd && switches.localGifs ? library() : null,
          ] as const
        },
        ([
          pending,
          textOnly,
          uploads,
          p2p,
          restricted,
          max,
          recordingBytes,
          canAdd,
          library,
        ]): FilesState => ({
          add: canAdd ? 'one' : null,
          recordingBytes,
          ...(restricted ? { disabledReason: 'File attachments are off for your account.' } : {}),
          library,
          held:
            pending && !textOnly
              ? [
                  {
                    id: 'file',
                    file: pending.file,
                    spoiler: pending.spoiler,
                    alt: pending.alt ?? '',
                    mode: {
                      now: pending.mode,
                      switchable: uploads && p2p && pending.file.size <= max,
                    },
                    status: null,
                  },
                ]
              : NO_FILES,
          stuck:
            !!pending &&
            !textOnly &&
            (pending.mode === 'server' ? !uploads || pending.file.size > max : !p2p),
          peer: false,
        })
      )
    const getFiles = files(false)
    const embeds = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const key = keyOf(initial)
          const v = s.view
          const server = v?.kind === 'channel' ? v.server : null
          const switches = hostedSwitches(s, server, channelOf(s))
          return [
            held.get(key),
            !textOnlyDestination(s, key) &&
              (server === null || channelCan(s, server, channelOf(s)).embed),
            switches.part('custom_embeds') !== null,
            s.settings.gifs && switches.part('gifs') !== null,
          ] as const
        },
        ([list, allowed, custom, gifs]): EmbedsState => ({
          held: list,
          can: allowed && custom,
          gifs: allowed && gifs,
        })
      )
    const getEmbeds = embeds(false)
    // The instance builds the previews of a posted message; the chip only takes them off.
    const previews = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const key = keyOf(initial)
          const v = s.view
          const server = v?.kind === 'channel' ? v.server : null
          const { text, to } = initial ? state(true)() : get()
          return [
            !to.timer &&
              !to.threadEnds &&
              s.me !== null &&
              !s.guest &&
              s.settings.asset_previews &&
              !textOnlyDestination(s, key) &&
              (server === null || channelCan(s, server, channelOf(s)).embed),
            linksOf(text),
            drafts.get(key),
          ] as const
        },
        ([allowed, links, held]): PreviewsState =>
          !allowed || links === ''
            ? NO_PREVIEWS
            : { chip: held?.links === links && held.off ? 'add' : 'remove', busy: false }
      )
    const getPreviews = previews(false)
    const onKey = (run: (key: string) => void) => {
      const { key } = get()
      if (key !== null) run(key)
    }
    const post = (keep?: number | null, relay?: RelayChoice) => {
      const s = store.getState()
      const { key, text } = get()
      if (key === null || threadOff() !== null || hostedPostRefusal(s, key, account.time.now()))
        return
      const sent = outgoing(s.linkPrefs, text)
      const cards = getEmbeds().can ? [...held.get(key)] : []
      const plain = getPreviews().chip === 'add'
      const go = (encrypted: boolean) => {
        const now = store.getState()
        if (list === 'thread') now.sendThreadMessage(sent, keep, relay, cards, plain)
        else if (encrypted) now.sendMessage(sent, keep, relay, [], true, true)
        else now.sendMessage(sent, keep, relay, cards, plain)
        now.setDraft(key, '')
        held.set(key, [])
        drafts.set(key, undefined)
      }
      const v = s.view
      const dm = list !== 'thread' && v?.kind === 'dm' ? s.dms.find(d => d.id === v.dmId) : null
      if (!dm) return go(false)
      const out = dmDelivery(s, dm, s.pending[key]?.mode === 'p2p')
      if ('hold' in out)
        return s.e2eeHold({
          dm: dm.id,
          peer: dm.other.username,
          reason: out.hold,
          plain: () => go(false),
          encrypted: () => go(true),
        })
      if (out.send === 'plain') return go(false)
      if (s.e2ee.modes.told || dmLockOf(s, dm.id).ever) return go(true)
      s.e2eeIntro({ dm: dm.id, send: () => go(true) })
    }
    const later = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const key = keyOf(initial)
          return [
            s.scheduled.items,
            messageLimit(s, limitsOf(s.instance).message_chars),
            s.settings.scheduled_messages ||
              !!(s.scheduled.counts?.waiting || s.scheduled.counts?.failed),
            key,
            hostedSchedule(s, key).stop,
          ] as const
        },
        ([items, max, fetched, key, stop]): LaterState => ({
          side: 'hosted',
          stop,
          items: Object.values(items),
          ops: {
            side: 'hosted',
            max,
            edit: (k, body) => store.getState().editScheduled(k, body),
            removeReply: k => store.getState().removeScheduledReply(k),
            reschedule: (k, at) => store.getState().rescheduleScheduled(k, at),
            sendNow: k => store.getState().sendScheduledNow(k),
            resume: k => store.getState().resumeScheduled(k),
            remove: k => store.getState().deleteScheduled(k),
          },
          fetched,
          notice: key === null ? null : (`scheduled:${key}` as const),
        })
      )
    const getLater = later(false)
    const scheduled = sendLater({
      account,
      state: get,
      gate: getGate,
      later: getLater,
      files: getFiles,
      embeds: getEmbeds,
      oversize: never,
      reply: key => {
        const reply = store.getState().replying[key]
        return reply ? { id: String(reply.message.id), mention: reply.mention } : null
      },
      report: error => store.getState().showToast(error),
      write: async ({ key, at, cards, current }) => {
        const links = (t: string) => outgoing(store.getState().linkPrefs, t)
        const error = await store.getState().scheduleDraft(key, at, links, cards, current)
        if (error === null && cards.length && held.get(key) === cards) held.set(key, [])
        return error
      },
    })
    const forwardTo = (initial: boolean) =>
      built(
        () => {
          const s = initial ? store.getInitialState() : store.getState()
          const key = keyOf(initial)
          return [
            key,
            key === null ? null : instanceServer(s, key),
            textOnlyDestination(s, key),
            draftSwitches(s, key).part('forwarding') !== null,
          ] as const
        },
        ([key, server, textOnly, on]): ForwardTo | null =>
          key === null || !on ? null : { key, destination: { kind: 'instance', server }, textOnly }
      )
    const typers = (initial: boolean) =>
      keptTypers(() => {
        const s = initial ? store.getInitialState() : store.getState()
        const key = keyOf(initial)
        const server = s.view?.kind === 'channel' ? s.view.server : null
        const names: string[] = []
        const pictures: ShownPerson[] = []
        if (!key || !s.typingOn || !s.typing[key] || draftSwitches(s, key).part('typing') === null)
          return { names, pictures, ask: [], server }
        const visible = server === null || (rulesLoaded() && viewMembersHidden(s, true) === null)
        const ask = eachShownTyper(s, server, s.typing[key], s.blocked, (who, name, look) => {
          names.push(name)
          if (visible) pictures.push(shownUser(userRefFor(s, who), look))
        })
        return { names, pictures, ask: visible ? ask : [], server }
      })
    return {
      typers: {
        get: typers(false),
        initial: typers(true),
        subscribe: changed => store.subscribe(changed),
      },
      files: {
        get: getFiles,
        initial: files(true),
        subscribe: changed => store.subscribe(changed),
      },
      embeds: {
        get: getEmbeds,
        initial: embeds(true),
        subscribe: both(changed => store.subscribe(changed), held.subscribe),
      },
      setEmbeds: cards => onKey(key => held.set(key, cards)),
      previews: {
        get: getPreviews,
        initial: previews(true),
        subscribe: both(changed => store.subscribe(changed), drafts.subscribe),
      },
      togglePreview: () =>
        onKey(key => {
          const { chip } = getPreviews()
          if (chip === null) return
          drafts.set(key, {
            links: linksOf(get().text),
            cards: [],
            off: chip === 'remove',
            busy: false,
          })
        }),
      attach: added => {
        const file = added[0]
        if (file) onKey(key => store.getState().uploadFile(key, file))
      },
      paste: pasted => {
        const image = pasted.find(f => f.type.startsWith('image/'))
        if (pasted.length && getFiles().disabledReason) {
          store.getState().showToast(getFiles().disabledReason!)
          return true
        }
        if (!image || getFiles().add === null) return false
        onKey(key => store.getState().uploadFile(key, namePasted(image)))
        return true
      },
      detach: () => onKey(key => store.getState().uploadFile(key, null)),
      describe: (_, alt) => onKey(key => store.getState().setUploadAlt(key, alt)),
      toggleSpoiler: () => onKey(key => store.getState().toggleSpoiler(key)),
      toggleMode: () => onKey(key => store.getState().toggleUploadMode(key)),
      thumbOf: async () => null,
      forwardTo: {
        get: forwardTo(false),
        initial: forwardTo(true),
        subscribe: changed => store.subscribe(changed),
      },
      forwarded: () => {},
      forward: async (showSource, signal, exportFiles) => {
        if (threadOff() !== null) return false
        const { key } = get()
        if (key === null) return false
        return !!(await store
          .getState()
          .sendForward(key, showSource ?? undefined, { exportFiles, signal }))
      },
      state: { get, initial: state(true), subscribe: changed => store.subscribe(changed) },
      gate: {
        get: getGate,
        initial: gate(true),
        subscribe: changed => store.subscribe(changed),
      },
      openNext: () => {},
      forget: () => {},
      unblock: () => {
        const s = store.getState()
        const other = dmOf(s)?.other
        if (other) void s.unblockUser(other.username, other.display_name)
      },
      join: async password => {
        const { first } = getGate()
        if (first?.kind === 'join') await store.getState().joinServer(first.server, password)
      },
      sendAsGuest: async content => {
        const s = store.getState()
        const { key } = get()
        const v = s.view
        const root = list === 'thread' && s.panel?.kind === 'thread' ? s.panel.root : null
        const channel =
          list === 'thread' ? root?.channel_id : v?.kind === 'channel' ? v.channelId : null
        if (getGate().first?.kind !== 'guestWrite' || key === null || v?.kind !== 'channel') return
        if (channel === null || channel === undefined) return
        await postGuestMessage(
          account,
          v.server,
          channel,
          content,
          s.replying[key]?.message.id,
          root?.id
        )
        store.getState().cancelReply(key)
      },
      send: askKeep => {
        if (threadOff() !== null || getFiles().stuck) return
        const s = store.getState()
        const { key, text, max, replying, slowUntil } = get()
        const pending = getFiles().held.length && key !== null ? s.pending[key] : undefined
        const cards = getEmbeds()
        const carded = cards.can && cards.held.length > 0
        if (key === null || (!text.trim() && !pending && !carded)) return
        if (charCount(text) > max || altError(pending?.alt ?? '')) return
        const sed = sedInDraft(text, !!pending, carded)
        if (sed) {
          void s.sedEdit(key, sed).then(
            account.lifetime.inSession(ok => {
              const now = store.getState()
              if (ok && now.drafts[key] === text) now.setDraft(key, '')
            })
          )
          return
        }
        const clip = activeForward(s.forwardClip)
        const forwarding = clip !== null && clipAllowed(s, clip, account)
        if (
          list === 'main' &&
          !pending &&
          !carded &&
          !replying &&
          !forwarding &&
          s.view?.kind === 'channel' &&
          previewFor(account).dispatchPreviewText(text)
        ) {
          s.setDraft(key, '')
          return
        }
        if (slowUntil > account.time.now()) return
        const go = () => (pending?.mode === 'p2p' ? askKeep() : post())
        // A P2P server invite code posted here can be read by the instance.
        if (hasInviteCode(text))
          return s.askConfirm({
            title: 'Post Invite Code',
            body: INVITE_POST_TEXT,
            confirm: 'Post',
            action: account.lifetime.inSession(go),
          })
        go()
      },
      sendKept: (seconds, relay) => post(seconds, relay),
      later: {
        get: getLater,
        initial: later(true),
        subscribe: changed => store.subscribe(changed),
      },
      fetchLater: () => {
        const { key } = get()
        if (key !== null) void store.getState().loadScheduled(key)
      },
      ...scheduled,
      getText: () => get().text,
      setText: text => {
        const { key } = get()
        if (key !== null) store.getState().setDraft(key, text)
      },
      oversize: never,
      typing: (key, active) => store.getState().noteTyping(key, active),
      editLast: () => {
        const { key } = get()
        const s = store.getState()
        const server = s.view?.kind === 'channel' ? s.view.server : null
        if (server !== null && !channelCan(s, server, channelOf(s)).send) return false
        return key !== null && s.editLast(key)
      },
      cancelReply: () => {
        const { key } = get()
        if (key !== null) store.getState().cancelReply(key)
      },
      toggleReplyMention: () => {
        const { key } = get()
        if (key !== null) store.getState().toggleReplyMention(key)
      },
    }
  })
}

const sendingForwards = new WeakSet<ForwardClip>()
const peerHeld = new WeakMap<object, HeldEmbeds>()
const peerPreviews = new WeakMap<object, HeldPreviews>()
// Sends at once, or after asking when the message matches a rule of the P2P server; a check
// that can't run sends without asking.
const warnFirst = async (
  host: GuardHost,
  room: string,
  draft: GuardDraft,
  send: () => void,
  account: AccountSession
) => {
  const check = await roomGuards(host, room).catch(() => null)
  if (!check?.(draft)) return send()
  account.store.getState().askConfirm({
    title: MATCHES_TITLE,
    body: MATCHES,
    confirm: SEND_ANYWAY,
    action: account.lifetime.inSession(() => send()),
  })
}

// How long a send waits for the previews it builds by itself.
const PREVIEW_WAIT_MS = 4000

const peer = (place: P2pRoom | P2pDm): Composer =>
  perList(list => {
    const { app, room } = place
    const { useP2p, p2pDm } = app
    const library = gifLibraryOf(place.account, app)
    let held = peerHeld.get(app)
    if (!held) {
      held = heldEmbeds()
      peerHeld.set(app, held)
    }
    const cardsHeld = held
    let drafts = peerPreviews.get(app)
    if (!drafts) {
      drafts = draftPreviews()
      peerPreviews.set(app, drafts)
    }
    const previewsHeld = drafts
    // The timer this P2P DM's next messages disappear after; none in rooms and threads.
    const timerOf = () =>
      place.kind === 'p2pDm' && list === 'main'
        ? timerFor(place.account.store.getState().dmTimers, p2pTimerKey(room))
        : 0
    // The rows of the list the composer writes to, where the answered message is looked up.
    const shown = shownOf(
      place.kind === 'p2pRoom' ? P2pRoom.open(app, room, list) : P2pDm.open(app, room, list)
    )
    const keyOf = (initial: boolean) => {
      const s = initial ? useP2p.getInitialState() : useP2p.getState()
      if (list === 'thread') return s.thread?.room === room ? threadKey(s.thread) : null
      return s.chat?.room === room ? chatKey(s.chat) : null
    }
    const toOf = (initial: boolean) =>
      keptTo((): WriteTo => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const hidden = unnamed('Send a P2P message')
        const v = place.kind === 'p2pRoom' ? s.servers[room] : undefined
        const page = list === 'thread' ? s.thread : s.chat
        const ch = page?.room === room ? page.ch : null
        const channel = v?.channels.find(c => c.id === ch)
        const timer = previewTimer(channel, v?.roles, v?.myRoles)
        if (list === 'thread')
          return {
            what: { kind: 'thread' },
            own: false,
            hidden,
            timer,
            threadEnds: v && s.thread?.room === room ? s.thread.head?.expiresAt : null,
          }
        if (place.kind === 'p2pRoom') {
          const name = channel?.name ?? ''
          return {
            timer,
            what: { kind: 'channel', name },
            own: ownsP2pServer(v, s.me),
            hidden,
          }
        }
        const peerIk = s.chat?.room === room ? s.chat.peer : s.rooms[room]?.peer
        const contact = s.contacts.find(c => c.ik === peerIk)
        return {
          what: {
            kind: 'person',
            name: contact ? p2pName(displayName(contact)) : p2pName('Contact', true),
          },
          own: false,
          hidden,
        }
      })
    const scopeOf = (initial: boolean) => {
      const s = initial ? useP2p.getInitialState() : useP2p.getState()
      if (list === 'thread')
        return s.thread?.room === room ? identityScopeKey(app.localId, threadScope(s.thread)) : null
      return s.chat?.room === room
        ? identityScopeKey(app.localId, chatScope(room, s.chat.ch ?? null))
        : null
    }
    const state = (initial: boolean) => {
      const to = toOf(initial)
      return built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const key = keyOf(initial)
          const ch = list === 'thread' ? s.thread?.ch : s.chat?.ch
          const channel =
            key && place.kind === 'p2pRoom'
              ? s.servers[room]?.channels.find(c => c.id === ch)
              : undefined
          return [
            key,
            key === null ? '' : (s.drafts[key] ?? ''),
            key !== null && s.replying?.room === key ? s.replying.id : null,
            key !== null && s.replying?.room === key ? s.replying.mention : false,
            key !== null && s.replying?.room === key ? p2pDm.replyAsked(key, s.replying.id) : null,
            s.me,
            initial && shown.initial ? shown.initial() : shown.get(),
            key !== null && s.composerFocus?.key === key ? s.composerFocus.n : 0,
            // A thread's replies count in its channel's slow mode.
            key !== null && channel?.slow && !channel.exempt
              ? (s.slowUntil[key.split('#')[0]] ?? 0)
              : 0,
            channel?.slow ?? 0,
            !!channel?.slow && channel.exempt,
            to(),
            scopeOf(initial),
            !!key && !!s.me && mayPoll(initial, ch ?? null),
          ] as const
        },
        ([
          key,
          text,
          id,
          pings,
          asked,
          me,
          rows,
          focus,
          slowUntil,
          slowSeconds,
          slowExempt,
          to,
          listKey,
          poll,
        ]): ComposeState => {
          const answered = id === null ? undefined : rows.message(id)
          const mention = answered?.sender === me ? null : pings
          return {
            key,
            text,
            focus,
            slowUntil,
            slowSeconds,
            slowExempt,
            poll: key && poll ? { kind: 'peer', place, key, list } : null,
            to,
            listKey,
            filtered: false,
            peer: true,
            max: P2P_LIMITS.body,
            replying: answered
              ? {
                  to: {
                    kind: 'named',
                    name: personCalled(rows.name(answered.sender), answered.sender),
                  },
                  mention,
                  against: overridden(mention, asked),
                }
              : null,
          }
        }
      )
    }
    const gate = (initial: boolean) =>
      built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const ch = list === 'thread' ? s.thread?.ch : s.chat?.ch
          const v = place.kind === 'p2pRoom' ? s.servers[room] : undefined
          const t = list === 'thread' && s.thread?.room === room ? s.thread : null
          const site = initial
            ? place.account.store.getInitialState()
            : place.account.store.getState()
          const mask = v && ch ? p2pMask(v, ch) : null
          const peerIk = s.chat?.room === room ? s.chat.peer : s.rooms[room]?.peer
          return [
            s.reader || s.elsewhere,
            s.status === 'moved',
            s.movedAt,
            s.movingAt !== null,
            v,
            v && ch ? v.channels.find(c => c.id === ch) : undefined,
            t !== null && !t.loading && !t.head?.replies && !t.messages?.length,
            mask === null || canOf(mask).threads,
            t
              ? offHere(
                  roomSwitches(place.kind === 'p2pDm' ? null : v, site.settings, ch ?? null),
                  place.kind === 'p2pDm' ? 'dm_threads' : 'threads'
                )
              : null,
            place.kind === 'p2pDm' ? s.rooms[room] : undefined,
            place.kind === 'p2pDm' ? s.contacts.find(c => c.ik === peerIk) : undefined,
          ] as const
        },
        ([
          elsewhere,
          moved,
          movedAt,
          moving,
          v,
          channel,
          unstarted,
          threads,
          threadLine,
          conversation,
          contact,
        ]): GateState => {
          const away: Gate | null = elsewhere
            ? { kind: 'elsewhere' }
            : moved
              ? { kind: 'moved', at: movedAt }
              : moving
                ? { kind: 'moving' }
                : null
          if (away) return { ...OPEN, first: away }
          if (place.kind === 'p2pDm') {
            const first: Gate | null = conversation?.full
              ? { kind: 'full', line: fullNote(conversation, app.p2p.limits().dag) }
              : !contact
                ? { kind: 'noContact' }
                : contact.state === 'blocked'
                  ? { kind: 'blocked', name: p2pName(displayName(contact)), unblock: false }
                  : contact.state !== 'mutual'
                    ? { kind: 'notMutual', name: p2pName(displayName(contact)) }
                    : null
            return {
              ...OPEN,
              first,
              then:
                first === null && threadLine !== null
                  ? { kind: 'threadsOff', line: threadLine }
                  : null,
            }
          }
          if (!v) return OPEN
          const line = v.readOnly
            ? v.readOnly
            : v.upgraded
              ? TRANSFERRED_TEXT
              : v.me === 'ban'
                ? 'You are banned from this server.'
                : v.me === 'leave'
                  ? 'You are no longer a member of this server.'
                  : v.me !== 'join'
                    ? (v.joinWait ?? 'Joining. You can write once a member has let you in.')
                    : null
          if (line !== null)
            return {
              ...OPEN,
              first: {
                kind: 'out',
                line,
                waiting: !!v.joinWait && v.me !== 'join',
                next: v.upgraded ? v.next : null,
                forget: v.me !== 'join' && v.me !== 'invite' && v.me !== null,
              },
            }
          return {
            first: null,
            until: v.timedOutUntil ?? null,
            then:
              channel?.send === false
                ? { kind: 'noSend' }
                : v.full
                  ? { kind: 'full', line: 'This server reached its storage limit on this device.' }
                  : threadLine !== null
                    ? { kind: 'threadsOff', line: threadLine }
                    : unstarted && !threads
                      ? { kind: 'noThreads' }
                      : channel?.memberPosts === false
                        ? {
                            kind: 'memberPostsOff',
                            change: viewCan(v, P.ManageChannels)
                              ? () =>
                                  app.p2p.openDialog({
                                    kind: 'channel_features',
                                    room,
                                    ch: channel.id,
                                  })
                              : null,
                          }
                        : null,
          }
        }
      )
    const getGate = gate(false)
    const initialGate = gate(true)
    const mayPoll = (initial: boolean, ch: string | null) => {
      const s = initial ? useP2p.getInitialState() : useP2p.getState()
      const site = initial ? place.account.store.getInitialState() : place.account.store.getState()
      if (!gateOpen((initial ? initialGate : getGate)(), place.account.time.now())) return false
      const view = place.kind === 'p2pRoom' ? s.servers[room] : null
      if (place.kind === 'p2pRoom') {
        const channel = view?.channels.find(c => c.id === ch)
        if (!view || !ch || !channel || channel.gone || view.awaitingAcl) return false
        if (!channel.send) return false
        if (view.rules >= RULES_POLLS) {
          const mask = p2pMask(view, ch)
          if (mask === null || !canOf(mask).polls) return false
        }
      }
      return roomSwitches(view, site.settings, ch).part('polls') !== null
    }
    const get = state(false)
    const threadOff = () => {
      if (list !== 'thread') return null
      const stop = getGate().then
      return stop?.kind === 'threadsOff' ? stop.line : null
    }
    const files = (initial: boolean) =>
      built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const { store } = place.account
          const site = (initial ? store.getInitialState() : store.getState()).settings
          const key = keyOf(initial)
          const ch = (list === 'thread' ? s.thread?.ch : s.chat?.ch) ?? null
          const v = place.kind === 'p2pRoom' ? s.servers[room] : undefined
          const mask = v && ch !== null ? p2pMask(v, ch) : null
          const switches = roomSwitches(place.kind === 'p2pRoom' ? v : null, site, ch)
          const noFiles =
            (v && ch !== null && v.channels.find(c => c.id === ch)?.text_only === true) ||
            !(mask === null || canOf(mask).attach)
          const canAdd =
            !noFiles &&
            (site.asset_uploads || site.p2p_attachments) &&
            switches.part('attachments') !== null
          return [
            key === null ? undefined : s.attaching[key],
            noFiles,
            canAdd,
            canAdd && switches.localGifs ? library() : null,
          ] as const
        },
        ([attaching, noFiles, canAdd, library]): FilesState => ({
          add: canAdd ? 'many' : null,
          library,
          held: attaching?.length
            ? attaching.map(p => ({
                id: String(p.id),
                file: p.file,
                spoiler: p.spoiler,
                alt: p.alt ?? '',
                mode: null,
                status: p.error
                  ? { kind: 'failed', why: p.error }
                  : p.hashed !== null && p.preview !== null
                    ? { kind: 'ready', bytes: p.file.size }
                    : { kind: 'preparing', done: p.progress },
              }))
            : NO_FILES,
          stuck: noFiles && !!attaching?.length,
          peer: true,
        })
      )
    const getFiles = files(false)
    const embeds = (initial: boolean) =>
      built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const key = keyOf(initial)
          const ch = (list === 'thread' ? s.thread?.ch : s.chat?.ch) ?? null
          const v = place.kind === 'p2pRoom' ? s.servers[room] : undefined
          const mask = v && ch !== null ? p2pMask(v, ch) : null
          const { store } = place.account
          const site = (initial ? store.getInitialState() : store.getState()).settings
          const switches = roomSwitches(place.kind === 'p2pRoom' ? v : null, site, ch)
          return [
            cardsHeld.get(key),
            !(v && ch !== null && v.channels.find(c => c.id === ch)?.text_only === true) &&
              (mask === null || canOf(mask).embed),
            switches.part('custom_embeds') !== null,
            site.gifs && switches.part('gifs') !== null,
          ] as const
        },
        ([cards, allowed, custom, gifs]): EmbedsState => ({
          held: cards,
          can: allowed && custom,
          gifs: allowed && gifs,
        })
      )
    const getEmbeds = embeds(false)
    // Previews here are built by the owner's instance, on request: only for an account that is
    // signed in, where the instance builds previews and the message may carry them.
    const previewParts = (initial: boolean) => {
      const s = initial ? useP2p.getInitialState() : useP2p.getState()
      const owner = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
      const ch = (list === 'thread' ? s.thread?.ch : s.chat?.ch) ?? null
      const v = place.kind === 'p2pRoom' ? s.servers[room] : undefined
      const mask = v && ch !== null ? p2pMask(v, ch) : null
      const to = (initial ? state(true)() : get()).to
      const allowed =
        !to.timer &&
        !to.threadEnds &&
        owner.me !== null &&
        !owner.guest &&
        owner.settings.asset_previews &&
        !(v && ch !== null && v.channels.find(c => c.id === ch)?.text_only === true) &&
        (mask === null || canOf(mask).embed)
      return { allowed, mode: owner.previewMode }
    }
    const previews = (initial: boolean) =>
      built(
        () => {
          const { allowed, mode } = previewParts(initial)
          const { text } = initial ? state(true)() : get()
          return [mode, allowed, linksOf(text), previewsHeld.get(keyOf(initial))] as const
        },
        ([mode, allowed, links, held]) => senderChip(mode, allowed, links, held)
      )
    const getPreviews = previews(false)
    const picture = async (image: Blob) => {
      const made = await app.p2pFiles.picture(new File([image], 'preview', { type: image.type }))
      return { thumb: made.thumb, w: made.w, h: made.h_px }
    }
    // Builds the previews of the draft's links and holds them with it.
    const buildFor = async (key: string, links: string) => {
      previewsHeld.set(key, { links, cards: [], off: false, busy: true })
      const cards = await buildPreviews(app.owner, links.split('\n'), picture).catch(() => [])
      if (previewsHeld.get(key)?.links === links && previewsHeld.get(key)?.busy)
        previewsHeld.set(key, { links, cards, off: false, busy: false })
      return cards
    }
    const onFile = (id: string, run: (key: string, id: number) => void) => {
      const { key } = get()
      if (key !== null) run(key, Number(id))
    }
    const forwardTo = (initial: boolean) =>
      built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const key = keyOf(initial)
          const at = list === 'thread' ? s.thread : s.chat
          const ch = at?.ch ?? null
          return [
            key,
            key === null || !at
              ? null
              : identityScopeKey(
                  app.localId,
                  list === 'thread' && s.thread ? threadScope(s.thread) : chatScope(room, ch)
                ),
            ch !== null && s.servers[room]?.channels.find(c => c.id === ch)?.text_only === true,
            roomSwitches(
              ch ? s.servers[room] : null,
              (initial ? place.account.store.getInitialState() : place.account.store.getState())
                .settings,
              ch
            ).part('forwarding') !== null,
          ] as const
        },
        ([key, scope, textOnly, on]): ForwardTo | null =>
          key === null || scope === null || !on
            ? null
            : { key: scope, destination: p2pDestination(key), textOnly }
      )
    const currentDestination = forwardTo(false)
    const deviceOps: ScheduledOps = {
      side: 'device',
      max: P2P_LIMITS.body,
      edit: (k, body) => app.p2pScheduled.edit(k, body),
      removeReply: k => app.p2pScheduled.removeReply(k),
      reschedule: (k, at) => app.p2pScheduled.reschedule(k, at),
      sendNow: k => app.p2pScheduled.sendNow(k),
      resume: () => app.p2pScheduled.resume(),
      remove: k => app.p2pScheduled.remove(k),
    }
    const later = (initial: boolean) =>
      built(
        () => {
          const s = initial ? useP2p.getInitialState() : useP2p.getState()
          const site = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
          return [
            s.scheduled,
            app.p2pScheduled.here() &&
              (place.kind === 'p2pDm' ||
                roomSwitches(s.servers[room], site.settings).part('scheduled_messages') !== null),
          ] as const
        },
        ([items, enabled]): LaterState => ({
          side: 'device',
          stop: enabled ? null : BLOCKED.off,
          items,
          ops: deviceOps,
          fetched: false,
          notice: null,
        })
      )
    const getLater = later(false)
    const scheduled = sendLater({
      account: place.account,
      state: get,
      gate: getGate,
      later: getLater,
      files: getFiles,
      embeds: getEmbeds,
      oversize: bodyTooLong,
      reply: key => {
        const reply = useP2p.getState().replying
        return reply?.room === key ? { id: reply.id, mention: reply.mention } : null
      },
      report: error => app.p2pHost.toast(error),
      write: async ({ key, at, text, reply, cards, current }) => {
        const body = outgoing(place.account.store.getState().linkPrefs, text)
        const files = useP2p.getState().attaching[key]
        const att = await app.p2pFiles.stage(key, body)
        if (att === null || (files?.length && !att.length)) return BLOCKED.files
        if (!current() || !app.isCurrent() || useP2p.getState().attaching[key] !== files)
          return BLOCKED.changed
        const error = await app.p2pScheduled.add(key, {
          body,
          reply: reply?.id,
          quiet: reply?.mention === false,
          at,
          draft: text,
          att,
          ...(cards.length ? { emb: [...cards] } : {}),
        })
        if (!error && app.isCurrent()) {
          if (cards.length && cardsHeld.get(key) === cards) cardsHeld.set(key, [])
          if (att.length && useP2p.getState().attaching[key] === files) app.p2pFiles.clear(key)
        }
        return error
      },
    })
    // When each key last said it is typing; the place wants to hear it again only so often.
    const said = new Map<string, number>()
    const typers = (initial: boolean) =>
      keptTypers(() => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const key = keyOf(initial)
        const site = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
        const view = place.kind === 'p2pRoom' ? s.servers[room] : null
        const ch = (list === 'thread' ? s.thread?.ch : s.chat?.ch) ?? null
        const empty = { names: [], pictures: [], ask: [], server: null }
        if (!key || !site.typingOn || roomSwitches(view, site.settings, ch).part('typing') === null)
          return empty
        if (place.kind === 'p2pRoom') {
          const keys = s.serverTyping[key]
          if (!keys?.length) return empty
          const blocked = new Set(s.contacts.filter(c => c.state === 'blocked').map(c => c.ik))
          const visible = keys.filter(ik => !blocked.has(ik))
          const pictures =
            view?.memberList &&
            s.me &&
            rulesLoaded() &&
            p2pMembersHidden(view, s.me, ch, site.settings.member_lists !== false) === null
          return {
            ...empty,
            names: visible.map(ik => app.memberName(room, ik)),
            pictures: pictures ? visible.map(ik => looksAt(place).person(ik)) : [],
          }
        }
        const peerIk = s.chat?.room === room ? s.chat.peer : s.rooms[room]?.peer
        const contact = s.contacts.find(c => c.ik === peerIk)
        if (!peerIk || contact?.state === 'blocked' || !s.typing[key]?.includes(peerIk))
          return empty
        const name = contact ? displayName(contact) : 'Contact'
        return { ...empty, names: [name], pictures: [shownUser(app.p2pUser(peerIk, name), null)] }
      })
    return {
      typers: {
        get: typers(false),
        initial: typers(true),
        subscribe: both(
          changed => useP2p.subscribe(changed),
          changed => app.owner.store.subscribe(changed)
        ),
      },
      files: {
        get: getFiles,
        initial: files(true),
        subscribe: changed => {
          const stops = [useP2p.subscribe(changed), place.account.store.subscribe(changed)]
          return () => stops.forEach(stop => stop())
        },
      },
      embeds: {
        get: getEmbeds,
        initial: embeds(true),
        subscribe: both(both(useP2p.subscribe, place.account.store.subscribe), cardsHeld.subscribe),
      },
      setEmbeds: cards => {
        const { key } = get()
        if (key !== null) cardsHeld.set(key, cards)
      },
      previews: {
        get: getPreviews,
        initial: previews(true),
        subscribe: changed => {
          const stops = [
            useP2p.subscribe(changed),
            app.owner.store.subscribe(changed),
            previewsHeld.subscribe(changed),
          ]
          return () => stops.forEach(stop => stop())
        },
      },
      togglePreview: () => {
        const { key, text } = get()
        const { chip, busy } = getPreviews()
        if (key === null || chip === null || busy) return
        const links = linksOf(text)
        if (chip === 'remove')
          return previewsHeld.set(key, { links, cards: [], off: true, busy: false })
        void buildFor(key, links).then(cards => {
          if (!cards.length) app.p2pHost.toast('No preview for this link')
        })
      },
      attach: added => {
        const { key } = get()
        if (key !== null && added.length) app.p2pFiles.add(key, added)
      },
      paste: pasted => {
        const { key } = get()
        if (key === null || !pasted.length || getFiles().add === null) return false
        app.p2pFiles.add(
          key,
          pasted.map(f => (f.name && f.name !== 'image.png' ? f : namePasted(f)))
        )
        return true
      },
      detach: id => onFile(id, (key, n) => app.p2pFiles.remove(key, n)),
      describe: (id, alt) => onFile(id, (key, n) => app.p2pFiles.setAlt(key, n, alt)),
      toggleSpoiler: id => onFile(id, (key, n) => app.p2pFiles.toggleSpoiler(key, n)),
      toggleMode: () => {},
      thumbOf: async id => {
        const { key } = get()
        const s = useP2p.getState()
        const held = key === null ? undefined : s.attaching[key]?.find(p => String(p.id) === id)
        return held?.preview?.thumb ? app.p2pFiles.thumb(held.preview.thumb) : null
      },
      forwardTo: {
        get: forwardTo(false),
        initial: forwardTo(true),
        subscribe: both(
          changed => useP2p.subscribe(changed),
          changed => place.account.store.subscribe(changed)
        ),
      },
      forwarded: title => app.p2pHost.toast('Forwarded to', title),
      forward: async (showSource, signal) => {
        const { key } = get()
        const { account } = place
        const { store } = account
        const clip = activeForward(store.getState().forwardClip)
        if (key === null || !clip || sendingForwards.has(clip)) return false
        const current = () => {
          const now = store.getState()
          return (
            !signal?.aborted &&
            app.isCurrent() &&
            now.forwardClip === clip &&
            currentDestination() !== null &&
            get().key === key &&
            threadOff() === null &&
            get().slowUntil <= account.time.now() &&
            clipAllowed(now, clip, account)
          )
        }
        if (!current()) return false
        sendingForwards.add(clip)
        try {
          let attachments
          if (clip.has_media && clip.include_attachments !== false) {
            if (getFiles().add === null) {
              app.p2pHost.toast("You can't send files here.")
              return false
            }
            if (clip.p2p) {
              attachments = await peerClipFiles(account, clip)
            } else if (!clip.file_unavailable) {
              const { hostedForwardFile } = await import('../hosted_forward_file')
              const file = await hostedForwardFile(
                account,
                clip,
                current,
                app.p2pFiles.shareRoom,
                signal
              )
              if (file && current()) {
                const att = await app.p2pFiles.keepForwarded(
                  key,
                  file,
                  () => current() && getFiles().add !== null
                )
                if (att) attachments = [att]
              }
            }
            if (!current()) return false
            if (!attachments) {
              app.p2pHost.toast(
                clip.p2p ? 'The original attachment is unavailable.' : FORWARD_FILE_UNAVAILABLE
              )
              return false
            }
            if (getFiles().add === null) {
              app.p2pHost.toast("You can't send files here.")
              return false
            }
          }
          let snapshot
          if (clip.has_poll) {
            let poll
            if (clip.p2p) {
              const row = await peerClipMessage(account, clip)
              poll = row?.poll
                ? pollAtTime(row.poll, Math.floor(account.time.now() / 1000))
                : forwardedPoll(row?.fwd?.poll)
            } else {
              const { hostedForwardPoll } = await import('../hosted_forward_file')
              poll = await hostedForwardPoll(account, clip, current)
            }
            if (!current()) return false
            if (!poll) {
              app.p2pHost.toast('The original poll is unavailable.')
              return false
            }
            snapshot = pollSnapshot(poll)
          }
          const names = clipSourceNames(account, clip)
          const sent = await p2pDm.forward(
            key,
            p2pForward(
              clip,
              fwdSource(clip.source, names, showSource ?? false),
              attachments,
              snapshot
            )
          )
          if (sent && store.getState().forwardClip === clip) store.getState().clearForward()
          return !!sent
        } catch (error) {
          if (current())
            app.p2pHost.toast(error instanceof Error ? error.message : FORWARD_FILE_UNAVAILABLE)
          return false
        } finally {
          sendingForwards.delete(clip)
        }
      },
      state: {
        get,
        initial: state(true),
        subscribe: both(useP2p.subscribe, place.account.store.subscribe),
      },
      gate: {
        get: getGate,
        initial: gate(true),
        subscribe: both(
          changed => useP2p.subscribe(changed),
          changed => place.account.store.subscribe(changed)
        ),
      },
      unblock: () => {},
      openNext: () => {
        const { first } = getGate()
        if (first?.kind === 'out' && first.next !== null) app.p2pServer.open(first.next)
      },
      forget: () => {
        const v = useP2p.getState().servers[room]
        if (v) peerServer.forIdentity(app).confirmForget(v, place.account)
      },
      join: async () => {},
      sendAsGuest: async () => {},
      send: () => {
        if (threadOff() !== null) return
        const { key, text, max, slowUntil } = get()
        const { held: files, stuck } = getFiles()
        const cards = getEmbeds()
        const sent = cards.can ? cards.held : NO_EMBEDS
        if (key === null || stuck || (!text.trim() && !files.length && !sent.length)) return
        if (charCount(text) > max || bodyTooLong(text)) return
        if (
          slowUntil > app.owner.time.now() &&
          !sedInDraft(text, files.length > 0, sent.length > 0)
        )
          return
        const linked = outgoing(place.account.store.getState().linkPrefs, text)
        const links = linksOf(text)
        const held = previewsHeld.get(key)
        const mine = held && held.links === links ? held : undefined
        const { chip } = getPreviews()
        const go = (prev: readonly SenderPreview[]) =>
          void p2pDm.send(key, linked, sent, prev, timerOf()).then(ok => {
            if (!ok || !app.isCurrent()) return
            if (useP2p.getState().drafts[key] === text) {
              p2pDm.setDraft(key, '')
              previewsHeld.set(key, undefined)
            }
            if (cardsHeld.get(key) === sent) cardsHeld.set(key, [])
          })
        // "Always" builds the previews of a draft that has none yet, and never holds a send up
        // for long.
        const proceed = () => {
          if (chip !== 'remove') go([])
          else if (mine && !mine.busy) go(mine.cards)
          else
            void Promise.race([
              buildFor(key, links),
              new Promise<SenderPreview[]>(done =>
                app.owner.time.after(PREVIEW_WAIT_MS, () => done([]))
              ),
            ]).then(go)
        }
        if (said.delete(key)) p2pDm.typing(key, false)
        const host = place.kind === 'p2pRoom' ? app.p2pServer.onboardingHost() : null
        const st = useP2p.getState()
        const ch = list === 'thread' ? (st.thread?.ch ?? null) : (st.chat?.ch ?? null)
        if (!host || !ch || !st.me) return proceed()
        const draft: GuardDraft = {
          ch,
          sender: st.me,
          body: linked,
          mentions: [],
          attachments: files.length,
          reply: st.replying?.room === key,
          thread: list === 'thread',
          guest: false,
          at: Math.floor(app.owner.time.now() / 1000),
        }
        void warnFirst(host, room, draft, proceed, place.account)
      },
      sendKept: () => {},
      later: {
        get: getLater,
        initial: later(true),
        subscribe: both(useP2p.subscribe, app.owner.store.subscribe),
      },
      fetchLater: () => {},
      ...scheduled,
      getText: () => get().text,
      setText: text => {
        const { key } = get()
        if (key !== null) p2pDm.setDraft(key, text)
      },
      oversize: bodyTooLong,
      typing: (key, active) => {
        if (!active) {
          if (said.delete(key)) p2pDm.typing(key, false)
          return
        }
        const now = app.owner.time.now()
        const last = said.get(key)
        if (last !== undefined && now - last < p2pDm.typingEvery(key)) return
        said.set(key, now)
        p2pDm.typing(key, true)
      },
      editLast: () => {
        const { key } = get()
        return key !== null && p2pDm.editLast(key)
      },
      cancelReply: () => p2pDm.cancelReply(),
      toggleReplyMention: () => p2pDm.toggleReplyMention(),
    }
  })

// The composers of a place: one for the conversation on screen, one for its open thread.
export const composer = defineFeature<Composer>('composer', {
  hostedServer: place => hosted(place.account),
  p2pRoom: peer,
  hostedDm: place => hosted(place.account),
  p2pDm: peer,
})

const own = new WeakMap<AccountSession, Composer>()

// The account's own composers, for one shown with no place around it.
export const accountComposer = (account: AccountSession): Composer => {
  let known = own.get(account)
  if (!known) {
    known = hosted(account)
    own.set(account, known)
  }
  return known
}
