import type { LogPolicy } from '../command_log/policy'
import type { FeedbackSpan } from '../api/gen'
import type { HostedServer, P2pRoom } from '../place/place'
import type { HookRow } from '../place/webhooks'
import type { OutRow } from '../place/outgoing_webhooks'
import type { Label } from '../names'
import type { P2pApp } from '../p2p/app/runtime'
import type { AccountSession } from '../client/session'
import type { LucideIcon } from 'lucide-react'
import type { FileMenu } from '../file_card'
import type { PictureSubject } from '../original_picture'
import type { ComposerDraft, ScheduledRow } from '../scheduled'
import type { InboxEntry } from '../inbox'
import type { Folder } from '../nav_layout'
import type { Contact } from '../p2p/contacts'
import type { P2pMessage } from '../p2p/dm'
import type { Pins } from '../place/pins'
import type { RowFlags } from '../place/rows'
import type { Threads } from '../place/threads'
import type {
  CategoryView,
  ChannelView,
  MemberView,
  RoleView,
  SeparatorView,
  ServerView,
} from '../p2p/server/types'
import type { PaletteGroup } from '../palette'
import type { RChatState } from '../store_types'
import type { Category, Channel, DmSummary, Message, Role, Separator, UserRef } from '../types'

export type Scope =
  | 'global'
  | 'app'
  | 'server'
  | 'channel'
  | 'message'
  | 'member'
  | 'dm'
  | 'voice'
  | 'p2p'
  | 'report'
  | 'admin'

export type Via = 'menu' | 'palette' | 'key' | 'bar' | 'button'

export type Args = Record<string, string>

// `admin`: a row of the site administration page's list of accounts.
export type MemberWhere =
  'list' | 'author' | 'friend' | 'request' | 'interacted' | 'dm' | 'profile' | 'palette' | 'admin'

// What a P2P message list knows beside its rows' flags: where replies and edits go, the contact
// a forward skips, and a sender's own profile name.
export interface ChatFacts {
  place?: { room: string; ch: string | null }
  draftKey: string
  forwardSkip: string | null
  ownName(ik: string): string
}

export type Target =
  | { kind: 'none' }
  | { kind: 'message'; message: Message; list: string }
  // A reply visible to its recipient. Its menu expires with this rendering of the reply.
  | { kind: 'private_reply'; text: string; dismiss(): void; lifetime: AbortSignal }
  | {
      kind: 'mail_rows'
      noun: 'letter' | 'notification'
      commands: import('./mail_rows').MailCommands
      lifetime: AbortSignal
    }
  | { kind: 'widget_message'; canReply(): boolean; reply(): void }
  // `author`: the picked row's or the bar's anchor's; `more`: the bar's More menu, without what
  // the bar shows.
  | { kind: 'selection'; list: string; author?: UserRef | null; more?: boolean }
  | { kind: 'member'; user: UserRef; server: string | null; where: MemberWhere }
  | { kind: 'server'; server: string; folder: string | null; at: number }
  // `p2p`: a folder of the P2P servers' rail.
  | { kind: 'folder'; folder: Folder; p2p?: boolean }
  | { kind: 'channel'; server: string; channel: Channel }
  | { kind: 'category'; server: string; category: Category }
  // A decorative separator of a server's channel list.
  | { kind: 'separator'; server: string; separator: Separator }
  // A row of a server's role list: `order` every role id, the highest first, as of the order's
  // `version`; `movable` the ones the viewer may move. `after` runs once a change is saved.
  | {
      kind: 'role'
      server: string
      role: Role
      order: number[]
      // Every role id in display order, the one shown highest first; `follows` while it is the
      // role order.
      display: number[]
      follows: boolean
      movable: number[]
      version: number
      after?(): void
    }
  | { kind: 'dm'; dm: DmSummary; where: 'sidebar' | 'home' | 'header' }
  // The rail's home button and the instance badge.
  | { kind: 'home' }
  | { kind: 'rail_account'; origin: string; username: string | null }
  // A published P2P server this profile reads from outside.
  | { kind: 'visited_room'; id: string; name: string }
  | { kind: 'fed_host'; host: string; kid?: string }
  // The device's check (the status chip) or the account's proof of work (its settings row).
  | { kind: 'trust'; where: 'chip' | 'account' }
  | { kind: 'network' }
  // The DM list's sort and filter button.
  | { kind: 'dm_list'; peer?: true }
  // A link preview under a message; `banner`: it shows an image.
  | { kind: 'embed'; message: Message; ord: number; banner: boolean; download?: () => void }
  // A file card, hosted or P2P: `now` reads the card as it is, null once it is gone.
  | { kind: 'file'; now(): FileMenu | null }
  | { kind: 'picture'; subject: PictureSubject; lifetime?: AbortSignal }
  // The composer's Send button: `now` reads the draft as it is when a row runs.
  | { kind: 'composer'; now(): ComposerDraft | null }
  // A row of a scheduled messages list, as it is when a row runs.
  | { kind: 'scheduled'; now(): ScheduledRow | null }
  // A timestamp in a message's text: `ts` in milliseconds, `token` as written.
  | { kind: 'timestamp'; ts: number; token: string }
  // A rich embed (card) of a message, hosted or P2P: its link, and taking it off the message
  // where the viewer may (null otherwise).
  | { kind: 'rich_embed'; url: string | null; remove: (() => void) | null }
  // A link in a message or embed; `own`: in one's own message.
  | {
      kind: 'link'
      href: string
      label: string | null
      own: boolean
      openPlace?: (() => unknown) | null
    }
  // An inbox row, with its panel's open and mark-read.
  | {
      kind: 'inbox'
      entry: InboxEntry
      open(): void
      read(): void
      organize?: {
        starred: boolean
        archived: boolean
        spam: boolean
        star(): void
        file(): void
        archive(): void
        quarantine(): void
        trash?(): void
        from?(): void
        rule?(): void
      }
    }
  // A row of a Threads list: open the thread, or jump to its root in the conversation.
  | {
      kind: 'thread'
      place?: import('../message_links').PlaceTarget | null
      open(): void
      jump(): void
    }
  // A Home card: `read`, what marking it read would mark now.
  | {
      kind: 'card'
      key: string
      open(): void
      read: string[]
      markRead(): void
      forget?(): void
    }
  // The call buttons' chevron: how a call or video call with the DM's other person connects.
  | { kind: 'call'; dm: DmSummary; video: boolean }
  // A P2P contact; `me`: this account's P2P key, which names the DM's room.
  | { kind: 'p2p_contact'; c: Contact; me: string | null }
  // A P2P server's rail tile or header: `folder` and `at` place the tile on the P2P rail.
  | { kind: 'p2p_server'; v: ServerView; folder: string | null; at: number }
  | { kind: 'p2p_channel'; v: ServerView; ch: ChannelView }
  | { kind: 'p2p_member'; v: ServerView; m: MemberView }
  // A guest in the voice of a P2P server, by its voice name: moderators' menu on its row and tile.
  | { kind: 'p2p_voice_guest'; v: ServerView; name: string }
  | { kind: 'p2p_role'; v: ServerView; r: RoleView }
  | { kind: 'p2p_category'; v: ServerView; cat: CategoryView }
  | { kind: 'p2p_separator'; v: ServerView; sep: SeparatorView }
  // A row of a server's or a P2P server's webhook list.
  | { kind: 'webhook'; place: HostedServer | P2pRoom; row: HookRow }
  // A row of its outgoing webhook list.
  | { kind: 'out_webhook'; place: HostedServer | P2pRoom; row: OutRow }
  // A device of this account, from an encryption alarm or the device list.
  | { kind: 'e2ee_device'; id: string; label: string | null; pending: boolean; revoked?: boolean }
  // Another account's encryption device, as its verify dialog lists it.
  | {
      kind: 'e2ee_peer_device'
      username: string
      id: string
      label: string | null
      blocked: boolean
    }
  // A P2P message as its list shows it (`m`), and a line that says a message was pinned.
  // `row`: what the message's row may do.
  | { kind: 'p2p_message'; p: P2pMessage; m: Message; row: RowFlags; chat: ChatFacts }
  | { kind: 'p2p_pin_line'; p: P2pMessage; m: Message }
  // The chevron of a P2P contact's call or video call button.
  | { kind: 'p2p_call'; peer: string; video: boolean }
  // An account badge: `stale` when the instance couldn't be asked about it.
  | { kind: 'p2p_badge'; ik: string; sub: string | null; stale: boolean }
  // The rail's P2P tile.
  | { kind: 'p2p_home' }
  // A channel's or DM's header, for what its More button folds away when it is narrow. `list`:
  // the header's conversation, none in a voice channel; `search`: the header has search; `pins`
  // and `threads`: those of the place the header belongs to, when it has them.
  | {
      kind: 'header'
      list: string | null
      search: boolean
      pins?: Pins | null
      threads?: Threads | null
    }
  // A guest in the voice of `server`, by its connection's name: staff's menu on the guest's tile
  // and sidebar row.
  | { kind: 'voice_guest'; server: string; name: string }
  // A linked sign-in in the account settings, with its unlink prompt; `allowed`: another way to
  // sign in stays.
  | { kind: 'sign_in'; name: string; allowed: boolean; unlink(): void }
  | { kind: 'linked_device'; now(): boolean; remove(): void }
  | {
      kind: 'personal_token'
      now(): boolean
      select(action: 'edit' | 'rotate' | 'revoke' | 'all'): void
    }
  | {
      kind: 'application_grant'
      encrypted: boolean
      now(): boolean
      select(action: import('../identity/grants').GrantAction): void
    }
  | { kind: 'remembered_device'; now(): boolean; forget(): void; forgetAll(): void }
  | { kind: 'account_session'; now(): boolean; signOut(): void; signOutOthers?: () => void }

export interface ActionCtx {
  signal?: AbortSignal
  acct: AccountSession
  identity?: P2pApp | null
  mark: object
  s: RChatState
  via: Via
  target: Target
  // The target's place, else the open one.
  server: string | null
  channel: Channel | null
  dm: DmSummary | null
  // The message list: the target message's, channel's or DM's, else the open thread, channel or
  // DM.
  list: string | null
  message: Message | null
  // The target member, a message target's author unless a webhook, a DM target's other person,
  // else the open profile card's.
  member: UserRef | null
  // The row a `longPress` menu opened on (right-click, long-press, the menu key) or the palette
  // option Alt+Enter acted on; none for button menus. Internal: it may be detached by click time
  // and never goes into a serialized or plugin context.
  element?: Element
}

export interface ArgChoice {
  value: string
  label: Label
  subtitle?: string
  icon?: LucideIcon
  // A #rrggbb dot before the label.
  swatch?: string
  checked?: boolean
  radio?: boolean
  disabled?: boolean
  danger?: boolean
  name?: boolean
  wrap?: boolean
}

export type ArgStep =
  | {
      kind: 'choice'
      log?: LogPolicy
      optional?: boolean
      name: string
      prompt: string
      choices(ctx: ActionCtx, q: string): ArgChoice[]
    }
  | {
      kind: 'text'
      // A typed username or number is a structured server argument, even when
      // the palette has to ask for it in a text field.
      valueKind?: 'user' | 'number'
      log?: LogPolicy
      name: string
      prompt: string
      check?(text: string, ctx: ActionCtx): string | null
    }
  | {
      kind: 'confirm'
      log?: LogPolicy
      title: string
      body(ctx: ActionCtx, args: Args): string
      confirm: string
    }

// One row of an action that lists several (a person, a relay): id `<action id>_<key>`. `args`
// fill the action's steps.
export interface Expansion {
  key: string
  label: Label
  subtitle?: string
  name?: boolean
  subtitleName?: boolean
  icon?: LucideIcon
  danger?: boolean
  checked?: boolean
  radio?: boolean
  wrap?: boolean
  args?: Args
}

export interface Feedback {
  kind: 'ok' | 'info' | 'error'
  text: string
  name?: string
  detail?: string
  onlyYou?: boolean
  open?: { label: string; run: () => void }
  undo?: () => void | Promise<void>
  cancel?: () => void
  spans?: FeedbackSpan[]
}

export interface Action<A extends Args = Args> {
  id: string
  title: string
  keywords?: string[]
  icon?: LucideIcon
  scope: Scope
  available(ctx: ActionCtx): boolean
  // A visible action that cannot run for this account. The same check is
  // repeated with current state on invocation from menus, keys or the palette.
  unavailable?(ctx: ActionCtx): string | null
  run(ctx: ActionCtx, args: A): void | Feedback | Promise<void | Feedback>
  // Keep only the command name and outcome in the local log.
  secret?: boolean
  // Runtime server commands use the same entry as their palette run.
  command?: { server: string; peer?: P2pApp }
  args?: ArgStep[]
  danger?: boolean
  // The menus, palette contexts and row lists it joins; none: the palette and keys only.
  targets?: readonly Target['kind'][]
  // Only its owning exact-phrase handler can invoke it. Never a discoverable command.
  egg?: true
  // Text for this context; `title` stays the static, searchable name.
  label?(ctx: ActionCtx): Label
  subtitle?(ctx: ActionCtx): string | undefined
  // The icon for this context; `icon` stays the static one.
  iconFor?(ctx: ActionCtx): LucideIcon
  // Whether this context's row is shown as danger; `danger` stays the static flag.
  dangerFor?(ctx: ActionCtx): boolean
  wrap?: boolean
  // The label is a name (blurred in streamer mode).
  name?: boolean
  // Menu position, default 500; ties keep registration order.
  order?: number
  // The position in this context's menu; `order` stays the static one.
  orderFor?(ctx: ActionCtx): number
  group?: PaletteGroup
  disabled?(ctx: ActionCtx): boolean
  checked?(ctx: ActionCtx): boolean
  radio?: boolean
  // false: in its targets' palette context and row lists, not in their context menus.
  menu?: boolean
  // What a menu row does instead of asking the steps.
  menuRun?(ctx: ActionCtx): void
  keepOpen?: boolean
  slash?: string
  parse?(text: string): string | null
  // Rows in place of the action's own, in the palette and in the menus it joins.
  expand?(ctx: ActionCtx): Expansion[]
}
