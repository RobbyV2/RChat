'use client'

import { useEffect, useRef, useState } from 'react'
import { Clock, Fingerprint, Paperclip, Send, Trash2, X } from 'lucide-react'
import { fmtSize } from '../../lib/bytes'
import { checkAttachments } from '../../lib/letters/attachments'
import { useAccount, useStore } from '../../lib/client/react'
import { deviceQueue } from '../../lib/letters/device_queue'
import { canOpenLetters } from '../../lib/letters/navigation'
import { PickTimeDialog } from '../scheduled'
import { errorText } from '../../lib/store'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { getsChain, type ReplyDraft, type ReplyMode } from '../../lib/letters/compose'
import { forwardSubject, type ForwardSelection } from '../../lib/letters/forward'
import type { LetterDraft } from '../../lib/letters/types'
import { labelWith, p2pName, personCalled } from '../../lib/names'
import { parseAddressList } from '../../lib/letters/address'
import { displayName } from '../../lib/p2p/contacts'
import type { PeerLetters } from '../../lib/p2p/letters/adapter'
import {
  address,
  isAccount,
  MAX_BODY,
  MAX_RECIPIENTS,
  MAX_SUBJECT,
  peerIdOf,
  type Field,
} from '../../lib/p2p/letters/objects'
import { isContact, withheld } from '../../lib/p2p/letters/store'
import { Button, IconButton, InputChip, Select, TextArea, TextField } from '../controls'
import { LetterRecorder } from '../letters/compose_files'
import { ForwardPreview, useForwardSelection } from '../letters/forward'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name, useNameLabels } from '../name'
import { FieldError, Masked, useEscape } from '../ui'

const fields = { to: 'To', cc: 'Cc', bcc: 'Bcc' } as const
const blank: LetterDraft = { to: [], cc: [], bcc: [], subject: '', body: '' }

export interface PeerDraft {
  id: string
  draft: LetterDraft
  accounts: Record<Field, string>
  files: File[]
  mode?: ReplyMode
  forward?: { cid: string; parent: string }
  sending?: boolean
}

// Never serialize peer recipients, message text or local files. The adapter
// belongs to one identity in the active writer tab, for this login only.
class Drafts {
  private rows: PeerDraft[] = []
  private subscribers = new Set<() => void>()
  constructor(
    readonly owner: string,
    readonly session: AbortSignal
  ) {
    // A signed-out login drops its books immediately. An identity that
    // stops earlier must not be kept alive by the login's abort handler.
    const book = new WeakRef(this)
    session.addEventListener(
      'abort',
      () => {
        const current = book.deref()
        if (current) {
          current.rows = []
          current.subscribers.clear()
        }
      },
      { once: true }
    )
  }
  get = () => this.rows
  subscribe = (fn: () => void) => {
    this.subscribers.add(fn)
    return () => {
      this.subscribers.delete(fn)
    }
  }
  put(id: string, row?: PeerDraft) {
    if (this.session.aborted) return
    this.rows = this.rows.filter(d => d.id !== id)
    if (row) this.rows.unshift(row)
    for (const fn of this.subscribers) fn()
  }
}

const drafts = new WeakMap<PeerLetters, Drafts>()
export function peerDrafts(letters: PeerLetters, owner: string, session: AbortSignal) {
  const previous = drafts.get(letters)
  if (previous?.owner === owner && previous.session === session) return previous
  const book = new Drafts(owner, session)
  drafts.set(letters, book)
  return book
}

export function peerRecipients(draft: LetterDraft, accounts: Record<Field, string>, host: string) {
  const next = { ...draft }
  const seen = new Set<string>()
  for (const field of Object.keys(fields) as Field[]) {
    const parsed = parseAddressList(accounts[field], host)
    if (parsed.some(a => !a.valid || a.p2p))
      throw new Error('Enter account usernames or name@instance, separated by commas.')
    next[field] = [...new Set([...draft[field], ...parsed.map(a => a.value)])]
    for (const addr of next[field]) {
      if (seen.has(addr)) throw new Error('Use only one of To, Cc or Bcc for each recipient.')
      seen.add(addr)
    }
  }
  if (seen.size > MAX_RECIPIENTS) throw new Error('Choose up to 50 contacts or accounts.')
  return next
}

export function PeerComposer({
  letters,
  owner,
  initial,
  snapshot,
  close,
  sent,
  slot,
  scheduled,
}: {
  letters: PeerLetters
  owner: string
  initial: ReplyDraft | null
  snapshot?: ForwardSelection
  close: () => void
  sent: (cid: string) => void
  slot?: { id: string; saved?: PeerDraft; mode?: ReplyMode }
  scheduled?: () => void
}) {
  const app = useP2pApp()!
  const account = useAccount()
  const canSchedule = useStore(s => s.settings.scheduled_messages)
  const [scheduling, showSchedule] = useState(false)
  const [discard, askDiscard] = useState(false)
  const [fileError, setFileError] = useState<string | null>(null)
  const name = useP2p(s => s.name)
  const contacts = useP2p(s => s.contacts)
  const book = peerDrafts(letters, owner, account.lifetime.sessionMark())
  const saved = slot?.saved
  const [draft, setDraft] = useState<LetterDraft>(() => {
    if (saved) return saved.draft
    if (snapshot)
      return { ...blank, subject: forwardSubject(snapshot.quotes.at(-1)?.subject ?? '') }
    if (!initial) return blank
    const { to, cc, bcc, subject, body, cid, parent } = initial
    return { to, cc, bcc, subject, body, cid, parent }
  })
  const preview = useForwardSelection(snapshot)
  const selection = preview?.selection
  const blocked = snapshot?.quotes.some(q =>
    withheld(contacts.find(c => c.ik === peerIdOf(q.author)))
  )
  const [files, setFiles] = useState<File[]>(saved?.files ?? [])
  const [accounts, setAccounts] = useState(saved?.accounts ?? { to: '', cc: '', bcc: '' })
  const [edited, setEdited] = useState(!!saved)
  const author = letters.accountAuthor
  const host = author?.split('@')[1] ?? ''
  const badge = useP2p(s => s.badge)
  const mixed =
    Object.values(accounts).some(a => a.trim()) ||
    [...draft.to, ...draft.cc, ...draft.bcc].some(isAccount)
  const [copies, setCopies] = useState(
    !!(draft.cc.length || draft.bcc.length || accounts.cc || accounts.bcc)
  )
  const input = useRef<HTMLInputElement>(null)
  const message = useRef<HTMLTextAreaElement>(null)
  const recipient = useRef<HTMLSelectElement>(null)
  const accountField = useRef<HTMLInputElement>(null)
  const last = useRef(false)
  const { busy, run, error } = useAction()
  const say = useNameLabels()
  const roster = contacts.filter(isContact)
  const chosen = [...draft.to, ...draft.cc, ...draft.bcc]
  const remaining = roster.filter(c => !chosen.includes(address(c.ik)))
  const set = (field: Field, values: string[]) => {
    setEdited(true)
    setDraft({ ...draft, [field]: values })
  }
  const hasContent = !!(
    draft.body ||
    files.length ||
    chosen.length ||
    draft.subject ||
    Object.values(accounts).some(Boolean)
  )
  const textOnly = useStore(() => app.p2pHost.textOnly())
  const unavailable = chosen.some(a => !isAccount(a) && !roster.some(c => address(c.ik) === a))
  let destination: LetterDraft | undefined
  let invalid: string | null = null
  try {
    destination = peerRecipients(draft, accounts, host)
  } catch (e) {
    invalid = errorText(e)
  }
  const forward = snapshot?.quotes.at(-1)?.source
  const id = slot?.id
  const mode = slot?.mode
  const addFiles = (added: File[]) => {
    if (!added.length || busy || discard || scheduling || snapshot || app.p2pHost.textOnly()) return
    const next = [...files, ...added]
    try {
      checkAttachments(next)
      setEdited(true)
      setFileError(null)
      setFiles(next)
    } catch (error) {
      setFileError(errorText(error))
    }
  }
  useEffect(() => {
    if (!id || !edited || last.current) return
    const row = {
      id,
      draft,
      accounts,
      files,
      mode,
      forward: snapshot && forward ? { cid: snapshot.cid, parent: forward } : undefined,
    }
    book.put(id, hasContent ? row : undefined)
  }, [book, id, edited, draft, accounts, files, mode, forward, snapshot, hasContent])
  useEffect(() => {
    if (initial || saved) message.current?.focus()
    else if (recipient.current && !recipient.current.disabled) recipient.current.focus()
    else (accountField.current ?? message.current)?.focus()
  }, [initial, saved])
  const forget = () => {
    last.current = true
    if (id) book.put(id)
  }
  useEscape(e => {
    if (scheduling) return
    e.preventDefault()
    if (discard) askDiscard(false)
    else if (!busy) close()
  }, 'panel')
  const disabled =
    busy ||
    discard ||
    blocked ||
    !!invalid ||
    unavailable ||
    (textOnly && (files.length > 0 || !!selection?.includeFiles)) ||
    (!chosen.length && !mixed) ||
    (mixed && (!author || !badge?.confirmed)) ||
    (!draft.body.trim() && !files.length && !selection?.quotes.length)
  const checkIdentity = (later: boolean) => {
    const state = app.useP2p.getState()
    const site = account.store.getState()
    if (
      !site.token ||
      !canOpenLetters(site) ||
      !site.settings.p2p ||
      (later && !site.settings.scheduled_messages) ||
      book.session.aborted ||
      !app.isCurrent() ||
      app.p2p.letters() !== letters ||
      state.account !== site.me?.username ||
      !state.enabled ||
      state.elsewhere ||
      state.reader ||
      state.me !== owner ||
      state.movedAt !== null ||
      state.movingAt !== null
    )
      throw new Error('This P2P identity changed. Reopen Letters.')
  }
  const submit = () => {
    if (disabled || scheduling || !destination) return
    const next = destination
    void run(async () => {
      checkIdentity(false)
      const current = book.get().find(row => row.id === id)
      if (current) book.put(current.id, { ...current, sending: true })
      try {
        const { cid } = await letters.send(next, files, owner, selection)
        forget()
        sent(cid)
      } catch (e) {
        if (current) book.put(current.id, current)
        throw e
      }
    })
  }
  const schedule = async (at: number) => {
    try {
      if (disabled || !destination) return invalid ?? 'Check your recipients and message.'
      const next = destination
      if (!next.to.length && !next.cc.length && !next.bcc.length) return 'Add a recipient.'
      checkIdentity(true)
      deviceQueue(account, owner).add(
        at,
        selection ? 'forward' : 'plain',
        next.subject,
        async () => {
          checkIdentity(true)
          return letters.send(next, files, owner, selection)
        }
      )
      showSchedule(false)
      forget()
      ;(scheduled ?? close)()
      return null
    } catch (e) {
      return errorText(e)
    }
  }
  return (
    <Surface
      as="form"
      tone="plain"
      radius="none"
      pad="none"
      place="mx-auto min-h-0 w-full min-w-0 max-w-3xl flex-1"
      aria-label={snapshot ? 'Forward P2P letter' : 'Compose P2P letter'}
      data-drawer
      onKeyDown={e => {
        if (
          !e.nativeEvent.isComposing &&
          !e.defaultPrevented &&
          (e.metaKey || e.ctrlKey) &&
          e.key === 'Enter'
        ) {
          e.preventDefault()
          e.stopPropagation()
          submit()
        }
      }}
      onSubmit={e => {
        e.preventDefault()
        submit()
      }}
    >
      <Surface
        as="header"
        pad="md"
        inset="bar"
        tone="plain"
        radius="none"
        border="bottom"
        place="shrink-0"
      >
        <Row justify="between" gap="xs">
          <Stack gap="2xs" place="min-w-0">
            <h2 className="text-lg font-semibold wrap-anywhere">
              {snapshot ? 'Forward P2P letter' : initial ? 'Reply' : 'New P2P letter'}
            </h2>
            <Row gap="2xs" as="span" place="min-w-0" text="sm">
              <Fingerprint size={16} aria-hidden className="shrink-0 text-primary" />
              <span className="min-w-0 truncate">
                From <Name of={p2pName(name, true)} />
              </span>
              {!say.hiding && (
                <span className="shrink-0 font-mono text-xs text-on-surface-variant">
                  {owner.slice(0, 7)}
                </span>
              )}
            </Row>
          </Stack>
          <IconButton
            label={edited && hasContent && slot ? 'Close and keep draft' : 'Close composer'}
            icon={X}
            onClick={close}
            disabled={busy}
          />
        </Row>
      </Surface>
      <Surface
        tone="plain"
        pad="md"
        radius="none"
        gap="md"
        place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
      >
        <Stack
          as="fieldset"
          gap="sm"
          place="min-w-0 shrink-0"
          disabled={busy}
          onChangeCapture={() => setEdited(true)}
        >
          {!roster.length && !author && (
            <p role="status" className="text-sm">
              Add a contact in Peer-to-peer and wait for them to accept before sending.
            </p>
          )}
          {(Object.keys(fields) as Field[]).map(field =>
            field === 'to' || copies ? (
              <Stack gap="xs" key={field} place="min-w-0">
                <Row gap="sm" wrap>
                  <Stack gap="none" place="min-w-0 basis-56 grow">
                    <Select
                      ref={field === 'to' ? recipient : undefined}
                      label={
                        field === 'to'
                          ? 'To · P2P contact'
                          : field === 'cc'
                            ? 'Cc · P2P contact'
                            : 'Bcc · P2P contact'
                      }
                      fill
                      value=""
                      disabled={!remaining.length}
                      onChange={e => {
                        if (e.target.value) set(field, [...draft[field], e.target.value])
                      }}
                    >
                      <option value="">
                        {remaining.length
                          ? 'Choose a contact'
                          : roster.length
                            ? 'No more contacts'
                            : 'No contacts yet'}
                      </option>
                      {remaining.map((c, i) => (
                        <option key={c.ik} value={address(c.ik)}>
                          {say(p2pName(displayName(c)), 'Contact ' + (i + 1))}
                          {!say.hiding && ' · ' + c.ik.slice(0, 7)}
                        </option>
                      ))}
                    </Select>
                  </Stack>
                  {author && (
                    <Stack gap="none" place="min-w-0 basis-56 grow">
                      <TextField
                        ref={field === 'to' ? accountField : undefined}
                        label={
                          field === 'to'
                            ? 'Account To'
                            : field === 'cc'
                              ? 'Account Cc'
                              : 'Account Bcc'
                        }
                        value={accounts[field]}
                        placeholder="Username or name@instance"
                        onKeyDown={e => {
                          if (
                            e.key === 'Enter' &&
                            !e.ctrlKey &&
                            !e.metaKey &&
                            !e.nativeEvent.isComposing
                          ) {
                            e.preventDefault()
                            if (!destination || !accounts[field].trim()) return
                            set(field, destination[field])
                            setAccounts({ ...accounts, [field]: '' })
                          }
                        }}
                        spellCheck={false}
                        autoCapitalize="none"
                        autoComplete="off"
                        onChange={e => setAccounts({ ...accounts, [field]: e.target.value })}
                      />
                    </Stack>
                  )}
                </Row>
                {!!draft[field].length && (
                  <Row gap="xs" wrap>
                    {draft[field].map(addr => {
                      const contact = roster.find(c => c.ik === peerIdOf(addr))
                      const value = isAccount(addr)
                        ? personCalled(addr)
                        : p2pName(contact ? displayName(contact) : 'Unavailable contact')
                      return (
                        <InputChip
                          key={addr}
                          remove={{
                            label: labelWith`Remove ${say(value)}`,
                            run: () =>
                              set(
                                field,
                                draft[field].filter(a => a !== addr)
                              ),
                          }}
                        >
                          <Name of={value} />
                        </InputChip>
                      )
                    })}
                  </Row>
                )}
              </Stack>
            ) : null
          )}
          {!copies && (
            <Row gap="xs">
              <Button onClick={() => setCopies(true)}>Cc / Bcc</Button>
            </Row>
          )}
          <FieldError message={invalid} />
          {unavailable && <FieldError message="Remove unavailable contacts before sending." />}
          {mixed && (
            <p role="status" className="text-sm">
              {!author ? (
                'Account delivery is unavailable. Remove the account recipients. '
              ) : badge?.confirmed ? (
                <>
                  Your account badge links this identity to{' '}
                  <Name of={personCalled(author ?? '', null, true)} />.{' '}
                </>
              ) : (
                'Turn on your account badge before sending to accounts. '
              )}
              Their instances can see your P2P identity and the plain message. Other peer recipients
              appear as codes, which an instance may recognize if it knows their keys. Files are
              uploaded to your account’s instance.
            </p>
          )}
          {(!!draft.bcc.length || !!accounts.bcc.trim()) && (
            <p className="text-xs text-on-surface-variant">
              Blind copies go directly to each Bcc recipient. Other recipients won’t see their
              names.
            </p>
          )}
          {initial?.warnings.includes('bcc') && (
            <p className="text-sm">
              You got a blind copy. Adding people can reveal that you received it.
            </p>
          )}
          {initial?.warnings.includes('not_recipient') && (
            <p className="text-sm">
              You weren’t on this earlier message. Replying reveals that you received a copy.
            </p>
          )}
          {!!initial?.dropped.length && (
            <p role="status" className="text-sm">
              Some people aren’t reachable from this identity and were left out. Check the
              recipients before sending.
            </p>
          )}
          {initial &&
            getsChain(
              { author: address(owner), to: initial.to, cc: initial.cc },
              address(owner),
              destination ?? draft
            ).length > 0 && (
              <p className="text-sm text-primary">
                New recipients get earlier messages through the one you’re replying to, including
                their files.
              </p>
            )}
          <TextField
            label="Subject"
            value={draft.subject}
            readOnly={!!initial}
            maxLength={MAX_SUBJECT}
            onChange={e => setDraft({ ...draft, subject: e.target.value })}
          />
          <TextArea
            ref={message}
            label="Message"
            rows={8}
            grow={false}
            resize="y"
            maxLength={MAX_BODY}
            value={draft.body}
            onChange={e => setDraft({ ...draft, body: e.target.value })}
          />
          {blocked ? (
            <FieldError message="A message in this forward is no longer available. Close it and choose the messages again." />
          ) : (
            preview && <ForwardPreview state={preview} filesAllowed={!textOnly} />
          )}
          {!snapshot && (!textOnly || !!files.length) && (
            <>
              <input
                ref={input}
                type="file"
                multiple
                className="hidden"
                aria-label="P2P attachments"
                onChange={e => {
                  addFiles(Array.from(e.target.files ?? []))
                  e.target.value = ''
                }}
              />
              {!textOnly && (
                <Row gap="xs" wrap>
                  <Button icon={Paperclip} onClick={() => input.current?.click()}>
                    Attach files
                  </Button>
                  <LetterRecorder
                    key={JSON.stringify([
                      account.renderKey,
                      app.localId,
                      owner,
                      id,
                      draft.cid,
                      draft.parent,
                    ])}
                    mode={mixed ? 'hosted' : 'peer'}
                    files={files}
                    disabled={busy || discard || scheduling}
                    add={addFiles}
                  />
                  <span className="text-xs text-on-surface-variant">
                    Up to 10 files, 25 MiB total
                  </span>
                </Row>
              )}
              <FieldError message={fileError} />
              {textOnly && !!files.length && (
                <FieldError message="Attachments are turned off. Remove these files to send." />
              )}
              {files.map((f, i) => (
                <Row key={i} gap="xs">
                  <span className="truncate text-sm">
                    <Masked text={f.name} />
                  </span>
                  <span className="shrink-0 text-xs text-on-surface-variant">
                    {fmtSize(f.size)}
                  </span>
                  <IconButton
                    icon={X}
                    label="Remove attachment"
                    onClick={() => {
                      setEdited(true)
                      setFileError(null)
                      setFiles(files.filter((_, j) => i !== j))
                    }}
                  />
                </Row>
              ))}
            </>
          )}
        </Stack>
        <p className="text-xs text-on-surface-variant">
          {!mixed && 'Signed by your identity and sent over encrypted P2P connections. '}
          Delivery waits up to 30 days for you and your contacts to be online together.{' '}
          {snapshot
            ? 'Forwarded copies go directly to each contact.'
            : 'To and Cc recipients can pass ordinary letters to other listed contacts.'}
        </p>
        {slot && (
          <p className="text-xs text-on-surface-variant">
            Drafts and files stay in this tab for this identity until you reload, close the tab or
            sign out.
            {snapshot && ' Check your selection again when you resume forwarding.'}
          </p>
        )}
      </Surface>
      {scheduling && (
        <PickTimeDialog
          title="Schedule P2P letter"
          confirm="Schedule"
          verb="Sends"
          note="Keep this tab open and the identity active. Closing the tab or signing out cancels this delivery."
          onPick={schedule}
          onClose={() => showSchedule(false)}
        />
      )}
      <Surface
        as="footer"
        tone="plain"
        pad="sm"
        gap="xs"
        border="top"
        radius="none"
        safe="bottom"
        place="shrink-0"
      >
        <FieldError message={error} />
        {discard ? (
          <Row gap="xs" justify="end" wrap>
            <Button onClick={() => askDiscard(false)}>Keep editing</Button>
            <Button
              variant="danger"
              disabled={busy}
              onClick={() => {
                forget()
                close()
              }}
            >
              Discard draft
            </Button>
          </Row>
        ) : (
          <Row gap="xs" justify="end" wrap>
            {slot && edited && hasContent && (
              <IconButton
                icon={Trash2}
                label="Discard draft"
                place="mr-auto"
                disabled={busy}
                onClick={() => askDiscard(true)}
              />
            )}
            {canSchedule && (
              <Button
                type="button"
                icon={Clock}
                disabled={disabled}
                onClick={() => showSchedule(true)}
              >
                Send later
              </Button>
            )}
            <Button
              variant="filled"
              type="submit"
              aria-keyshortcuts="Control+Enter Meta+Enter"
              icon={Send}
              disabled={disabled}
            >
              {busy ? 'Sending…' : 'Send P2P letter'}
            </Button>
          </Row>
        )}
      </Surface>
    </Surface>
  )
}
