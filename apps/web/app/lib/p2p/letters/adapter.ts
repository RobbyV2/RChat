import { replyDraft, type ReplyMode } from '../../letters/compose'
import type { ForwardSelection } from '../../letters/forward'
import { selectedSources } from './forward'
import {
  allAddresses,
  badgeOf,
  splitRecipients,
  submitAccount,
  submitForward,
  type Carrier,
  submitPeer,
} from '../../letters/mixed'
import { stageEarlier, uploadPeers } from '../../letters/mixed_files'
import type { MixedBridge } from '../../letters/mixed_auth'
import type { LetterRule } from '../../letters/rules'
import {
  emptyMailbox,
  type ConversationView,
  type LetterDraft,
  type LetterNode,
} from '../../letters/types'
import { conversationView } from '../../letters/view'
import type { Attachment } from '../content'
import type { P2pStore } from '../db'
import type { P2pNode } from '../node'
import { realClock, type Clock } from '../session'
import { fileGate, prepare, type LetterFiles } from './files'
import { fits, type Delivery } from './frames'
import {
  address,
  blind,
  checkText,
  MAX_DEPTH,
  authorAddress,
  isAccount,
  peerIdOf,
  signMessage,
} from './objects'
import { carryTo, PeerOutbox } from './outbox'
import {
  change,
  expireCarriers,
  queueCarrier,
  heldPath,
  isContact,
  land,
  LIFETIME,
  peerRules,
  ruleKey,
  storedMessage,
  threads,
  withheld,
  type Change,
  type DeliveryJob,
  type PeerThread,
} from './store'

export interface PeerView {
  conversation: ConversationView
  thread: PeerThread
  files: Map<string, Attachment[]>
  deliveries: DeliveryJob[]
}

interface Options {
  node: P2pNode
  store: P2pStore
  clock?: Clock
  current?: () => boolean
  files?: LetterFiles
  perMinute: number
  mixed?: MixedBridge
}

// Lives with the identity's node in the writer tab, even while the inbox is
// closed. The UI gets only its own copies and delivery states.
export class PeerLetters {
  private readonly node: P2pNode
  private readonly store: P2pStore
  private readonly outbox: PeerOutbox
  private readonly clock: Clock
  private stopped = false
  private version = 0
  private listeners = new Set<() => void>()

  constructor(private options: Options) {
    const { node, store, files } = options
    this.node = node
    this.store = store
    this.clock = options.clock ?? realClock
    if (files)
      files.dms.letterFiles = fileGate(
        store.db,
        node,
        () => this.now(),
        () => (this.current(node.ik) ? this.accountAuthor : undefined)
      )
    this.outbox = new PeerOutbox(
      node,
      store,
      {
        current: () => this.current(node.ik),
        changed: this.changed,
        receive: (d, valid) => this.receive(d, valid),
      },
      this.clock,
      options.perMinute,
      options.mixed
    )
    void this.expire().catch(() => {})
  }

  private current(owner: string) {
    return (
      !this.stopped &&
      !this.store.closed &&
      this.node.ik === owner &&
      (this.options.current?.() ?? true)
    )
  }

  private assertCurrent(owner: string) {
    if (!this.current(owner)) throw new Error('This P2P identity changed. Reopen Letters.')
  }

  private now() {
    return Math.floor(this.clock.now() / 1000)
  }
  subscribe = (fn: () => void) => {
    this.listeners.add(fn)
    return () => {
      this.listeners.delete(fn)
    }
  }
  revision = () => this.version
  private changed = () => {
    ++this.version
    for (const fn of this.listeners) fn()
  }

  stop() {
    this.stopped = true
    this.outbox.stop()
    if (this.options.files) this.options.files.dms.letterFiles = null
    this.listeners.clear()
  }

  async rules(owner: string) {
    this.assertCurrent(owner)
    const saved = await this.store.meta(ruleKey(owner))
    this.assertCurrent(owner)
    return peerRules(saved)
  }

  async saveRules(owner: string, rules: LetterRule[]) {
    this.assertCurrent(owner)
    if (peerRules(rules).length !== rules.length) throw new Error('Check your letter rules.')
    await this.store.setMeta(ruleKey(owner), rules)
  }

  async unread() {
    const owner = this.node.ik
    const rows = await threads(this.store.db, owner)
    return this.current(owner)
      ? rows.filter(t => t.folder === 'inbox' && !t.muted && t.unread > 0).length
      : 0
  }

  get accountAuthor() {
    return this.options.mixed?.author
  }

  // Local sender-only status. A carrier does not gain a recipient box.
  async carried(owner: string, cid: string) {
    this.assertCurrent(owner)
    const author = this.accountAuthor
    if (!author) return []
    const rows = await this.store.db.getAllFromIndex('letters_outbox', 'thread', [owner, cid])
    this.assertCurrent(owner)
    return rows
      .filter(j => j.carrier === author && !j.pass)
      .map(j => ({
        id: j.id,
        author,
        peer: address(j.peer),
        via: j.via,
        status:
          j.status === 'waiting' && j.created + LIFETIME <= this.now()
            ? ('expired' as const)
            : j.status,
      }))
  }

  async carryForward(
    draft: LetterDraft,
    selection: ForwardSelection,
    owner: string,
    author: string
  ) {
    return this.carry(draft, undefined, owner, author, [], selection)
  }

  // The caller never obtains a node or badge token. Only a verified, exact
  // instance response can become an original account-delivery job.
  async carry(
    draft: LetterDraft,
    rootSalt: string | undefined,
    owner: string,
    author: string,
    attachments: File[] = [],
    selection?: ForwardSelection
  ) {
    this.assertCurrent(owner)
    const bridge = this.options.mixed
    if (!bridge || bridge.author !== author || this.node.moved || (await this.node.sendingPaused()))
      throw new Error('Open this account’s P2P identity before sending.')
    const binding = this.node.binding
    const current = () => this.current(owner) && binding === this.node.binding
    const staged = new Set<string>()
    try {
      const carrier: Carrier = {
        node: this.node,
        current,
        enqueue: async (path, dest) => {
          await stageEarlier(bridge, this.options.files, path, current, staged)
          await queueCarrier(this.store, owner, path, dest, this.now(), current)
          this.changed()
          this.outbox.kick(dest)
        },
      }
      if (selection) {
        if (attachments.length || rootSalt !== undefined)
          throw new Error('A forward can only include files from its selected messages.')
        return await submitForward(bridge, draft, selection, this.now(), carrier)
      }
      const files = await prepare(attachments, this.options.files, current, staged)
      this.assertCurrent(owner)
      return await submitAccount(bridge, draft, rootSalt, this.now(), carrier, files, () =>
        uploadPeers(bridge, this.options.files, files, current)
      )
    } catch (error) {
      if (staged.size) await this.options.files?.dms.blobs.release([...staged]).catch(() => {})
      throw error
    }
  }

  async send(
    draft: LetterDraft,
    attachments: File[] = [],
    owner = this.node.ik,
    selection?: ForwardSelection
  ) {
    this.assertCurrent(owner)
    if (draft.sealed) throw new Error('This identity does not support sealed letter objects.')
    if (this.node.moved || (await this.node.sendingPaused()))
      throw new Error('Sending is paused for this identity.')
    const { dest, accounts } = splitRecipients(draft, this.node, this.options.mixed)
    const mixed = allAddresses(accounts).length ? this.options.mixed : undefined
    if (selection && (draft.parent || draft.cid || attachments.length))
      throw new Error('A forward starts a new letter and includes only files from the selection.')
    checkText(draft.subject, draft.body, attachments.length + (selection?.quotes.length ?? 0))
    const path = draft.parent ? await heldPath(this.store.db, owner, draft.parent) : []
    if (draft.cid && draft.cid !== path[0]?.id)
      throw new Error('This reply belongs to another letter.')
    if (path.length >= MAX_DEPTH)
      throw new Error('Start a new letter to continue this conversation.')
    const current = () => this.current(owner)
    const staged = new Set<string>()
    let message
    let accepted = false
    try {
      const forward =
        selection &&
        (await selectedSources(
          this.store.db,
          owner,
          this.node,
          selection,
          this.options.mixed,
          this.options.files,
          current,
          !!mixed
        ))
      const files = await prepare(attachments, this.options.files, current, staged)
      this.assertCurrent(owner)
      const now = this.now()
      const token = mixed ? await badgeOf(this.node, mixed, now) : undefined
      this.assertCurrent(owner)
      await forward?.recheck()
      message = signMessage(this.node, draft, dest, path, files, now, accounts, token, forward)
      path.push(message)
      if (!fits(path)) throw new Error('This branch is too large. Start a new letter.')
      if (mixed) {
        // A recipient on another instance can only fetch an earlier forward's
        // files from the reply's delivering host, never the original writer.
        const outgoing =
          path.length > 1 && path[0].snapshots?.length
            ? [...message.files, ...path[0].files]
            : message.files
        await submitPeer(mixed, path, accounts, async () => {
          const tokens = await uploadPeers(mixed, this.options.files, outgoing, current)
          await forward?.recheck()
          this.assertCurrent(owner)
          if (token !== this.node.binding) throw new Error('The carrier badge changed.')
          return tokens
        })
        accepted = true
        this.assertCurrent(owner)
      }
      if (
        !(await land(this.store, {
          owner,
          path,
          source: null,
          via: 'author',
          destinations: dest,
          accountBcc: accounts.bcc,
          now,
          current,
        }))
      )
        throw new Error('This letter can no longer be sent.')
    } catch (error) {
      if (staged.size) await this.options.files?.dms.blobs.release([...staged]).catch(() => {})
      if (accepted)
        throw new Error(
          'The instance accepted this letter, but this device could not save it or queue peer copies.',
          { cause: error }
        )
      throw error
    }
    this.changed()
    this.outbox.kick(dest)
    return { cid: message.cid, id: message.id }
  }

  private async receive(d: Delivery, current: () => boolean) {
    const owner = this.node.ik
    const destinations = carryTo(this.node, d)
    const stored = await land(this.store, { ...d, owner, destinations, now: this.now(), current })
    if (!this.current(owner)) return
    this.changed()
    if (!stored) return
    if (destinations.length) this.outbox.kick(destinations)
    const files = this.options.files
    if (files?.enabled()) {
      for (const m of d.path)
        for (const f of m.files)
          if (f.size <= files.autoMax() && files.autoMax() > 0) files.dms.autoFetch(d.source, f)
    }
  }

  async update(cid: string, what: Exclude<Change, 'purge'>) {
    const owner = this.node.ik
    this.assertCurrent(owner)
    const row = await change(this.store.db, owner, cid, what, this.now())
    this.assertCurrent(owner)
    if (what === 'accept' && row?.request) this.outbox.request(row.request.source, row.request.id)
    this.changed()
  }

  private async expire() {
    const owner = this.node.ik
    const now = this.now()
    const released = await expireCarriers(this.store.db, owner, now)
    if (released.length && this.current(owner))
      await this.options.files?.dms.blobs.release(released)
    for (const row of await threads(this.store.db, owner)) {
      if (!this.current(owner)) return
      if ((row.request || row.trashed !== undefined) && (row.trashed ?? row.at) <= now - LIFETIME)
        await change(this.store.db, owner, row.cid, 'purge', now, async hashes => {
          await this.options.files?.dms.blobs.release(hashes)
        })
      else if (
        row.request &&
        [row.request.author, row.request.source].some(ik => withheld(this.node.contact(ik)))
      )
        await change(this.store.db, owner, row.cid, 'ignore', now)
    }
  }

  async list() {
    const owner = this.node.ik
    this.assertCurrent(owner)
    const db = this.store.db
    await this.expire()
    const rows = (await threads(db, owner))
      .filter(t => t.count > 0)
      .sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || b.at - a.at)
    const list = await Promise.all(
      rows.map(async t => {
        const row = await db.get('letters_objects', [owner, t.latest])
        const m = storedMessage(row)
        const preview = row && !row.unreadable && 'subject' in row.wire ? row.wire : null
        const author = m?.from ?? preview?.author ?? ''
        const blocked = withheld(this.node.contact(author))
        return {
          ...t,
          author,
          subject: blocked
            ? 'Blocked sender'
            : (m?.core.subject ?? preview?.subject ?? 'Letter unavailable'),
          snippet: blocked ? '' : (m?.core.body ?? preview?.body ?? '').slice(0, 150),
        }
      })
    )
    this.assertCurrent(owner)
    return list
  }

  async get(cid: string): Promise<PeerView> {
    const owner = this.node.ik
    this.assertCurrent(owner)
    const tx = this.store.db.transaction([
      'letters_box',
      'letters_threads',
      'letters_objects',
      'letters_outbox',
    ])
    const thread = await tx.objectStore('letters_threads').get([owner, cid])
    if (!thread?.count) throw new Error('This letter is unavailable.')
    const holdings = await tx.objectStore('letters_box').index('thread').getAll([owner, cid])
    const jobs = await tx.objectStore('letters_outbox').index('thread').getAll([owner, cid])
    const deliveries = jobs.filter(j => !j.pass && !j.carrier)
    for (const j of deliveries)
      if (j.status === 'waiting' && j.created + LIFETIME <= this.now()) j.status = 'expired'
    const data = emptyMailbox()
    const actor = address(owner)
    data.threads.set(actor, new Map([[cid, { ...thread, left: false }]]))
    data.holdings.set(
      actor,
      new Map(
        holdings.map(h => [
          h.id,
          {
            ...h,
            hidden: false,
            request: !!thread.request,
            sharedBy: h.source && address(h.source),
          },
        ])
      )
    )
    const root = storedMessage(await tx.objectStore('letters_objects').get([owner, cid]))
    const names = new Map<string, string>()
    if (root)
      for (const ik of [
        owner,
        ...this.node
          .contactList()
          .filter(isContact)
          .map(c => c.ik),
      ])
        names.set(blind(root.core.salt, ik), address(ik))
    const resolve = (b: string) => (isAccount(b) ? b : (names.get(b) ?? 'blind:' + b))
    const files = new Map<string, Attachment[]>()
    for (const h of holdings) {
      const row = await tx.objectStore('letters_objects').get([owner, h.id])
      if (!row || row.unreadable) throw new Error('A message could not be opened on this device.')
      if ('subject' in row.wire) {
        const { author, subject, body } = row.wire
        data.messages.set(h.id, {
          id: h.id,
          cid,
          parent: null,
          author: authorAddress(author),
          subject,
          body,
          at: h.at,
          to: [],
          cc: [],
        })
        continue
      }
      const m = storedMessage(row)
      if (!m) throw new Error('A message could not be opened on this device.')
      const c = m.core
      data.messages.set(h.id, {
        id: h.id,
        cid,
        parent: c.parent || null,
        author: c.author,
        to: m.to.map(resolve),
        cc: m.cc.map(resolve),
        subject: c.subject,
        body: c.body,
        at: Math.min(h.at + 300, Number(c.ts)),
      })
      if (m.files.length) files.set(h.id, m.files)
      if (m.from === owner)
        data.bcc.set(h.id, [
          ...deliveries.filter(j => j.id === h.id && j.via === 'bcc').map(j => address(j.peer)),
          ...('encoded' in row.wire ? (row.wire.bcc ?? []) : []),
        ])
    }
    await tx.done
    this.assertCurrent(owner)
    const conversation = conversationView(data, actor, cid)!
    if (!thread.request) {
      for (const node of conversation.nodes) {
        if (node.hidden || node.request || node.removed) continue
        if (node.id === cid && root?.quotes) {
          node.snapshots = root.quotes
        } else {
          const attached = files.get(node.id)
          if (attached?.length)
            node.mixedFiles = attached.map(f => ({
              name: f.name,
              root: f.h,
              size: f.size,
            }))
        }
      }
    }
    // Equal-second replies still follow their ancestors on the timeline.
    conversation.nodes.sort((a, b) => a.at - b.at || a.depth - b.depth)
    return { thread, conversation, files, deliveries }
  }

  reply(cid: string, parent: LetterNode, mode: ReplyMode = 'all') {
    const actor = address(this.node.ik)
    const draft = replyDraft(
      {
        actor,
        parent: { ...parent, cid },
        holding: parent,
        threadLeft: false,
        reachable: addr =>
          isAccount(addr) ? !!this.options.mixed : isContact(this.node.contact(peerIdOf(addr))),
        actorBcc: parent.bcc ?? [],
      },
      mode
    )
    // Even a private reply can be edited to add contacts in the composer.
    if (mode === 'reply' && parent.via === 'bcc') draft.warnings.push('bcc')
    if (mode === 'reply' && parent.via === 'chain') draft.warnings.push('not_recipient')
    return draft
  }
}
