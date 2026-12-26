'use client'

import { useEffect, useMemo, useRef, useState } from 'react'
import { Send, Trash2, X } from 'lucide-react'
import { Button, IconButton, TextArea, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { FieldError } from '../ui'
import { useClock } from '../../lib/client/react'
import { addressTokens, hostedAddresses, letterHost } from '../../lib/letters/address'
import { getsChain, type ReplyMode } from '../../lib/letters/compose'
import {
  deleteDraft,
  draftKey,
  loadDraft,
  saveDraft,
  type StorageLike,
} from '../../lib/letters/drafts'
import type { LetterDraft, LetterNode } from '../../lib/letters/types'
import { personCalled } from '../../lib/names'

export interface LetterComposerProps {
  account: string
  home: string
  draftId: string
  storage: StorageLike
  initial?: Partial<LetterDraft>
  parent?: LetterNode
  mode?: ReplyMode
  onSend: (draft: LetterDraft) => Promise<void>
  onClose?: () => void
}

const fields = (draft: Partial<LetterDraft>) => ({
  to: draft.to?.join(', ') ?? '',
  cc: draft.cc?.join(', ') ?? '',
  bcc: draft.bcc?.join(', ') ?? '',
  subject: draft.subject ?? '',
  body: draft.body ?? '',
})

export function LetterComposer({
  account,
  home,
  draftId,
  storage,
  initial,
  parent,
  mode,
  onSend,
  onClose,
}: LetterComposerProps) {
  const clock = useClock()
  const key = draftKey(home, account, draftId)
  const [saved] = useState(() => loadDraft(storage, key))
  const [form, setForm] = useState(() => fields(saved ?? initial ?? {}))
  const [copies, setCopies] = useState(!!(form.cc || form.bcc))
  const [savedForm, setSavedForm] = useState(saved ? form : null)
  const [edited, setEdited] = useState(false)
  const [saveFailed, setSaveFailed] = useState(false)
  const [discarding, setDiscarding] = useState(false)
  const { busy, error, run, fail } = useAction()
  const toInput = useRef<HTMLInputElement>(null)
  const messageInput = useRef<HTMLTextAreaElement>(null)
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
    to: recipients.to.values,
    cc: recipients.cc.values,
    bcc: recipients.bcc.values,
    subject: form.subject,
    body: form.body,
    parent: initial?.parent,
    cid: initial?.cid,
  }
  const invalid = recipients.to.error ?? recipients.cc.error ?? recipients.bcc.error
  const count = draft.to.length + draft.cc.length + draft.bcc.length
  const title = mode === 'all' ? 'Reply all' : initial?.parent ? 'Reply' : 'New letter'
  const update = (field: keyof typeof form, value: string) => {
    fail(null)
    setEdited(true)
    setDiscarding(false)
    setForm(current => ({ ...current, [field]: value }))
  }

  useEffect(() => {
    if (initial?.parent && !saved) messageInput.current?.focus()
    else toInput.current?.focus()
  }, [initial?.parent, saved])

  // Keep partial addresses in the draft. Only sending normalizes and validates recipients.
  // Closing the inbox or switching tabs also flushes the last edit before the timer fires.
  const pending = useRef<(() => boolean) | null>(null)
  useEffect(() => {
    if (!edited || savedForm === form) return
    const write = () =>
      saveDraft(
        storage,
        key,
        {
          ...form,
          to: addressTokens(form.to),
          cc: addressTokens(form.cc),
          bcc: addressTokens(form.bcc),
          parent: initial?.parent,
          cid: initial?.cid,
        },
        clock.now()
      )
    pending.current = write
    return clock.after(2000, () => {
      if (pending.current !== write) return
      const ok = write()
      setSaveFailed(!ok)
      if (ok) {
        pending.current = null
        setSavedForm(form)
      }
    })
  }, [clock, storage, key, form, edited, savedForm, initial?.parent, initial?.cid])
  useEffect(
    () => () => {
      pending.current?.()
    },
    []
  )

  const close = () => {
    if (busy) return
    if (pending.current && !pending.current()) {
      setSaveFailed(true)
      return
    }
    pending.current = null
    onClose?.()
  }
  const discard = () => {
    if (!deleteDraft(storage, key)) return fail('Could not discard this draft.')
    pending.current = null
    onClose?.()
  }
  const submit = () => {
    if (discarding) return
    if (invalid) return fail(invalid)
    if (!count) return fail('Add at least one recipient.')
    if (count > 50) return fail('A letter can go to at most 50 people.')
    void run(async () => {
      await onSend(draft)
      pending.current = null
      deleteDraft(storage, key)
      onClose?.()
    })
  }
  return (
    <Surface
      as="form"
      aria-label={title}
      tone="plain"
      radius="none"
      pad="md"
      gap="md"
      place="min-h-0 flex-1 overflow-y-auto"
      onKeyDown={e => {
        if (e.key !== 'Escape' || e.nativeEvent.isComposing || !onClose) return
        e.preventDefault()
        e.stopPropagation()
        if (discarding) setDiscarding(false)
        else close()
      }}
      onSubmit={e => {
        e.preventDefault()
        submit()
      }}
    >
      <Row gap="xs" justify="between">
        <Stack gap="3xs" place="min-w-0">
          <h2 className="text-lg font-semibold">{title}</h2>
          <span className="truncate text-xs text-on-surface-variant">
            From <Name of={personCalled(`${account}@${host}`, null, true)} />
          </span>
        </Stack>
        {onClose && <IconButton icon={X} label="Close composer" disabled={busy} onClick={close} />}
      </Row>
      <Stack gap="sm" as="fieldset" disabled={busy} place="min-w-0 shrink-0">
        <Stack gap="2xs">
          <Row gap="xs" align="end">
            <Stack gap="none" place="min-w-0 flex-1">
              <TextField
                ref={toInput}
                label="To"
                value={form.to}
                onChange={e => update('to', e.target.value)}
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                placeholder="Username or name@instance"
                wrong={!!recipients.to.error}
              />
            </Stack>
            {!copies && <Button onClick={() => setCopies(true)}>Cc / Bcc</Button>}
          </Row>
          <span className="text-xs text-on-surface-variant">Separate recipients with commas.</span>
        </Stack>
        {copies && (
          <>
            <TextField
              label="Cc"
              value={form.cc}
              wrong={!!recipients.cc.error}
              onChange={e => update('cc', e.target.value)}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
            />
            <TextField
              label="Bcc"
              value={form.bcc}
              wrong={!!recipients.bcc.error}
              onChange={e => update('bcc', e.target.value)}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              placeholder="Hidden from other recipients"
            />
          </>
        )}
        <TextField
          label="Subject"
          value={form.subject}
          onChange={e => update('subject', e.target.value)}
          maxLength={200}
        />
        <TextArea
          ref={messageInput}
          label="Message"
          value={form.body}
          onChange={e => update('body', e.target.value)}
          resize="y"
          grow={false}
          maxLength={20000}
          rows={5}
        />
      </Stack>
      {parent?.via === 'bcc' && (
        <p className="text-sm text-on-surface-variant">
          You received a blind copy. Adding recipients can reveal that you received it.
        </p>
      )}
      {parent?.via === 'chain' && (
        <p className="text-sm text-on-surface-variant">
          You weren’t on this earlier message. A reply will show you received a copy.
        </p>
      )}
      {parent && !invalid && getsChain(parent, account, draft).length > 0 && (
        <p className="text-sm text-on-surface-variant">
          New recipients may see earlier messages in this conversation.
        </p>
      )}
      <FieldError
        message={
          error ??
          (saveFailed ? 'This tab couldn’t save the draft. Keep it open or try again.' : null)
        }
      />
      <Row gap="xs" justify="between" wrap>
        {discarding ? (
          <>
            <Button onClick={() => setDiscarding(false)}>Keep editing</Button>
            <Button variant="danger" icon={Trash2} onClick={discard}>
              Discard draft
            </Button>
          </>
        ) : (
          <>
            <Row gap="xs">
              {(edited || saved) && onClose && (
                <IconButton
                  icon={Trash2}
                  label="Discard draft"
                  disabled={busy}
                  onClick={() => setDiscarding(true)}
                />
              )}
              <span role="status" className="text-xs text-on-surface-variant">
                {savedForm === form && !saveFailed ? 'Draft saved in this tab' : ''}
              </span>
            </Row>
            <Button type="submit" variant="filled" icon={Send} busy={busy}>
              Send
            </Button>
          </>
        )}
      </Row>
    </Surface>
  )
}
