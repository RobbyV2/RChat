import { callBlock, encryptionBlock } from '../policy'
import {
  Ban,
  BadgeCheck,
  CircleCheck,
  Download,
  Eraser,
  Hash,
  KeyRound,
  Lock,
  LockKeyhole,
  MessageSquareText,
  Pencil,
  Phone,
  PhoneCall,
  PhoneOff,
  RefreshCw,
  Repeat,
  Search,
  ShieldCheck,
  ShieldX,
  Smartphone,
  TextSearch,
  Upload,
} from 'lucide-react'
import { backupOffered, dmLockOf, dmSendOf } from '../slices/e2ee'
import { e2eeSupported } from '../sfu/e2ee'
import { applicationOf } from '../e2ee/devices'
import { sealedDm } from '../e2ee/search'
import { notAName } from '../names'
import type { RChatState } from '../store_types'
import type { Action, ActionCtx } from './types'

const approvedHere = (s: RChatState) => s.e2ee.device?.state === 'active'

const deviceOf = (ctx: ActionCtx) =>
  ctx.target.kind === 'e2ee_device' && !ctx.target.revoked ? ctx.target : null

const otherOf = (ctx: ActionCtx) => {
  const d = deviceOf(ctx)
  return d && d.id !== ctx.s.e2ee.device?.id ? d : null
}

// Another account to verify: a member, a DM's other person, never oneself.
const peerOf = (ctx: ActionCtx) => {
  const t = ctx.target
  const u = t.kind === 'member' ? t.user : t.kind === 'dm' && !t.dm.is_self ? t.dm.other : null
  const s = ctx.s
  if (!u || u.username === s.me?.username || s.guest || s.settings.e2ee !== true) return null
  return s.e2ee.device ? u : null
}

const peerDeviceOf = (ctx: ActionCtx) =>
  ctx.target.kind === 'e2ee_peer_device' ? ctx.target : null

// The hosted DM of the menu or the open view, with someone else.
const dmOf = (ctx: ActionCtx) => {
  const dm = ctx.dm ?? (ctx.target.kind === 'dm' ? ctx.target.dm : null)
  return dm && !dm.is_self && ctx.s.settings.e2ee === true && ctx.s.e2ee.device ? dm : null
}

// An own plain DM message that could go again encrypted.
const resendable = (ctx: ActionCtx) => {
  const m = ctx.message
  const s = ctx.s
  if (!m || m.e2ee || m.dm_id === null || m.kind !== 'user' || m.media || m.forward) return null
  if (m.author.username !== s.me?.username || !m.content.trim()) return null
  if (s.view?.kind !== 'dm' || s.view.dmId !== m.dm_id) return null
  const dm = s.dms.find(d => d.id === m.dm_id)
  const how = dm && !dm.is_self ? dmSendOf(s, dm, true) : null
  return dm && how && 'send' in how && how.send === 'encrypted' ? { m, dm } : null
}

const pendingOthers = (s: RChatState) =>
  s.e2ee.own.some(d => d.state === 'pending' && d.id !== s.e2ee.device?.id)

export const e2eeActions: Action[] = [
  {
    id: 'e2ee_devices',
    title: 'Encryption devices',
    keywords: ['encryption', 'devices', 'keys', 'approve', 'revoke'],
    icon: Smartphone,
    scope: 'global',
    available: ({ s }) => s.me !== null && !s.guest && s.settings.e2ee === true,
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'settings', section: 'sessions' }),
  },
  {
    id: 'e2ee_approve_device',
    secret: true,
    title: 'Approve a device',
    keywords: ['encryption', 'scan', 'qr', 'code'],
    icon: ShieldCheck,
    scope: 'global',
    targets: ['e2ee_device'],
    order: 100,
    available: ctx => {
      if (!approvedHere(ctx.s)) return false
      return ctx.target.kind === 'e2ee_device' ? !!otherOf(ctx)?.pending : pendingOthers(ctx.s)
    },
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'scan' }),
  },
  {
    id: 'e2ee_rename_device',
    title: 'Rename device',
    icon: Pencil,
    scope: 'global',
    targets: ['e2ee_device'],
    order: 105,
    available: ctx => {
      const d = deviceOf(ctx)
      return !!d && !ctx.s.e2ee.own.some(row => row.id === d.id && applicationOf(row))
    },
    run: ctx => {
      const d = deviceOf(ctx)
      if (d) ctx.acct.store.getState().e2eeDialog({ kind: 'rename', id: d.id, label: d.label })
    },
  },
  {
    id: 'e2ee_revoke_device',
    title: 'Revoke device',
    icon: ShieldX,
    scope: 'global',
    targets: ['e2ee_device'],
    danger: true,
    order: 110,
    available: ctx => approvedHere(ctx.s) && otherOf(ctx) !== null,
    run: ctx => {
      const d = otherOf(ctx)
      if (d) ctx.acct.store.getState().e2eeDialog({ kind: 'revoke', id: d.id, label: d.label })
    },
  },
  {
    id: 'e2ee_backup_keys',
    secret: true,
    title: 'Back up encryption keys',
    keywords: ['encryption', 'backup', 'phrase', 'history'],
    icon: KeyRound,
    scope: 'global',
    available: ({ s }) =>
      backupOffered(s) ||
      (approvedHere(s) && s.e2ee.holdsKey && s.e2ee.backup.phrase === true && !s.e2ee.backup.live),
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'backup' }),
  },
  {
    id: 'e2ee_phrase_approve',
    secret: true,
    title: 'Approve this device with backup phrase',
    keywords: ['encryption', 'device', 'approve', 'phrase'],
    icon: KeyRound,
    scope: 'global',
    available: ({ s }) => s.e2ee.device?.state === 'pending',
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'phrase_approve' }),
  },
  {
    id: 'e2ee_export_keys',
    secret: true,
    title: 'Export encryption keys',
    keywords: ['encryption', 'keys', 'file', 'save', 'history'],
    icon: Download,
    scope: 'global',
    available: ({ s }) => approvedHere(s),
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'export_keys' }),
  },
  {
    id: 'e2ee_import_keys',
    secret: true,
    title: 'Import encryption keys',
    keywords: ['encryption', 'keys', 'file', 'open', 'history'],
    icon: Upload,
    scope: 'global',
    available: ({ s }) => approvedHere(s),
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'import_keys' }),
  },
  {
    id: 'e2ee_forget_keys',
    secret: true,
    title: 'Forget keys older than...',
    keywords: ['encryption', 'keys', 'old', 'history'],
    icon: Eraser,
    scope: 'global',
    slash: 'forgetkeys',
    available: ({ s }) => approvedHere(s),
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'forget_keys' }),
  },
  {
    id: 'e2ee_new_key',
    secret: true,
    title: 'Make a new encryption key',
    keywords: ['encryption', 'key', 'rotate', 'identity'],
    icon: KeyRound,
    scope: 'global',
    available: ({ s }) => s.e2ee.device !== null,
    run: ({ acct }) => acct.store.getState().e2eeDialog({ kind: 'new_key' }),
  },
  {
    id: 'e2ee_approved_only',
    title: 'Only approved devices can read',
    keywords: ['encryption', 'devices', 'approve'],
    icon: ShieldCheck,
    scope: 'global',
    slash: 'approvedonly',
    available: ({ s }) => approvedHere(s) && s.e2ee.holdsKey,
    checked: ({ s }) => s.e2ee.approvedOnly,
    run: ({ acct, s }) =>
      void acct.store
        .getState()
        .e2eeApprovedOnly(!s.e2ee.approvedOnly)
        .catch(e => acct.store.getState().setError(e instanceof Error ? e.message : String(e))),
  },
  {
    id: 'e2ee_rotate_now',
    secret: true,
    title: 'Rotate keys now',
    keywords: ['encryption', 'keys', 'renew'],
    icon: RefreshCw,
    scope: 'dm',
    targets: ['dm'],
    available: ({ s, dm }) => {
      const gid = dm ? s.e2ee.dms[dm.id] : undefined
      return !!gid && s.e2ee.groups[gid]?.state === 'live'
    },
    run: ({ acct, dm }) => {
      if (dm)
        void acct.store
          .getState()
          .e2eeRotateNow(dm.id)
          .catch(() => {})
    },
  },
  {
    id: 'e2ee_verify_person',
    secret: true,
    title: 'Verify',
    keywords: ['encryption', 'verify', 'emoji', 'trust'],
    icon: BadgeCheck,
    scope: 'member',
    targets: ['member', 'dm'],
    order: 470,
    available: ctx => peerOf(ctx) !== null,
    run: ctx => {
      const u = peerOf(ctx)
      if (u) ctx.acct.store.getState().e2eeDialog({ kind: 'verify', user: u, tab: 'emoji' })
    },
  },
  {
    id: 'e2ee_safety_number',
    secret: true,
    title: 'Safety number',
    keywords: ['encryption', 'verify', 'fingerprint', 'trust'],
    icon: Hash,
    scope: 'member',
    targets: ['member', 'dm'],
    order: 471,
    available: ctx => peerOf(ctx) !== null,
    run: ctx => {
      const u = peerOf(ctx)
      if (u) ctx.acct.store.getState().e2eeDialog({ kind: 'verify', user: u, tab: 'number' })
    },
  },
  {
    id: 'e2ee_verified_only',
    title: 'Send only to verified devices',
    keywords: ['encryption', 'verify', 'devices'],
    icon: CircleCheck,
    scope: 'global',
    slash: 'verifiedonly',
    available: ({ s }) => s.e2ee.device !== null && s.settings.e2ee === true,
    checked: ({ s }) => s.e2ee.prefs.verifiedOnly,
    run: ({ acct, s }) => acct.store.getState().e2eeVerifiedOnly(!s.e2ee.prefs.verifiedOnly),
  },
  {
    id: 'e2ee_block_device',
    title: 'Block device',
    icon: Ban,
    scope: 'global',
    targets: ['e2ee_peer_device'],
    order: 110,
    available: ctx => !!peerDeviceOf(ctx) && !peerDeviceOf(ctx)?.blocked,
    run: ctx => {
      const d = peerDeviceOf(ctx)
      if (d)
        void ctx.acct.store
          .getState()
          .e2eeBlockDevice(d.username, d.id, true)
          .catch(() => {})
    },
  },
  {
    id: 'e2ee_unblock_device',
    title: 'Unblock device',
    icon: ShieldCheck,
    scope: 'global',
    targets: ['e2ee_peer_device'],
    order: 110,
    available: ctx => !!peerDeviceOf(ctx)?.blocked,
    run: ctx => {
      const d = peerDeviceOf(ctx)
      if (d)
        void ctx.acct.store
          .getState()
          .e2eeBlockDevice(d.username, d.id, false)
          .catch(() => {})
    },
  },
  {
    id: 'e2ee_dm_encrypt_next',
    unavailable: ({ s }) => encryptionBlock(s),
    title: 'Encrypt messages',
    keywords: ['encryption', 'lock', 'encrypted'],
    icon: Lock,
    scope: 'dm',
    targets: ['dm'],
    order: 460,
    available: ctx => dmOf(ctx) !== null,
    checked: ctx => {
      const dm = dmOf(ctx)
      return !!dm && dmLockOf(ctx.s, dm.id).encrypt
    },
    run: ctx => {
      const dm = dmOf(ctx)
      if (dm) ctx.acct.store.getState().e2eeDmLock(dm.id, !dmLockOf(ctx.s, dm.id).encrypt)
    },
  },
  {
    id: 'e2ee_call_encrypted',
    unavailable: ({ s }) => callBlock(s),
    title: 'Encrypted call',
    keywords: ['encryption', 'call', 'voice', 'encrypted'],
    icon: PhoneCall,
    scope: 'dm',
    targets: ['dm'],
    order: 465,
    available: ctx => {
      const dm = dmOf(ctx)
      return !!dm && ctx.s.call === null && ctx.s.e2eeCallChoice(dm.id) !== null && e2eeSupported()
    },
    run: ctx => {
      const dm = dmOf(ctx)
      if (dm) void ctx.acct.store.getState().startCall(dm.id, false, 'encrypted')
    },
  },
  {
    id: 'e2ee_call_plain',
    unavailable: ({ s }) => callBlock(s),
    title: 'Plain call',
    keywords: ['call', 'voice', 'unencrypted', 'plain'],
    icon: Phone,
    scope: 'dm',
    targets: ['dm'],
    order: 466,
    available: ctx => {
      const dm = dmOf(ctx)
      return (
        !!dm &&
        ctx.s.call === null &&
        ctx.s.e2eeCallChoice(dm.id) !== null &&
        !ctx.s.e2ee.prefs.requireEncryptedCalls
      )
    },
    run: ctx => {
      const dm = dmOf(ctx)
      if (dm) void ctx.acct.store.getState().startCall(dm.id, false, 'plain')
    },
  },
  {
    id: 'e2ee_call_refresh_keys',
    secret: true,
    title: 'Refresh call keys',
    keywords: ['encryption', 'call', 'keys', 'rekey'],
    icon: RefreshCw,
    scope: 'dm',
    targets: ['dm'],
    order: 467,
    available: ctx => {
      const dm = dmOf(ctx)
      const call = ctx.s.e2ee.call
      return !!dm && call?.dm === dm.id && call.mode === 'e2ee' && call.ring === null
    },
    run: ctx => void ctx.acct.store.getState().e2eeCallRekey(),
  },
  {
    id: 'e2ee_call_switch_mode',
    title: 'Switch call mode',
    keywords: ['encryption', 'call', 'plain', 'encrypted', 'unencrypted'],
    icon: Repeat,
    scope: 'dm',
    targets: ['dm'],
    order: 468,
    label: ({ s }) =>
      notAName(
        s.e2ee.call?.switchTo === 'plain' ? 'Switch call to plain' : 'Switch call to encrypted'
      ),
    available: ctx => {
      const dm = dmOf(ctx)
      const call = ctx.s.e2ee.call
      return !!dm && call?.dm === dm.id && call.ring === null && call.switchTo !== null
    },
    run: ctx => void ctx.acct.store.getState().e2eeCallSwitch(),
  },
  {
    id: 'e2ee_search_dm',
    title: 'Search this DM',
    keywords: ['search', 'find', 'encrypted'],
    icon: Search,
    scope: 'dm',
    targets: ['dm'],
    order: 469,
    available: ctx => {
      const dm = ctx.dm ?? (ctx.target.kind === 'dm' ? ctx.target.dm : null)
      const v = ctx.s.view
      return !!dm && v?.kind === 'dm' && v.dmId === dm.id && sealedDm(ctx.s, dm.id)
    },
    run: ({ acct }) => acct.store.getState().openSearch(),
  },
  {
    id: 'e2ee_require_encrypted_calls',
    title: 'Require encrypted calls',
    keywords: ['encryption', 'call', 'dm', 'plain'],
    icon: PhoneOff,
    scope: 'global',
    slash: 'encryptedcalls',
    available: ({ s }) => s.e2ee.device !== null && s.settings.e2ee === true,
    checked: ({ s }) => s.e2ee.prefs.requireEncryptedCalls,
    run: ({ acct, s }) =>
      acct.store.getState().e2eeRequireEncryptedCalls(!s.e2ee.prefs.requireEncryptedCalls),
  },
  {
    id: 'e2ee_local_search',
    title: 'Search encrypted messages',
    keywords: ['encryption', 'search', 'index', 'local', 'device'],
    icon: TextSearch,
    scope: 'global',
    slash: 'encryptedsearch',
    available: ({ s }) => s.e2ee.device !== null && s.settings.e2ee === true,
    checked: ({ s }) => s.e2ee.prefs.search,
    run: ({ acct, s }) => acct.store.getState().e2eeLocalSearch(!s.e2ee.prefs.search),
  },
  {
    id: 'e2ee_notify_text',
    title: 'Show message text in notifications',
    keywords: ['encryption', 'notifications', 'preview', 'text'],
    icon: MessageSquareText,
    scope: 'global',
    slash: 'notifytext',
    available: ({ s }) => s.e2ee.device !== null && s.settings.e2ee === true,
    checked: ({ s }) => s.e2ee.prefs.notifyText,
    run: ({ acct, s }) => acct.store.getState().e2eeNotifyText(!s.e2ee.prefs.notifyText),
  },
  {
    id: 'e2ee_dm_default',
    unavailable: ({ s }) => encryptionBlock(s),
    title: 'Encrypt new messages by default',
    keywords: ['encryption', 'dm', 'lock'],
    icon: LockKeyhole,
    scope: 'global',
    available: ({ s }) => s.e2ee.device !== null && s.settings.e2ee === true,
    checked: ({ s }) => s.e2ee.modes.def,
    run: ({ acct, s }) => acct.store.getState().e2eeDmDefault(!s.e2ee.modes.def),
  },
  {
    id: 'e2ee_resend_encrypted',
    title: 'Delete and send encrypted',
    keywords: ['encryption', 'encrypt'],
    icon: Lock,
    danger: true,
    scope: 'message',
    targets: ['message'],
    order: 505,
    available: ctx => resendable(ctx) !== null,
    run: ctx => {
      const r = resendable(ctx)
      if (!r) return
      const st = ctx.acct.store.getState()
      st.sendMessage(r.m.content, null, undefined, [], true, true)
      void st.deleteMessage(r.m.id).catch(() => {})
    },
  },
]
