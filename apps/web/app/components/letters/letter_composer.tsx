'use client'

import { useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { CalendarClock, Check, LockKeyhole, Save, Send, Trash2, X } from 'lucide-react'
import { Button, CheckRow, IconButton, InputChip, Select, TextArea, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name, useNameLabels } from '../name'
import { HostChip } from '../host_chip'
import { FieldError } from '../ui'
import { PickTimeDialog } from '../scheduled'
import { whenText } from '../../lib/scheduled'
import { errorText } from '../../lib/store'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import { fieldLabelLook } from '../../lib/controls'
import { letterBlock } from '../../lib/policy'
import type { ForwardSelection } from '../../lib/letters/forward'
import { ForwardPreview, useForwardSelection } from './forward'
import { composing, laterKey } from '../../lib/keys'
import { ComposeRecipients, type AddressMove } from './compose_recipients'
import { AttachFiles, AttachedFiles, LetterRecorder, attachmentLimit } from './compose_files'
import { useComposeDraft, ComposeConfirmation, type ComposePrompt } from './compose_draft'
import { randomHex } from '../../lib/bytes'
import { connections, remoteHosts } from '../../lib/fed/connections'
import { addressTokens, hostedAddresses, letterHost } from '../../lib/letters/address'
import { getsChain, type ReplyMode } from '../../lib/letters/compose'
import { draftKey, loadDraft, type StorageLike } from '../../lib/letters/drafts'
import type { LetterDraft, LetterNode } from '../../lib/letters/types'
import { LetterKeySetup } from './sealed'
import type { SealedMail, Review } from '../../lib/letters/sealed_mail'
import { labelWith, p2pName, personCalled } from '../../lib/names'
import { address, peerIdOf, type Field } from '../../lib/p2p/letters/objects'
import { commonCarrier, contactLabel, useCarriers } from '../../lib/letters/mixed_contacts'
import { allAddresses } from '../../lib/letters/mixed'

export interface LetterComposerProps {
  account: string
  home: string
  draftId: string
  storage: StorageLike
  initial?: Partial<LetterDraft> & { offerBcc?: string[]; dropped?: { addr: string }[] }
  parent?: LetterNode
  mode?: ReplyMode
  onSend?: (
    draft: LetterDraft,
    review?: Review,
    attachments?: File[],
    selection?: ForwardSelection
  ) => Promise<void>
  onSchedule?: (draft: LetterDraft, sendAt: number, id: string) => Promise<void>
  onDeviceSchedule?: (
    draft: LetterDraft,
    at: number,
    review?: Review,
    attachments?: File[],
    selection?: ForwardSelection
  ) => void
  reschedule?: number | null
  mail?: SealedMail
  forward?: LetterNode
  forwardAsText?: boolean
  snapshot?: ForwardSelection
  onClose?: () => void
}

const accountText = (values?: string[]) => values?.filter(a => !peerIdOf(a)).join(', ') ?? ''
const peerFields = (draft: Partial<LetterDraft>) => ({
  to: draft.to?.filter(peerIdOf) ?? [],
  cc: draft.cc?.filter(peerIdOf) ?? [],
  bcc: draft.bcc?.filter(peerIdOf) ?? [],
})
const fields = (draft: Partial<LetterDraft>) => ({
  to: accountText(draft.to),
  cc: accountText(draft.cc),
  bcc: accountText(draft.bcc),
  subject: draft.subject ?? '',
  body: draft.body ?? '',
})

const offline = () => typeof navigator !== 'undefined' && navigator.onLine === false
const watchNetwork = (changed: () => void) => {
  window.addEventListener('online', changed)
  window.addEventListener('offline', changed)
  return () => {
    window.removeEventListener('online', changed)
    window.removeEventListener('offline', changed)
  }
}

export function LetterComposer(props: LetterComposerProps) {
  // A reused reading pane must not carry recipients, files or a review into
  // another account, scheduled revision, or reply.
  return <Editor key={draftKey(props.home, props.account, props.draftId)} {...props} />
}

function Editor({
  account,
  home,
  draftId,
  storage,
  initial,
  parent,
  mode,
  onSend,
  onSchedule,
  onDeviceSchedule,
  reschedule,
  mail,
  forward,
  forwardAsText = false,
  snapshot,
  onClose,
}: LetterComposerProps) {
  const clock = useClock()
  const owner = useAccount()
  const key = draftKey(home, account, draftId)
  const fixedSeal = !!forward || parent?.opened !== undefined || initial?.sealed === true
  const mixedParent = parent?.mixedSalt !== undefined || parent?.mixedGap !== undefined
  const plainSlot =
    reschedule === undefined &&
    !fixedSeal &&
    !forwardAsText &&
    !snapshot &&
    !mixedParent &&
    !allAddresses(peerFields(initial ?? {})).length
  const [saved] = useState(() => {
    if (!plainSlot) return null
    const prior = loadDraft(storage, key)
    return prior && prior.parent === initial?.parent && prior.cid === initial?.cid ? prior : null
  })
  const [form, setForm] = useState(() => fields(saved ?? initial ?? {}))
  const carriers = useCarriers()
  const say = useNameLabels()
  const [peers, setPeers] = useState(() => peerFields(saved ?? initial ?? {}))
  const selected = allAddresses(peers)
  const mixed = selected.length > 0
  const carrier = mixed ? commonCarrier(carriers, selected) : undefined
  // Keep every populated recipient field visible, including restored drafts.
  const hasCc = !!(form.cc || peers.cc.length)
  const hasBcc = !!(form.bcc || peers.bcc.length)
  const [copies, setCopies] = useState({ cc: hasCc, bcc: hasBcc })
  const copyLabel = hasCc ? 'Bcc' : hasBcc ? 'Cc' : 'Cc / Bcc'
  const [edited, setEdited] = useState(false)
  const [prompt, setPrompt] = useState<ComposePrompt | null>(null)
  const [scheduleOpen, setScheduleOpen] = useState(false)
  const scheduling = useRef(false)
  const scheduleId = useRef<string | null>(null)
  const [locked, setLocked] = useState(false)
  const sealed = fixedSeal || locked
  const canDraft = plainSlot && !mixed && !sealed
  const autosave = useComposeDraft({
    storage,
    slot: key,
    saved,
    form,
    active: canDraft,
    edited,
    parent: initial?.parent,
    cid: initial?.cid,
  })
  const [review, setReview] = useState<Review | null>(null)
  const [files, setFiles] = useState<File[]>([])
  const [sealedFiles, setSealedFiles] = useState(false)
  const preview = useForwardSelection(snapshot)
  const selection = preview?.selection
  const includeForwardFiles = selection?.includeFiles ?? sealedFiles
  const { busy, error, run, fail } = useAction()
  const toInput = useRef<HTMLInputElement>(null)
  const ccInput = useRef<HTMLInputElement>(null)
  const bccInput = useRef<HTMLInputElement>(null)
  const subjectInput = useRef<HTMLInputElement>(null)
  const messageInput = useRef<HTMLTextAreaElement>(null)
  const submitButton = useRef<HTMLButtonElement>(null)
  const notice = useRef<HTMLElement>(null)
  const dragging = useRef<AddressMove | null>(null)
  const [dropping, setDropping] = useState(false)
  const offlineNow = useSyncExternalStore(watchNetwork, offline, () => false)
  const id = useId()
  const host = letterHost(home)
  const recipients = useMemo(
    () => ({
      to: hostedAddresses(form.to, host),
      cc: hostedAddresses(form.cc, host),
      bcc: hostedAddresses(form.bcc, host),
    }),
    [form.to, form.cc, form.bcc, host]
  )
  const draft: LetterDraft = {
    to: [...recipients.to.values, ...peers.to],
    cc: [...recipients.cc.values, ...peers.cc],
    bcc: [...recipients.bcc.values, ...peers.bcc],
    subject: form.subject,
    body: form.body,
    parent: initial?.parent,
    cid: initial?.cid,
    ...(sealed ? { sealed: true } : {}),
  }
  const inputs = { to: toInput, cc: ccInput, bcc: bccInput }
  const errors = {
    to: recipients.to.error,
    cc:
      recipients.cc.error ??
      (draft.cc.some(a => draft.to.includes(a)) ? 'This recipient is already in To.' : null),
    bcc:
      recipients.bcc.error ??
      (draft.bcc.some(a => draft.to.includes(a) || draft.cc.includes(a))
        ? 'A blind recipient is also visible in To or Cc. Choose one field.'
        : null),
  }
  const addresses = allAddresses(draft)
  const invalid =
    errors.to ??
    errors.cc ??
    errors.bcc ??
    (mixed && (sealed || reschedule !== undefined)
      ? 'Start a new plain letter to include a P2P contact.'
      : mixed && !carrier
        ? 'Choose contacts of one active P2P identity with a confirmed account badge.'
        : null)
  const count = addresses.length
  const destinations = useMemo(
    () =>
      invalid || count > 50
        ? []
        : remoteHosts(
            [...recipients.to.values, ...recipients.cc.values, ...recipients.bcc.values],
            host
          ),
    [recipients, host, invalid, count]
  )
  const blocked = useStore(s =>
    letterBlock(s, destinations.length > 0, files.length > 0 || includeForwardFiles)
  )
  const fileBlock = useStore(s => letterBlock(s, false, true))
  // Don't ask about every partial host as the person types.
  const [settled, setSettled] = useState(destinations)
  useEffect(() => {
    if (settled !== destinations) return clock.after(350, () => setSettled(destinations))
  }, [clock, destinations, settled])
  const forwarding = !!snapshot || !!forward || forwardAsText
  const title =
    reschedule !== undefined
      ? 'Edit scheduled letter'
      : forwarding
        ? 'Forward letter'
        : mode === 'all'
          ? 'Reply all'
          : initial?.parent
            ? 'Reply'
            : 'New letter'
  const canAttach = reschedule === undefined && !forwardAsText && !snapshot
  const canSeal =
    !!mail && !fixedSeal && !initial?.parent && !mixed && !snapshot && reschedule === undefined
  const onDevice =
    reschedule === undefined && (sealed || mixed || !!files.length || !!snapshot || mixedParent)
  const canSchedule = onDevice ? !!onDeviceSchedule && (!sealed || !!review) : !!onSchedule
  const queue = !!onDeviceSchedule && !sealed && offlineNow
  const included = sealedFiles ? forward?.opened?.content.files : undefined
  const fileError = attachmentLimit(files, sealed, included)
  const unavailable =
    (parent && (parent.hidden || parent.request || parent.removed || parent.opened === null)) ||
    (forward && (forward.hidden || forward.request || forward.removed || !forward.opened))
  const problem =
    blocked ??
    (unavailable ? 'Open an available, accepted copy before sending.' : null) ??
    fileError ??
    (count > 50 ? 'A letter can go to at most 50 people.' : null) ??
    (selection && selection.quotes.length > 200 ? 'Forward up to 200 messages at a time.' : null)
  const errorLine =
    problem ??
    error ??
    (autosave.failed
      ? 'Could not save this draft. Check for another copy or try saving again before closing.'
      : null)

  useEffect(() => {
    if (initial?.parent && !saved) messageInput.current?.focus()
    else toInput.current?.focus()
  }, [initial?.parent, saved])
  useEffect(() => {
    if (errorLine || review) notice.current?.scrollIntoView?.({ block: 'nearest' })
  }, [errorLine, review])

  const changed = () => {
    fail(null)
    setReview(null)
    setEdited(true)
  }
  const update = (field: keyof typeof form, value: string) => {
    changed()
    setForm(current => ({ ...current, [field]: value }))
  }
  const reveal = (field: 'cc' | 'bcc', both = false) => {
    const active = document.activeElement
    setCopies(current => (both ? { cc: true, bcc: true } : { ...current, [field]: true }))
    clock.frame(() => {
      if (document.activeElement === active) inputs[field].current?.focus()
    })
  }
  const move = (target: Field, source: AddressMove) => {
    if (busy || target === source.field) return
    const from = addressTokens(form[source.field])
    if (from[source.index] !== source.raw) return
    from.splice(source.index, 1)
    changed()
    setForm({
      ...form,
      [source.field]: accountText(from),
      [target]: [...addressTokens(form[target]), source.raw, ''].join(', '),
    })
  }
  const setContacts = (field: Field, values: string[]) => {
    if (values.length && canDraft && !autosave.clear()) {
      fail('Could not clear the saved draft. Check it before adding a peer.')
      return false
    }
    changed()
    setPeers({ ...peers, [field]: values })
    return true
  }
  const addFiles = (added: File[]) => {
    if (!added.length || busy || prompt || scheduleOpen) return
    if (!canAttach) return fail('New attachments are unavailable for this letter.')
    if (fileBlock) return fail(fileBlock)
    const next = [...files, ...added]
    const over = attachmentLimit(next, sealed, included)
    if (over) return fail(over)
    fail(null)
    setReview(null)
    setFiles(next)
  }

  const close = () => {
    if (busy || prompt || scheduleOpen) return
    if (canDraft && !autosave.flush()) return
    if (reschedule !== undefined && edited) setPrompt('scheduled')
    else if (files.length && canDraft && (edited || saved)) setPrompt('files')
    else if ((!canDraft && (edited || review || sealedFiles)) || files.length) setPrompt('close')
    else onClose?.()
  }
  const confirm = () => {
    if (prompt === 'discard' && !autosave.clear()) return false
    if (prompt === 'plain') {
      changed()
      setLocked(false)
    } else onClose?.()
    setPrompt(null)
    return true
  }
  const toggleSeal = () => {
    if (sealed) return setPrompt('plain')
    const over = attachmentLimit(files, true)
    if (over) return fail(over)
    if (!autosave.clear()) return fail('Could not clear the unencrypted draft.')
    setLocked(true)
    setReview(null)
    if (saved || files.length) setEdited(true)
    fail(null)
  }
  const peerChoices = Array.from(new Set(carriers.flatMap(c => c.contacts.map(p => address(p.ik)))))
  const picker = (field: Field) => {
    if (
      sealed ||
      reschedule !== undefined ||
      (parent && !parent.mixedSalt) ||
      (!peerChoices.length && !peers[field].length)
    )
      return null
    const available = peerChoices.filter(a => !selected.includes(a))
    return (
      <Row gap="2xs" wrap>
        {peers[field].map(addr => {
          const value = contactLabel(addr, carriers)
          return (
            <InputChip
              key={addr}
              remove={{
                label: labelWith`Remove ${say(value)}`,
                run: () =>
                  setContacts(
                    field,
                    peers[field].filter(p => p !== addr)
                  ),
              }}
            >
              <Name of={value} />
            </InputChip>
          )
        })}
        {!!available.length && (
          <Select
            fill
            labelShown={false}
            label={field === 'to' ? 'P2P · To' : field === 'cc' ? 'P2P · Cc' : 'P2P · Bcc'}
            value=""
            onChange={e => {
              const chosen = available[Number(e.target.value) - 1]
              if (chosen) setContacts(field, [...peers[field], chosen])
            }}
          >
            <option value="">Add a P2P contact</option>
            {available.map((addr, i) => (
              <option key={addr} value={i + 1}>
                {say(contactLabel(addr, carriers), 'Contact ' + (i + 1))}
                {!say.hiding && ' · ' + peerIdOf(addr).slice(0, 7)}
              </option>
            ))}
          </Select>
        )}
      </Row>
    )
  }

  const recipientField = (field: Field) => (
    <ComposeRecipients
      field={field}
      value={form[field]}
      input={inputs[field]}
      error={errors[field]}
      excluded={addresses}
      host={host}
      hint={id + '-hint'}
      change={value => update(field, value)}
      next={() => subjectInput.current?.focus()}
      dragging={dragging}
      move={move}
      action={
        field === 'to' && (
          <Row gap="xs" wrap justify="end" place="ml-auto" look="empty:hidden">
            {count >= 45 && (
              <span className="text-xs tabular-nums text-on-surface-variant">{count} / 50</span>
            )}
            {(!hasCc || !hasBcc) && (
              <Button
                aria-expanded={copies.cc && copies.bcc}
                onClick={() => {
                  if (copies.cc && copies.bcc) setCopies({ cc: hasCc, bcc: hasBcc })
                  else reveal(copies.cc ? 'bcc' : 'cc', true)
                }}
              >
                {copies.cc && copies.bcc ? 'Hide ' : ''}
                {copyLabel}
              </Button>
            )}
          </Row>
        )
      }
    >
      {picker(field)}
    </ComposeRecipients>
  )

  const ready = () => {
    if (busy || prompt || scheduleOpen || scheduling.current) return false
    if (problem) {
      notice.current?.scrollIntoView?.({ block: 'nearest' })
      return false
    }
    if (invalid || !count) {
      const field = errors.cc && !errors.to ? 'cc' : errors.bcc && !errors.to ? 'bcc' : 'to'
      inputs[field].current?.focus()
      fail(invalid ?? 'Add at least one recipient.')
      return false
    }
    return true
  }

  const submit = (later = false) => {
    if (!ready()) return
    if (reschedule !== undefined || later) {
      if (canSchedule) setScheduleOpen(true)
      else
        fail(
          sealed && !review
            ? 'Review encryption before scheduling.'
            : 'Scheduling is unavailable for this letter.'
        )
      return
    }
    if (!onSend) return
    void run(async () => {
      if (sealed && !review) {
        if (!mail || parent?.opened === null || (forward && !forward.opened))
          throw new Error('Open the sealed letter on an approved device first.')
        setReview(
          await mail.prepare(
            draft,
            files,
            parent?.opened ?? undefined,
            forward?.opened ?? undefined,
            includeForwardFiles
          )
        )
        clock.frame(() => submitButton.current?.focus({ preventScroll: true }))
        return
      }
      if (onDeviceSchedule && !sealed && offline()) {
        onDeviceSchedule(draft, clock.now(), undefined, files, selection)
      } else {
        const book = connections(owner)
        await onSend(draft, review ?? undefined, sealed ? undefined : files, selection)
        for (const host of destinations) book.outbox({ host })
      }
      autosave.finish()
      onClose?.()
    })
  }
  return (
    <>
      {prompt && (
        <ComposeConfirmation prompt={prompt} cancel={() => setPrompt(null)} confirm={confirm} />
      )}
      {scheduleOpen && canSchedule && (
        <PickTimeDialog
          title="Schedule letter"
          confirm="Schedule"
          previous={reschedule ?? undefined}
          verb="Sends"
          note={
            onDevice
              ? 'Keep this tab open and signed in. Closing it cancels delivery. If offline, sealed letters expire after four minutes and other letters after one day.'
              : 'The instance sends this letter even if you are offline.'
          }
          onPick={async at => {
            if (scheduling.current) return null
            const line = letterBlock(
              owner.store.getState(),
              destinations.length > 0,
              !!files.length || includeForwardFiles
            )
            if (line) return line
            scheduling.current = true
            try {
              if (onDevice && onDeviceSchedule) {
                if (sealed && (!review || !mail)) return 'Review the sealed letter first.'
                const ready =
                  sealed && review && mail
                    ? await mail.prepare(
                        draft,
                        files,
                        parent?.opened ?? undefined,
                        forward?.opened ?? undefined,
                        includeForwardFiles,
                        { at, confirmation: review.confirmation }
                      )
                    : undefined
                onDeviceSchedule(draft, at, ready, sealed ? undefined : files, selection)
              } else if (onSchedule) {
                // Retrying after a lost response must address the same draft.
                scheduleId.current ??= randomHex(16)
                await onSchedule(draft, at, scheduleId.current)
              } else return 'Scheduling is unavailable.'
              setScheduleOpen(false)
              autosave.finish()
              onClose?.()
              return null
            } catch (e) {
              return errorText(e)
            } finally {
              scheduling.current = false
            }
          }}
          onClose={() => {
            if (!scheduling.current) setScheduleOpen(false)
          }}
        />
      )}
      <Surface
        as="form"
        data-letter-composer=""
        data-letter-scroll=""
        aria-label={title}
        aria-busy={busy || undefined}
        tone="plain"
        radius="none"
        pad="none"
        place="min-h-0 min-w-0 flex-1"
        look="@container"
        onKeyDown={event => {
          if (event.defaultPrevented || composing(event) || prompt || scheduleOpen) return
          const key = event.key.toLowerCase()
          const command = (event.ctrlKey || event.metaKey) && !event.altKey
          if (event.key === 'Escape' && onClose) {
            event.preventDefault()
            event.stopPropagation()
            close()
          } else if (command && event.key === 'Enter') {
            event.preventDefault()
            event.stopPropagation()
            if (!event.repeat) submit(laterKey(event))
          } else if (command && key === 's' && !event.shiftKey) {
            event.preventDefault()
            event.stopPropagation()
            if (!busy && canDraft) autosave.flush()
            else if (!busy) fail('This letter stays in memory and can’t be saved as a plain draft.')
          } else if (command && event.shiftKey && (key === 'b' || key === 'c')) {
            event.preventDefault()
            event.stopPropagation()
            if (!busy) reveal(key === 'b' ? 'bcc' : 'cc')
          }
        }}
        onSubmit={event => {
          event.preventDefault()
          submit()
        }}
        onDragOver={event => {
          if (!event.dataTransfer.types.includes('Files')) return
          event.preventDefault()
          const allowed = canAttach && !fileBlock && !busy
          event.dataTransfer.dropEffect = allowed ? 'copy' : 'none'
          setDropping(allowed)
        }}
        onDragLeave={event => {
          if (!(
            event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget)
          ))
            setDropping(false)
        }}
        onDrop={event => {
          if (!event.dataTransfer.types.includes('Files')) return
          event.preventDefault()
          setDropping(false)
          addFiles(Array.from(event.dataTransfer.files))
        }}
        onPaste={event => {
          if (!event.clipboardData.files.length) return
          event.preventDefault()
          addFiles(Array.from(event.clipboardData.files))
        }}
      >
        <Stack gap="none" place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain">
          <Surface
            as="header"
            tone="plain"
            pad="sm"
            inset="bar"
            radius="none"
            border="bottom"
            place="shrink-0"
          >
            <Row gap="sm" wrap place="mx-auto w-full max-w-4xl">
              <Stack gap="3xs" place="min-w-0 grow basis-32">
                <h2 className="text-lg font-semibold wrap-anywhere">{title}</h2>
                <span className="truncate text-sm text-on-surface-variant">
                  From <Name of={personCalled(`${account}@${host}`, null, true)} />
                </span>
              </Stack>
              <Row gap="xs" place="ml-auto">
                <span role="status" className="text-xs text-on-surface-variant">
                  {autosave.saved && (
                    <Row as="span" gap="2xs">
                      <Check size={14} aria-hidden className="shrink-0" />
                      <span className="sr-only @md:not-sr-only">Draft saved in this tab</span>
                    </Row>
                  )}
                </span>
                {autosave.dirty && (
                  <IconButton
                    icon={Save}
                    label="Save draft"
                    tooltip="Save draft in this tab (Ctrl or Cmd + S)"
                    disabled={busy}
                    onClick={autosave.flush}
                  />
                )}
                {onClose && (
                  <IconButton
                    data-letter-compose-close=""
                    icon={X}
                    label="Close composer"
                    tooltip={canDraft ? 'Close and keep draft text (Esc)' : 'Close composer (Esc)'}
                    disabled={busy}
                    onClick={close}
                  />
                )}
              </Row>
            </Row>
          </Surface>
          <Surface
            pad="sm"
            radius="none"
            tone={dropping ? 'secondary' : 'plain'}
            gap="sm"
            place="mx-auto w-full min-w-0 max-w-4xl flex-auto"
          >
            <Stack as="fieldset" disabled={busy} gap="sm" place="min-w-0 flex-auto">
              {forwardAsText && (
                <p className="text-sm text-on-surface-variant">
                  Only the subject and text were copied. Choose new recipients. This copy stays in
                  memory.
                </p>
              )}
              {reschedule !== undefined && (
                <p className="text-sm text-on-surface-variant">
                  {reschedule === null
                    ? 'This letter was not sent. Schedule it again to retry.'
                    : 'The original stays scheduled for ' +
                      whenText(reschedule, clock.now()) +
                      ' until you save your changes.'}
                  {initial?.parent && ' This is a reply. New recipients may see earlier messages.'}
                </p>
              )}
              <Stack gap="xs">
                {recipientField('to')}
                {(copies.cc || copies.bcc) && (
                  <Row gap="sm" align="start" wrap>
                    {copies.cc && (
                      <Stack gap="none" place="min-w-0 max-w-full grow basis-64">
                        {recipientField('cc')}
                      </Stack>
                    )}
                    {copies.bcc && (
                      <Stack gap="none" place="min-w-0 max-w-full grow basis-64">
                        {recipientField('bcc')}
                      </Stack>
                    )}
                  </Row>
                )}
                <p id={id + '-hint'} className="text-xs text-on-surface-variant">
                  Type @ for suggestions or separate names with commas.
                  {copies.bcc && ' Bcc names are hidden from other recipients.'}
                  {destinations.length > 0 && ' Other instances don’t confirm addresses.'}
                </p>
                {parent?.via === 'author' &&
                  !!initial?.offerBcc?.length &&
                  !form.bcc &&
                  !peers.bcc.length && (
                    <Button
                      place="self-start max-w-full"
                      onClick={() => {
                        if (setContacts('bcc', initial.offerBcc?.filter(peerIdOf) ?? [])) {
                          update('bcc', accountText(initial.offerBcc))
                          reveal('bcc')
                        }
                      }}
                    >
                      Add previous Bcc recipients ({initial.offerBcc.length})
                    </Button>
                  )}
                {!!initial?.dropped?.length && (
                  <p role="status" className="text-sm">
                    Some P2P contacts couldn’t be reached from this account and were left out. Check
                    the recipients.
                  </p>
                )}
                {parent?.via === 'bcc' && (
                  <p className="text-sm font-medium">
                    You received a blind copy. Adding recipients can reveal that you received it.
                  </p>
                )}
                {parent?.via === 'chain' && (
                  <p className="text-sm font-medium">
                    You weren’t on this earlier message. A reply will show you received a copy.
                  </p>
                )}
                {parent && !invalid && getsChain(parent, account, draft).length > 0 && (
                  <p className="text-sm text-on-surface-variant">
                    New recipients may see earlier messages in this conversation.
                  </p>
                )}
                {mixed && (
                  <p className="text-sm text-on-surface-variant">
                    {carrier ? (
                      <>
                        Carried by <Name of={p2pName(carrier.name, true)} /> with your account
                        badge.{' '}
                      </>
                    ) : (
                      'Open an identity with a confirmed account badge. '
                    )}
                    Your contacts see that link. The instance sees per-letter codes and may
                    recognize keys it already knows. Peer delivery waits up to 30 days for you both
                    to be online. Only the sender can deliver forwarded copies or Bcc. This draft
                    stays in memory.
                  </p>
                )}
                {!blocked &&
                  settled
                    .filter(host => destinations.includes(host))
                    .map(host => <HostChip key={host} host={host} context="letters" />)}
              </Stack>
              <TextField
                ref={subjectInput}
                label="Subject"
                value={form.subject}
                placeholder="What’s this about?"
                autoComplete="off"
                enterKeyHint="next"
                maxLength={200}
                onChange={event => update('subject', event.target.value)}
                onKeyDown={event => {
                  if (
                    event.key === 'Enter' &&
                    !event.ctrlKey &&
                    !event.metaKey &&
                    !composing(event)
                  ) {
                    event.preventDefault()
                    messageInput.current?.focus()
                  }
                }}
              />
              <Stack gap="2xs" place="min-w-0 min-h-44 flex-auto">
                <Row gap="xs" justify="between" align="baseline" wrap>
                  <label className={fieldLabelLook} htmlFor={id + '-message'}>
                    Message
                  </label>
                  {form.body.length >= 18000 && (
                    <span className="text-xs tabular-nums text-on-surface-variant">
                      {form.body.length.toLocaleString()} / 20,000
                    </span>
                  )}
                </Row>
                <TextArea
                  ref={messageInput}
                  id={id + '-message'}
                  label="Message"
                  labelShown={false}
                  value={form.body}
                  placeholder={
                    forwarding
                      ? 'Add a note…'
                      : initial?.parent
                        ? 'Write your reply…'
                        : 'Write your letter…'
                  }
                  onChange={event => update('body', event.target.value)}
                  textSize="base"
                  resize="y"
                  rows={7}
                  maxLength={20000}
                />
              </Stack>
              <Stack gap="xs" look="empty:hidden">
                {(canAttach || canSeal) && (
                  <Row wrap gap="xs">
                    {canAttach && (
                      <>
                        <AttachFiles sealed={sealed} disabled={!!fileBlock} add={addFiles} />
                        <LetterRecorder
                          key={key}
                          mode={sealed ? 'sealed' : 'hosted'}
                          files={files}
                          included={included}
                          disabled={busy || !!prompt || scheduleOpen || !!blocked}
                          add={addFiles}
                        />
                      </>
                    )}
                    {canSeal && (
                      <Button
                        icon={LockKeyhole}
                        variant={sealed ? 'tonal' : 'text'}
                        aria-pressed={sealed}
                        onClick={toggleSeal}
                      >
                        {sealed ? 'Switch to plain letter' : 'Seal this letter'}
                      </Button>
                    )}
                  </Row>
                )}
                {canAttach && (fileBlock || dropping || sealed || files.length > 0) && (
                  <p className="text-xs text-on-surface-variant">
                    {fileBlock ??
                      (dropping
                        ? 'Drop files to attach them.'
                        : sealed
                          ? 'Up to 10 files, 1 MiB after padding.'
                          : 'Drop or paste up to 10 files, 25 MiB total.')}
                    {!!files.length && canDraft && ' Only text and recipients are saved in drafts.'}
                  </p>
                )}
                <AttachedFiles
                  files={files}
                  remove={index => {
                    setFiles(current => current.filter((_, i) => i !== index))
                    setReview(null)
                    fail(null)
                  }}
                />
              </Stack>
              {sealed && (
                <Surface tone="secondary" pad="sm" gap="xs">
                  <Row gap="xs">
                    <LockKeyhole aria-hidden size={16} className="shrink-0" />
                    <strong>Sealed letter</strong>
                  </Row>
                  <p className="text-xs">
                    Recipients, times and padded sizes remain visible. No server search, previews or
                    content rules. A stolen Letter key can open old mail. This draft stays in memory
                    until you close it.
                  </p>
                  {forward && (
                    <p className="text-xs">
                      Shares a copy of the selected message without earlier messages or recipients.
                    </p>
                  )}
                  {!!forward?.opened?.content.files.length && (
                    <CheckRow
                      label="Include files from the selected message"
                      checked={includeForwardFiles}
                      disabled={!!fileBlock && !includeForwardFiles}
                      onChange={checked => {
                        setSealedFiles(checked)
                        setReview(null)
                        fail(null)
                      }}
                    />
                  )}
                  {destinations.length > 0 && (
                    <p className="text-xs">
                      Keys from other instances come through your instance the first time. Verify
                      recipients before sending sensitive information.
                    </p>
                  )}
                  {mail && !review && <LetterKeySetup mail={mail} />}
                </Surface>
              )}
              {preview && <ForwardPreview state={preview} filesAllowed={!fileBlock} />}
            </Stack>
            <Stack gap="xs" ref={notice} place="min-w-0" look="empty:hidden">
              {review && (
                <Surface
                  tone={review.unverified.length ? 'secondary' : 'low'}
                  pad="sm"
                  radius="lg"
                  role="status"
                  gap="xs"
                  look="wrap-anywhere"
                >
                  <strong className="text-sm">
                    {review.unverified.length
                      ? 'Check unverified encryption keys before sending'
                      : 'Recipient encryption keys verified.'}
                  </strong>
                  {review.unverified.map(address => (
                    <Name key={address} of={personCalled(address)} />
                  ))}
                  <span className="text-xs">
                    Changing recipients, text or files requires a new review.
                  </span>
                </Surface>
              )}
              {queue && (
                <p className="text-sm text-on-surface-variant">
                  Offline. Sending queues this letter until you reconnect. Keep this tab open and
                  signed in.
                </p>
              )}
              <FieldError message={errorLine} />
            </Stack>
          </Surface>
        </Stack>
        <Surface
          as="footer"
          pad="sm"
          tone="plain"
          radius="none"
          border="top"
          gap="xs"
          safe="bottom"
          place="shrink-0"
        >
          <Row gap="xs" place="mx-auto w-full max-w-4xl">
            <Row gap="xs" wrap place="flex-1">
              {reschedule === undefined && onSend && (
                <Button
                  ref={submitButton}
                  type="submit"
                  variant="filled"
                  size="md"
                  icon={sealed && !review ? LockKeyhole : Send}
                  busy={busy}
                  aria-keyshortcuts="Control+Enter Meta+Enter"
                  title="Ctrl or Cmd + Enter"
                  disabled={!!problem}
                  place="max-w-full"
                >
                  {sealed
                    ? review
                      ? 'Send sealed letter'
                      : 'Review encryption'
                    : queue
                      ? 'Queue letter'
                      : 'Send'}
                </Button>
              )}
              {canSchedule && (
                <Button
                  icon={CalendarClock}
                  size="md"
                  variant={reschedule !== undefined ? 'filled' : 'text'}
                  disabled={busy || !!problem}
                  place="max-w-full"
                  aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"
                  title="Ctrl or Cmd + Shift + Enter"
                  onClick={() => submit(true)}
                >
                  {reschedule !== undefined ? 'Save and schedule' : 'Send later'}
                </Button>
              )}
            </Row>
            {onClose && reschedule === undefined && (edited || saved || files.length > 0) && (
              <IconButton
                place="ml-auto"
                icon={Trash2}
                tone="danger"
                label="Discard draft"
                disabled={busy}
                onClick={() => setPrompt(canDraft ? 'discard' : 'close')}
              />
            )}
          </Row>
        </Surface>
      </Surface>
    </>
  )
}
