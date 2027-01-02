'use client'

import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import {
  Archive,
  ArchiveRestore,
  ArrowLeft,
  CalendarClock,
  Copy,
  FilePenLine,
  Forward,
  Inbox,
  LockKeyhole,
  Mail,
  MailOpen,
  MailQuestion,
  Pin,
  RefreshCw,
  Reply,
  ReplyAll,
  Search,
  Send,
  SlidersHorizontal,
  SquarePen,
  Trash2,
  Volume2,
  VolumeX,
  X,
} from 'lucide-react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { useAccount } from '../../lib/client/react'
import { copyText } from '../../lib/clipboard'
import { p2pName, personCalled } from '../../lib/names'
import { displayName } from '../../lib/p2p/contacts'
import { deviceQueue } from '../../lib/letters/device_queue'
import type { PeerLetters, PeerView } from '../../lib/p2p/letters/adapter'
import { authorAddress, isAccount, peerIdOf } from '../../lib/p2p/letters/objects'
import { withheld as isWithheld, type Change } from '../../lib/p2p/letters/store'
import { canReplyAll, type ReplyDraft, type ReplyMode } from '../../lib/letters/compose'
import { canForward, selectForward, type ForwardSelection } from '../../lib/letters/forward'
import { nextLetter } from '../../lib/letters/mail_folders'
import { canOpenLetters } from '../../lib/letters/navigation'
import type { LetterNode } from '../../lib/letters/types'
import { Badge, Button, Chip, IconButton, ListRow, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { dragScope } from '../drag'
import { LetterTimeline } from '../letters/letter_timeline'
import { ForwardedMessages } from '../letters/forward'
import { LetterRulesEditor } from '../letters/letter_rules'
import { ThreadActions, type ThreadTools } from '../letters/thread_actions'
import { Loaded, Refreshed, useAction, useRefreshWhen, useRequest, useSource } from '../loaded'
import { Name } from '../name'
import { MessageTime } from '../timestamp'
import { FieldError, Masked, useEscape } from '../ui'
import { AttachmentList } from './p2p_files'
import { DeviceLetters } from '../letters/scheduled_letters'
import { PeerComposer, peerDrafts, type PeerDraft } from './p2p_letter_composer'

const folders = {
  inbox: ['Inbox', Inbox, 'New letters from your contacts will appear here.'],
  sent: ['Sent', Send, 'Open a sent letter to check delivery to each contact.'],
  drafts: ['Drafts', FilePenLine, 'Start a letter and close the editor to keep it in this tab.'],
  scheduled: ['Scheduled', CalendarClock, 'Choose Send later in a new letter or reply.'],
  requests: [
    'Requests',
    MailQuestion,
    'Letters from people outside your contacts appear here for review.',
  ],
  archive: ['Archive', Archive, 'Letters you archive stay available here.'],
  trash: ['Trash', Trash2, 'Letters moved to Trash stay here for 30 days.'],
} as const
type Folder = keyof typeof folders
type ThreadRow = Awaited<ReturnType<PeerLetters['list']>>[number]
type Filing = Exclude<Change, 'accept' | 'ignore' | 'purge'>
type FilterBy = 'all' | 'unread' | 'pinned'
type Editor = {
  id: string
  initial: ReplyDraft | null
  snapshot?: ForwardSelection
  mode?: ReplyMode
  saved?: PeerDraft
}

export function peerFolderRows(
  rows: readonly ThreadRow[],
  folder: Folder,
  query: string,
  filter: FilterBy,
  names: ReadonlyMap<string, string>
) {
  const words = query.trim().toLowerCase().split(/\s+/)
  return rows.filter(t => {
    if (folder === 'sent' ? !t.sent || t.folder === 'trash' || t.request : t.folder !== folder)
      return false
    if ((filter === 'unread' && !t.unread) || (filter === 'pinned' && !t.pinned)) return false
    const text = [names.get(t.author), isAccount(t.author) ? t.author : '', t.subject, t.snippet]
      .join(' ')
      .toLowerCase()
    return words.every(word => text.includes(word))
  })
}

// Do not keep copies of quoted messages in a draft. Read the original again
// with the current identity before allowing a reply or forward to resume.
export async function resumePeerDraft(
  letters: PeerLetters,
  saved: PeerDraft,
  blocked: (author: string) => boolean
): Promise<Editor> {
  const { id, draft, mode, forward } = saved
  const cid = forward?.cid ?? draft.cid
  const parent = forward?.parent ?? draft.parent
  const unavailable = () => new Error('This message is no longer available for that draft.')
  if (saved.sending) throw new Error('This letter is already being sent.')
  if (!cid && !parent && !mode && !forward) return { id, saved, initial: null }
  if (!cid || !parent || (!mode && !forward)) throw unavailable()
  const view = await letters.get(cid)
  const { conversation, thread } = view
  if (
    conversation.cid !== cid ||
    conversation.youLeft ||
    thread.request ||
    thread.folder === 'trash'
  )
    throw unavailable()
  const nodes = conversation.nodes.filter(m => !blocked(m.author))
  const node = nodes.find(m => m.id === parent)
  if (!node || node.request || node.hidden || node.removed || node.opened !== undefined)
    throw unavailable()
  if (forward) {
    const snapshot = selectForward(cid, nodes, parent)
    if (!snapshot || draft.parent || draft.cid) throw unavailable()
    return { id, saved, initial: null, snapshot }
  }
  const initial = letters.reply(cid, node, mode)
  if (draft.subject !== initial.subject) throw unavailable()
  return { id, saved, mode, initial }
}
const status = {
  waiting: 'Waiting for',
  sent: 'Sent to',
  expired: 'Couldn’t deliver to',
  unsupported: 'Unsupported by',
}

function PeerName({ addr, author }: { addr: string; author?: string }) {
  const ik = peerIdOf(addr)
  const own = useP2p(s => s.me === ik)
  const name = useP2p(s => s.name)
  const contact = useP2p(s => s.contacts.find(c => c.ik === ik))
  if (isAccount(addr)) return <Name of={personCalled(addr)} />
  if (!ik)
    return author && isAccount(author) ? (
      <Name of={personCalled('a P2P contact of ' + author)} />
    ) : (
      <span>Another P2P contact</span>
    )
  return (
    <Name
      of={p2pName(
        own ? name : contact ? displayName(contact) : 'P2P identity ' + ik.slice(0, 7),
        own
      )}
    />
  )
}

function People({
  label,
  people,
  author,
}: {
  label: string
  people: string[] | null
  author?: string
}) {
  if (!people?.length) return null
  return (
    <span className="text-xs wrap-anywhere text-on-surface-variant">
      {label}{' '}
      {people.map((addr, index) => (
        <span key={addr}>
          {index > 0 && ', '}
          <PeerName addr={addr} author={author} />
        </span>
      ))}
    </span>
  )
}

type Answer = (node: LetterNode, mode: ReplyMode) => void
type ForwardSelected = (selection: ForwardSelection) => void

export function PeerLetterMessage({
  view,
  node,
  parent,
  answer,
  forward,
}: {
  view: PeerView
  node: LetterNode
  parent?: LetterNode
  answer?: Answer
  forward?: ForwardSelected
}) {
  const account = useAccount()
  const contacts = useP2p(s => s.contacts)
  const withheld = (author: string) => isWithheld(contacts.find(c => c.ik === peerIdOf(author)))
  const blocked = withheld(node.author)
  const files = view.files.get(node.id) ?? []
  const [show, setShow] = useState(false)
  if (node.hidden || node.removed || node.opened !== undefined)
    return <span className="text-sm">This message is unavailable.</span>
  if (blocked && !show)
    return (
      <Row gap="xs" wrap>
        <span className="text-sm">Message from a blocked contact</span>
        <Button onClick={() => setShow(true)}>Show</Button>
      </Row>
    )
  return (
    <>
      <Stack gap="2xs">
        <Row gap="xs" justify="between" wrap>
          <Row gap="2xs" place="min-w-0 max-w-full">
            <strong className="min-w-0 text-sm wrap-anywhere">
              <PeerName addr={node.author} />
            </strong>
            <IconButton
              icon={Copy}
              size="xs"
              label={
                isAccount(node.author)
                  ? 'Copy sender’s account address'
                  : 'Copy sender’s P2P address'
              }
              onClick={() => void copyText(node.author, 'Copied', account)}
            />
          </Row>
          <MessageTime ts={node.at} className="text-xs text-on-surface-variant" />
        </Row>
        {parent && <People author={node.author} label="In reply to" people={[parent.author]} />}
        <People author={node.author} label="To" people={node.to} />
        <People author={node.author} label="Cc" people={node.cc} />
        {node.via === 'bcc' ? (
          <span className="text-xs text-primary">Bcc to you</span>
        ) : (
          <People author={node.author} label="Bcc" people={node.bcc} />
        )}
        {node.via === 'chain' && (
          <span className="text-xs text-primary">Shared earlier message</span>
        )}
        <People author={node.author} label="Added" people={node.added} />
        <People author={node.author} label="Removed" people={node.dropped} />
      </Stack>
      <p className="text-sm leading-relaxed wrap-anywhere whitespace-pre-wrap">
        <Masked text={node.body} by={node.author} />
      </p>
      {!node.request &&
        !view.thread.request &&
        (node.snapshots?.length ? (
          <Stack gap="xs">
            <span className="text-xs">
              Forwarded by <PeerName addr={node.author} />
            </span>
            {node.snapshots.some(q => withheld(q.author)) && (
              <span className="text-xs">A copy from a blocked contact is hidden.</span>
            )}
            <ForwardedMessages
              quotes={node.snapshots.filter(q => !withheld(q.author))}
              forwarder={node.author}
              downloads={quote => {
                const start = quote.file_start ?? 0
                const count = quote.files?.length ?? 0
                return count ? (
                  <AttachmentList
                    att={files.slice(start, start + count)}
                    canFetch
                    own={node.via === 'author'}
                  />
                ) : null
              }}
            />
          </Stack>
        ) : (
          <AttachmentList att={files} canFetch own={node.via === 'author'} />
        ))}
      {view.deliveries
        .filter(j => j.id === node.id)
        .map(j => (
          <span key={j.peer} className="text-xs text-on-surface-variant">
            {status[j.status]} <PeerName addr={authorAddress(j.peer)} />
          </span>
        ))}
      {answer &&
        !blocked &&
        !node.request &&
        !view.thread.request &&
        view.thread.folder !== 'trash' && (
          <Row as="footer" gap="xs" role="group" aria-label="Message actions" wrap>
            <Button icon={Reply} onClick={() => answer(node, 'reply')}>
              Reply
            </Button>
            {canReplyAll(node) && (
              <Button icon={ReplyAll} onClick={() => answer(node, 'all')}>
                Reply all
              </Button>
            )}
            {forward && canForward(node) && (
              <Button
                icon={Forward}
                onClick={() => {
                  const selected = selectForward(
                    view.conversation.cid,
                    view.conversation.nodes.filter(m => !withheld(m.author)),
                    node.id
                  )
                  if (selected) forward(selected)
                }}
              >
                Forward
              </Button>
            )}
          </Row>
        )}
    </>
  )
}

function Reader({
  letters,
  revision,
  filing,
  cid,
  back,
  answer,
  forward,
}: {
  letters: PeerLetters
  revision: number
  filing: boolean
  cid: string
  back: () => void
  answer?: Answer
  forward?: ForwardSelected
}) {
  const [load, source] = useSource(() => letters.get(cid), [letters, cid])
  useRefreshWhen(source, revision)
  const { busy: changing, run, error } = useAction()
  const busy = changing || filing
  const contacts = useP2p(s => s.contacts)
  const blocked = (author: string) => isWithheld(contacts.find(c => c.ik === peerIdOf(author)))
  const [finding, find] = useState(false)
  const [query, setQuery] = useState('')
  const backButton = useRef<HTMLButtonElement>(null)
  const input = useRef<HTMLInputElement>(null)
  useEffect(() => {
    backButton.current?.focus({ preventScroll: true })
  }, [cid])
  useEffect(() => {
    if (finding) input.current?.focus()
  }, [finding])
  useEscape(e => {
    e.preventDefault()
    if (finding) find(false)
    else if (!busy) back()
  }, 'panel')
  const move = (op: Exclude<Change, 'purge'>) =>
    void run(async () => {
      await letters.update(cid, op)
      if (['archive', 'restore', 'trash', 'ignore'].includes(op)) back()
    })
  return (
    <Surface
      as="section"
      data-letter-pane="reader"
      aria-label="P2P conversation"
      pad="md"
      gap="md"
      tone="plain"
      radius="none"
      place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
    >
      <Row gap="xs" justify="between" wrap>
        <Button
          ref={backButton}
          data-letter-back=""
          icon={ArrowLeft}
          onClick={back}
          disabled={busy}
        >
          Back to letters
        </Button>
        <IconButton
          icon={Search}
          label="Find in conversation"
          pressed={finding}
          onClick={() => find(!finding)}
        />
      </Row>
      {finding && (
        <TextField
          ref={input}
          label="Find in conversation"
          labelShown={false}
          type="search"
          placeholder="Find in messages"
          value={query}
          onChange={e => setQuery(e.target.value)}
        />
      )}
      <FieldError message={error} />
      <Loaded load={load} what="this P2P letter">
        {view => {
          const { folder, request } = view.thread
          const text = finding && query.trim().toLowerCase()
          const root = view.conversation.nodes.find(n => n.id === cid)
          const conversation = { ...view.conversation }
          if (root && blocked(root.author)) conversation.subject = 'Blocked sender'
          if (text) {
            conversation.nodes = conversation.nodes.filter(
              n =>
                !n.hidden &&
                !n.removed &&
                n.opened === undefined &&
                !blocked(n.author) &&
                n.body.toLowerCase().includes(text)
            )
            conversation.branches = []
          }
          return (
            <>
              <MarkRead letters={letters} thread={view.thread} />
              {request && (
                <p role="status" className="text-sm">
                  {request.accepted
                    ? 'Waiting for your contact to send the full letter.'
                    : 'This author isn’t a contact. Accept to receive the full message, earlier replies and files.'}
                </p>
              )}
              <Row gap="xs" wrap>
                {request ? (
                  <>
                    <Button
                      variant="filled"
                      disabled={busy || request.accepted}
                      onClick={() => move('accept')}
                    >
                      Accept
                    </Button>
                    <Button disabled={busy} onClick={() => move('ignore')}>
                      Ignore
                    </Button>
                  </>
                ) : (
                  <>
                    {folder === 'inbox' ? (
                      <Button disabled={busy} icon={Archive} onClick={() => move('archive')}>
                        Archive
                      </Button>
                    ) : (
                      <Button disabled={busy} icon={ArchiveRestore} onClick={() => move('restore')}>
                        Move to inbox
                      </Button>
                    )}
                    {folder !== 'trash' && (
                      <>
                        <Button
                          icon={Pin}
                          disabled={busy}
                          onClick={() => move(view.thread.pinned ? 'unpin' : 'pin')}
                        >
                          {view.thread.pinned ? 'Unpin' : 'Pin'}
                        </Button>
                        <Button
                          icon={view.thread.muted ? Volume2 : VolumeX}
                          disabled={busy}
                          onClick={() => move(view.thread.muted ? 'unmute' : 'mute')}
                        >
                          {view.thread.muted ? 'Unmute' : 'Mute'}
                        </Button>
                        <Button
                          variant="danger"
                          icon={Trash2}
                          disabled={busy}
                          onClick={() => move('trash')}
                        >
                          Trash
                        </Button>
                      </>
                    )}
                  </>
                )}
              </Row>
              {text && (
                <p role="status" className="text-sm text-on-surface-variant">
                  {conversation.nodes.length === 1
                    ? '1 matching message'
                    : conversation.nodes.length + ' matching messages'}
                </p>
              )}
              <LetterTimeline conversation={conversation}>
                {(node, parent) => (
                  <PeerLetterMessage
                    view={view}
                    node={node}
                    parent={parent}
                    answer={!busy && !request && folder !== 'trash' ? answer : undefined}
                    forward={!busy && !request && folder !== 'trash' ? forward : undefined}
                  />
                )}
              </LetterTimeline>
            </>
          )
        }}
      </Loaded>
    </Surface>
  )
}

function MarkRead({ letters, thread }: { letters: PeerLetters; thread: PeerView['thread'] }) {
  const { error, run } = useAction()
  useEffect(() => {
    if (thread.unread) void run(() => letters.update(thread.cid, 'read'))
  }, [letters, thread.cid, thread.unread, run])
  return <FieldError message={error} />
}

function PeerRules({
  letters,
  owner,
  close,
}: {
  letters: PeerLetters
  owner: string
  close: () => void
}) {
  const load = useRequest(() => letters.rules(owner), [letters, owner])
  useEscape(e => {
    e.preventDefault()
    close()
  }, 'panel')
  return (
    <>
      {load.status !== 'ready' && (
        <Button icon={ArrowLeft} onClick={close}>
          Back to letters
        </Button>
      )}
      <Loaded load={load} what="letter rules">
        {rules => (
          <LetterRulesEditor
            peer
            initial={rules}
            save={next => letters.saveRules(owner, next)}
            close={close}
          />
        )}
      </Loaded>
    </>
  )
}

function Empty({
  folder,
  filtered,
  clear,
}: {
  folder: Folder
  filtered: boolean
  clear: () => void
}) {
  const [label, Icon, explanation] = folders[folder]
  return (
    <Surface tone="plain" pad="lg" gap="sm" align="center" role="status" look="text-center">
      <Icon size={28} className="text-on-surface-variant" aria-hidden />
      <p className="font-medium">{filtered ? 'No matching letters' : label + ' is empty'}</p>
      {filtered ? (
        <Button onClick={clear}>Clear search and filters</Button>
      ) : (
        <p className="text-sm text-on-surface-variant">{explanation}</p>
      )}
    </Surface>
  )
}

function ThreadList({
  rows,
  tools,
  selected,
  open,
  remember,
}: {
  rows: ThreadRow[]
  tools: ThreadTools
  selected: string | null
  open: (cid: string) => void
  remember: (cid: string, button: HTMLButtonElement | null) => void
}) {
  const [focused, focusRow] = useState<string | null>(null)
  const chosen =
    rows.find(row => row.cid === focused) ?? rows.find(row => row.cid === selected) ?? rows[0]
  return (
    <Stack
      as="ul"
      gap="none"
      aria-label="P2P letters"
      place="min-w-0"
      onKeyDown={event => {
        // The picker handles selection gestures first. Requests still need
        // row navigation, and Page Up/Down use the height of this pane.
        if (event.defaultPrevented || event.nativeEvent.isComposing) return
        const list = event.currentTarget
        const focus = event.target
        if (!(focus instanceof HTMLElement)) return
        const item = focus.closest<HTMLElement>('[data-mail-item]')
        if (!item) return
        const buttons = list.querySelectorAll<HTMLButtonElement>('[data-mail-open]')
        const height = list.closest('[data-letter-pane="list"]')?.clientHeight ?? 0
        const index = rows.findIndex(row => row.cid === item.dataset.mailItem)
        const page = Math.floor(height / Math.max(1, item.offsetHeight)) - 1
        const next = nextLetter(event, index, rows.length, page)
        if (index < 0 || next === null) return
        event.preventDefault()
        event.stopPropagation()
        buttons[next]?.focus()
      }}
    >
      {rows.map(t => {
        const stop = t === chosen ? 0 : -1
        const check = tools.check(t.cid, stop)
        const show = () => open(t.cid)
        return (
          <Row
            as="li"
            key={t.cid}
            gap="none"
            onFocus={() => focusRow(t.cid)}
            {...tools.item(t.cid)}
          >
            {check}
            <ListRow
              ref={button => remember(t.cid, button)}
              current={selected === t.cid ? 'page' : false}
              place="min-w-0 flex-1"
              tabIndex={stop}
              aria-keyshortcuts="ArrowUp ArrowDown Home End PageUp PageDown J K"
              wrap
              leading={
                check ? undefined : t.unread ? (
                  <Mail size={18} aria-label="Unread" className="shrink-0 text-primary" />
                ) : (
                  <MailOpen size={18} aria-hidden className="shrink-0 text-on-surface-variant" />
                )
              }
              {...tools.row(t.cid, show)}
              label={
                <Row as="span" gap="xs" lineGap="none" justify="between" wrap place="min-w-0">
                  {check && <span className="sr-only">{t.unread ? 'Unread' : 'Read'}</span>}
                  <span
                    className={t.unread ? 'min-w-0 truncate font-semibold' : 'min-w-0 truncate'}
                  >
                    <PeerName addr={authorAddress(t.author)} />
                  </span>
                  <MessageTime
                    ts={t.at}
                    className="ml-auto min-w-0 truncate text-xs text-on-surface-variant tabular-nums"
                  />
                </Row>
              }
              description={
                <Stack as="span" gap="3xs" place="min-w-0">
                  <Row gap="2xs" as="span" place="min-w-0" look="text-sm text-on-surface">
                    {t.pinned && (
                      <Pin size={14} className="shrink-0 text-primary" aria-label="Pinned" />
                    )}
                    {t.muted && <VolumeX size={14} className="shrink-0" aria-label="Muted" />}
                    <span
                      className={t.unread ? 'min-w-0 truncate font-semibold' : 'min-w-0 truncate'}
                    >
                      <Masked text={t.subject || '(No subject)'} />
                    </span>
                    {t.count > 1 && (
                      <span className="shrink-0 text-xs text-on-surface-variant">
                        {t.count}
                        <span className="sr-only"> messages</span>
                      </span>
                    )}
                  </Row>
                  {t.snippet && (
                    <span className="truncate">
                      <Masked text={t.snippet} />
                    </span>
                  )}
                </Stack>
              }
            />
          </Row>
        )
      })}
    </Stack>
  )
}

function Mailbox({
  letters,
  owner,
  expanded,
}: {
  letters: PeerLetters
  owner: string
  expanded: boolean
}) {
  const account = useAccount()
  const app = useP2pApp()!
  const [cid, select] = useState<string | null>(null)
  const [compose, write] = useState<Editor | null>(null)
  const [folder, setFolder] = useState<Folder>('inbox')
  const [filter, setFilter] = useState<FilterBy>('all')
  const [query, setQuery] = useState('')
  const [rules, setRules] = useState(false)
  const [deleting, confirmDelete] = useState<string | null>(null)
  const [notice, setNotice] = useState('')
  const { busy: acting, run, error, fail } = useAction()
  const rows = useRef(new Map<string, HTMLButtonElement>())
  const restore = useRef<string | null>(null)
  const search = useRef<HTMLInputElement>(null)
  const composeButton = useRef<HTMLButtonElement>(null)
  const origin = useRef<HTMLElement | null>(null)
  const contacts = useP2p(s => s.contacts)
  const hidden = contacts
    .filter(isWithheld)
    .map(c => c.ik)
    .join(',')
  const name = useP2p(s => s.name)
  const moved = useP2p(s => s.movedAt !== null || s.movingAt !== null)
  const book = peerDrafts(letters, owner, account.lifetime.sessionMark())
  const drafts = useSyncExternalStore(book.subscribe, book.get, book.get)
  const queue = deviceQueue(account, owner)
  const scheduled = useSyncExternalStore(queue.subscribe, queue.get, queue.get)
  const [load, source] = useSource(() => letters.list(), [letters, hidden])
  // Each local write publishes a revision. Keep the list and reader on the
  // same snapshot until the whole selection has finished, including partial failures.
  const [revision, setRevision] = useState(letters.revision)
  const [filing, setFiling] = useState(false)
  const busy = acting || filing
  const writing = useRef(false)
  const batch = useCallback(
    (active: boolean) => {
      writing.current = active
      setFiling(active)
      if (!active) setRevision(letters.revision())
    },
    [letters]
  )
  useEffect(() => {
    const changed = () => {
      if (!writing.current) setRevision(letters.revision())
    }
    const stop = letters.subscribe(changed)
    changed()
    return stop
  }, [letters])
  useRefreshWhen(source, revision)
  const update = (operation: Filing) => async (id: string) => {
    const current = app.useP2p.getState()
    const site = account.store.getState()
    if (
      !canOpenLetters(site) ||
      !site.settings.p2p ||
      !app.isCurrent() ||
      app.p2p.letters() !== letters ||
      current.account !== site.me?.username ||
      current.me !== owner ||
      !current.enabled ||
      current.reader ||
      current.elsewhere
    )
      throw new Error('Reopen Letters with this P2P identity.')
    await letters.update(id, operation)
  }
  const clear = () => {
    setQuery('')
    setFilter('all')
  }
  const choose = (next: Folder) => {
    select(null)
    setFolder(next)
    setNotice('')
    fail(null)
    confirmDelete(null)
    clear()
  }
  const open = (next: string) => {
    setNotice('')
    select(next)
  }
  const back = () => {
    restore.current = cid
    select(null)
  }
  useEffect(() => {
    if (!cid && restore.current !== null) {
      const target = rows.current.get(restore.current) ?? search.current
      restore.current = null
      target?.focus()
    }
    if (!rules && !compose && origin.current) {
      const target = origin.current
      origin.current = null
      if (!cid) (target.isConnected ? target : composeButton.current)?.focus()
    }
  }, [cid, compose, rules])
  const edit = (next: Editor) => {
    origin.current = document.activeElement instanceof HTMLElement ? document.activeElement : null
    write(next)
    setNotice('')
    fail(null)
  }
  const create = () => edit({ id: crypto.randomUUID(), initial: null })
  const resume = (saved: PeerDraft) =>
    void run(async () => {
      const blocked = (author: string) =>
        isWithheld(app.useP2p.getState().contacts.find(c => c.ik === peerIdOf(author)))
      const next = await resumePeerDraft(letters, saved, blocked)
      if (
        app.p2p.letters() !== letters ||
        app.useP2p.getState().me !== owner ||
        !book.get().includes(saved)
      )
        return
      edit(next)
    })
  if (rules)
    return (
      <Stack gap="none" place="mx-auto min-h-0 w-full min-w-0 max-w-3xl flex-1" data-drawer>
        <PeerRules letters={letters} owner={owner} close={() => setRules(false)} />
      </Stack>
    )
  if (compose && !moved)
    return (
      <Stack gap="none" place="min-w-0 min-h-0 flex-1" data-drawer={cid ? '' : undefined}>
        <PeerComposer
          key={compose.id}
          letters={letters}
          owner={owner}
          slot={compose}
          initial={compose.initial}
          snapshot={compose.snapshot}
          close={() => {
            write(null)
            setNotice(book.get().some(d => d.id === compose.id) ? 'Draft kept in this tab.' : '')
          }}
          scheduled={() => {
            write(null)
            choose('scheduled')
            setNotice('Scheduled in this tab. Keep the tab open until delivery.')
          }}
          sent={id => {
            write(null)
            choose('sent')
            open(id)
          }}
        />
      </Stack>
    )
  const names = new Map(contacts.filter(c => !isWithheld(c)).map(c => [c.ik, displayName(c)]))
  names.set(owner, name)
  const label = folders[folder][0]
  const personal = folder !== 'scheduled' && folder !== 'drafts'
  const matches = drafts.filter(row =>
    [row.draft.subject, row.draft.body].some(value =>
      value.toLowerCase().includes(query.trim().toLowerCase())
    )
  )
  const entries = Object.keys(folders) as Folder[]
  const composeAction = (
    <Button
      icon={SquarePen}
      size="md"
      ref={composeButton}
      variant="filled"
      aria-keyshortcuts="C"
      disabled={moved || busy}
      onClick={create}
    >
      New letter
    </Button>
  )
  const preferences = (
    <Button
      icon={SlidersHorizontal}
      size="md"
      onClick={e => {
        origin.current = e.currentTarget
        setRules(true)
      }}
      disabled={busy}
    >
      Letter rules
    </Button>
  )
  return (
    <div
      ref={dragScope}
      className={
        expanded ? '@container flex min-h-0 min-w-0 flex-1' : 'flex min-h-0 min-w-0 flex-1'
      }
      data-drawer={cid ? '' : undefined}
      onKeyDown={event => {
        if (
          event.key !== 'c' ||
          event.repeat ||
          event.defaultPrevented ||
          event.nativeEvent.isComposing ||
          event.ctrlKey ||
          event.metaKey ||
          event.altKey ||
          event.shiftKey ||
          busy ||
          moved ||
          !(event.target instanceof HTMLElement) ||
          !event.currentTarget.contains(event.target) ||
          event.target.closest(
            'input, textarea, select, [contenteditable], [role="textbox"], [role="dialog"], [role="menu"], [role="listbox"]'
          )
        )
          return
        event.preventDefault()
        event.stopPropagation()
        create()
      }}
    >
      <Refreshed load={load} known={[]} what="P2P letters">
        {(all, problem) => {
          const visible = peerFolderRows(all, folder, query, filter, names)
          const counts: Partial<Record<Folder, number>> = {
            inbox: all.filter(t => t.folder === 'inbox' && t.unread && !t.muted && !t.request)
              .length,
            requests: all.filter(t => t.folder === 'requests').length,
            drafts: drafts.length,
            scheduled: scheduled.length,
          }
          const loading = load.status === 'loading'
          return (
            <>
              {expanded && (
                <div className="hidden min-h-0 w-52 shrink-0 @5xl:flex">
                  <Surface
                    as="nav"
                    tone="low"
                    radius="none"
                    pad="sm"
                    gap="md"
                    aria-label="P2P letter folders"
                    place="min-w-0 flex-1 overflow-y-auto overscroll-contain"
                  >
                    {composeAction}
                    <Stack gap="2xs">
                      {entries.map(key => (
                        <ListRow
                          key={key}
                          data-mail-drop={
                            key === 'inbox' || key === 'archive' || key === 'trash'
                              ? key
                              : undefined
                          }
                          icon={folders[key][1]}
                          current={folder === key ? 'page' : false}
                          tone={folder === key ? 'primary' : 'plain'}
                          disabled={busy}
                          onClick={() => choose(key)}
                          label={folders[key][0]}
                          trailing={
                            !!counts[key] && (
                              <Badge tone={key === 'inbox' ? 'primary' : 'neutral'}>
                                {counts[key]}
                                <span className="sr-only">
                                  {key === 'inbox' ? ' unread letters' : ' letters'}
                                </span>
                              </Badge>
                            )
                          }
                        />
                      ))}
                    </Stack>
                    {preferences}
                  </Surface>
                </div>
              )}
              <div
                className={
                  expanded
                    ? cid
                      ? 'hidden min-h-0 min-w-0 flex-col @3xl:flex @3xl:w-80 @3xl:shrink-0 @3xl:border-e @3xl:border-outline-variant'
                      : 'flex min-h-0 min-w-0 flex-1 flex-col @3xl:w-80 @3xl:flex-none @3xl:border-e @3xl:border-outline-variant'
                    : cid
                      ? 'hidden'
                      : 'flex min-h-0 min-w-0 flex-1 flex-col'
                }
              >
                <Surface
                  data-letter-pane="list"
                  tone="plain"
                  pad="sm"
                  gap="sm"
                  radius="none"
                  place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
                >
                  <div className={expanded ? 'shrink-0 @5xl:hidden' : 'shrink-0'}>
                    <Row gap="xs" justify="between" wrap>
                      {composeAction}
                      {preferences}
                    </Row>
                  </div>
                  {moved && (
                    <p role="status" className="text-sm">
                      Sending is paused for this identity.
                    </p>
                  )}
                  <Row gap="xs" justify="between">
                    <div className={expanded ? 'min-w-0 flex-1 @5xl:hidden' : 'min-w-0 flex-1'}>
                      <Select
                        fill
                        label="P2P letter folders"
                        labelShown={false}
                        value={folder}
                        disabled={busy}
                        onChange={e => choose(e.target.value as Folder)}
                      >
                        {entries.map(key => (
                          <option key={key} value={key}>
                            {folders[key][0]}
                            {counts[key]
                              ? ' (' + counts[key] + (key === 'inbox' ? ' unread)' : ')')
                              : ''}
                          </option>
                        ))}
                      </Select>
                    </div>
                    {expanded && (
                      <h2 className="hidden min-w-0 truncate text-lg font-semibold @5xl:block">
                        {label}
                      </h2>
                    )}
                    {personal && (
                      <IconButton
                        icon={RefreshCw}
                        label="Refresh P2P letters"
                        disabled={loading || busy}
                        onClick={() => source.refresh()}
                      />
                    )}
                  </Row>
                  {folder !== 'scheduled' && (
                    <Row gap="2xs">
                      <TextField
                        ref={search}
                        data-letter-search=""
                        disabled={busy}
                        type="search"
                        label="Search P2P letters"
                        labelShown={false}
                        placeholder={personal ? 'Name, subject or preview' : 'Search drafts'}
                        value={query}
                        onChange={e => setQuery(e.target.value)}
                      />
                      {query && (
                        <IconButton
                          icon={X}
                          label="Clear search"
                          disabled={busy}
                          onClick={() => {
                            setQuery('')
                            search.current?.focus()
                          }}
                        />
                      )}
                    </Row>
                  )}
                  {personal && (
                    <Row gap="xs" wrap role="group" aria-label="Filter P2P letters">
                      <Chip
                        icon={Mail}
                        disabled={busy}
                        on={filter === 'unread'}
                        onClick={() => setFilter(filter === 'unread' ? 'all' : 'unread')}
                      >
                        Unread
                      </Chip>
                      {folder !== 'requests' && (
                        <Chip
                          icon={Pin}
                          disabled={busy}
                          on={filter === 'pinned'}
                          onClick={() => setFilter(filter === 'pinned' ? 'all' : 'pinned')}
                        >
                          Pinned
                        </Chip>
                      )}
                    </Row>
                  )}
                  {notice && (
                    <p role="status" className="text-sm text-primary">
                      {notice}
                    </p>
                  )}
                  <FieldError message={error} />
                  {personal ? (
                    <>
                      {problem}
                      {loading ? (
                        <p role="status" className="text-sm text-on-surface-variant">
                          Loading P2P letters…
                        </p>
                      ) : visible.length ? (
                        <ThreadActions
                          scope={JSON.stringify([owner, folder, query, filter])}
                          folder={folder}
                          items={visible}
                          actions={{
                            read: update('read'),
                            archive: update('archive'),
                            restore: update('restore'),
                            trash: update('trash'),
                            pin: update('pin'),
                            unpin: update('unpin'),
                            mute: update('mute'),
                            unmute: update('unmute'),
                          }}
                          onBusy={batch}
                          changed={(operation, ids) => {
                            if (
                              !cid ||
                              !ids.includes(cid) ||
                              !['archive', 'restore', 'trash'].includes(operation)
                            )
                              return
                            // Sent keeps a copy when filed. In a physical folder,
                            // return focus to a row that will survive the refresh.
                            const moved = new Set(ids)
                            restore.current =
                              folder === 'sent' && operation !== 'trash'
                                ? cid
                                : (visible.find(row => !moved.has(row.cid))?.cid ?? '')
                            select(null)
                          }}
                        >
                          {tools => (
                            <ThreadList
                              tools={tools}
                              rows={visible}
                              selected={cid}
                              open={open}
                              remember={(key, button) => {
                                if (button) rows.current.set(key, button)
                                else rows.current.delete(key)
                              }}
                            />
                          )}
                        </ThreadActions>
                      ) : (
                        !problem && (
                          <Empty
                            folder={folder}
                            filtered={!!query.trim() || filter !== 'all'}
                            clear={clear}
                          />
                        )
                      )}
                    </>
                  ) : folder === 'drafts' ? (
                    <>
                      {!matches.length ? (
                        <Empty folder={folder} filtered={!!query.trim()} clear={clear} />
                      ) : (
                        <>
                          <p className="text-xs text-on-surface-variant">
                            Only in this tab for this identity. Drafts clear when you reload or sign
                            out.
                          </p>
                          <Stack as="ul" gap="2xs" aria-label="P2P drafts">
                            {matches.map(d => (
                              <li key={d.id}>
                                <Row gap="2xs">
                                  <ListRow
                                    place="min-w-0 flex-1"
                                    icon={FilePenLine}
                                    disabled={busy || moved || d.sending}
                                    onClick={() => resume(d)}
                                    label={<Masked text={d.draft.subject || '(No subject)'} />}
                                    description={
                                      <span className="block truncate">
                                        {d.sending
                                          ? 'Sending…'
                                          : d.forward
                                            ? 'Forward'
                                            : d.mode
                                              ? 'Reply'
                                              : 'New letter'}{' '}
                                        · <Masked text={d.draft.body.slice(0, 120)} />
                                      </span>
                                    }
                                  />
                                  <IconButton
                                    icon={Trash2}
                                    label="Delete draft"
                                    disabled={busy || d.sending}
                                    onClick={() => confirmDelete(d.id)}
                                  />
                                </Row>
                                {deleting === d.id && (
                                  <Row gap="xs" wrap justify="end">
                                    <Button onClick={() => confirmDelete(null)}>Keep</Button>
                                    <Button
                                      variant="danger"
                                      disabled={busy || d.sending}
                                      onClick={() => {
                                        book.put(d.id)
                                        confirmDelete(null)
                                      }}
                                    >
                                      Delete draft
                                    </Button>
                                  </Row>
                                )}
                              </li>
                            ))}
                          </Stack>
                        </>
                      )}
                    </>
                  ) : scheduled.length ? (
                    <DeviceLetters peer={owner} />
                  ) : (
                    <Empty folder={folder} filtered={false} clear={clear} />
                  )}
                </Surface>
              </div>
              {cid ? (
                <Reader
                  key={cid}
                  letters={letters}
                  revision={revision}
                  filing={filing}
                  cid={cid}
                  back={back}
                  answer={
                    moved
                      ? undefined
                      : (node, mode) =>
                          edit({
                            id: crypto.randomUUID(),
                            initial: letters.reply(cid, node, mode),
                            mode,
                          })
                  }
                  forward={
                    moved
                      ? undefined
                      : snapshot => edit({ id: crypto.randomUUID(), initial: null, snapshot })
                  }
                />
              ) : (
                expanded && (
                  <div className="hidden min-h-0 min-w-0 flex-1 @3xl:flex">
                    <Surface
                      tone="plain"
                      pad="lg"
                      gap="sm"
                      radius="none"
                      align="center"
                      justify="center"
                      place="min-w-0 flex-1 overflow-y-auto"
                      look="text-center"
                    >
                      <LockKeyhole size={32} aria-hidden className="text-primary" />
                      <h2 className="max-w-full text-lg font-semibold wrap-anywhere">
                        P2P letters · <Name of={p2pName(name || 'Your identity', true)} />
                      </h2>
                      <p className="max-w-sm text-sm text-on-surface-variant">
                        {folder === 'drafts'
                          ? 'Choose a draft to continue writing.'
                          : folder === 'scheduled'
                            ? 'Keep this tab open until your letters are sent.'
                            : 'Select a conversation to read it here.'}
                      </p>
                    </Surface>
                  </div>
                )
              )}
            </>
          )
        }}
      </Refreshed>
    </div>
  )
}

export default function P2pLetters({ expanded = false }: { expanded?: boolean } = {}) {
  const app = useP2pApp()
  const owner = useP2p(s => s.me)
  const elsewhere = useP2p(s => s.elsewhere || s.reader)
  const letters = useP2p(() => app?.p2p.letters())
  // A node may be replaced under the same key after a writer handoff.
  const slot = useRef({ letters, version: 0 })
  if (slot.current.letters !== letters)
    slot.current = { letters, version: slot.current.version + 1 }
  if (elsewhere)
    return (
      <Surface pad="md" gap="sm" tone="plain">
        <p>P2P is running in another tab.</p>
        <Button onClick={() => app?.p2p.useHere()}>Use here</Button>
      </Surface>
    )
  if (!owner || !letters)
    return <p role="status">Open this identity in Peer-to-peer to use its letters.</p>
  return (
    <Mailbox
      key={owner + ':' + slot.current.version}
      owner={owner}
      letters={letters}
      expanded={expanded}
    />
  )
}
