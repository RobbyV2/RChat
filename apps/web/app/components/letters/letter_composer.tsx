'use client'

import { useEffect, useMemo, useState } from 'react'
import { Send, X } from 'lucide-react'
import { Button, IconButton, TextArea, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useClock } from '../../lib/client/react'
import { parseAddressList } from '../../lib/letters/address'
import {
  deleteDraft,
  draftKey,
  loadDraft,
  saveDraft,
  type StorageLike,
} from '../../lib/letters/drafts'
import type { LetterDraft } from '../../lib/letters/types'

export interface LetterComposerProps {
  account: string
  home: string
  draftId: string
  storage: StorageLike
  initial?: Partial<LetterDraft>
  onSend: (draft: LetterDraft) => Promise<void>
  onClose?: () => void
}

const listText = (values: readonly string[]) => values.join(', ')

export function LetterComposer({
  account,
  home,
  draftId,
  storage,
  initial,
  onSend,
  onClose,
}: LetterComposerProps) {
  const clock = useClock()
  const key = draftKey(home, account, draftId)
  const saved = useMemo(() => loadDraft(storage, key), [storage, key])
  const [toText, setToText] = useState(listText(saved?.to ?? initial?.to ?? []))
  const [ccText, setCcText] = useState(listText(saved?.cc ?? initial?.cc ?? []))
  const [bccText, setBccText] = useState(listText(saved?.bcc ?? initial?.bcc ?? []))
  const [subject, setSubject] = useState(saved?.subject ?? initial?.subject ?? '')
  const [body, setBody] = useState(saved?.body ?? initial?.body ?? '')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const to = useMemo(() => parseAddressList(toText, home), [toText, home])
  const cc = useMemo(() => parseAddressList(ccText, home), [ccText, home])
  const bcc = useMemo(() => parseAddressList(bccText, home), [bccText, home])
  const draft = useMemo<LetterDraft>(
    () => ({
      to: to.filter(x => x.valid).map(x => x.value),
      cc: cc.filter(x => x.valid).map(x => x.value),
      bcc: bcc.filter(x => x.valid).map(x => x.value),
      subject,
      body,
      parent: saved?.parent ?? initial?.parent,
      cid: saved?.cid ?? initial?.cid,
    }),
    [to, cc, bcc, subject, body, saved?.parent, saved?.cid, initial?.parent, initial?.cid]
  )

  useEffect(() => {
    const cancel = clock.after(2000, () => saveDraft(storage, key, draft, clock.now()))
    return cancel
  }, [clock, storage, key, draft])

  const invalid = [...to, ...cc, ...bcc].filter(x => !x.valid)
  const submit = async () => {
    if (!draft.to.length && !draft.cc.length && !draft.bcc.length) {
      setError('Add at least one recipient.')
      return
    }
    if (invalid.length) {
      setError('Fix the recipient addresses before sending.')
      return
    }
    setError(null)
    setBusy(true)
    try {
      await onSend(draft)
      deleteDraft(storage, key)
      onClose?.()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The letter could not be sent.')
    } finally {
      setBusy(false)
    }
  }

  return (
    <Surface
      as="form"
      tone="high"
      radius="lg"
      pad="lg"
      gap="md"
      onSubmit={e => {
        e.preventDefault()
        void submit()
      }}
    >
      <Row gap="sm" justify="between">
        <span className="text-lg font-medium">New letter</span>
        {onClose && <IconButton icon={X} label="Close composer" onClick={onClose} />}
      </Row>
      <Stack gap="sm">
        <TextField
          label="To"
          value={toText}
          onChange={e => setToText(e.target.value)}
          autoComplete="off"
        />
        <TextField
          label="CC"
          value={ccText}
          onChange={e => setCcText(e.target.value)}
          autoComplete="off"
        />
        <TextField
          label="BCC"
          value={bccText}
          onChange={e => setBccText(e.target.value)}
          autoComplete="off"
        />
        <TextField
          label="Subject"
          value={subject}
          onChange={e => setSubject(e.target.value)}
          maxLength={200}
        />
        <TextArea
          label="Message"
          value={body}
          onChange={e => setBody(e.target.value)}
          resize="y"
          rows={8}
        />
      </Stack>
      {invalid.length > 0 && (
        <span className="text-sm text-error" role="alert">
          {invalid.map(x => x.error).join(' ')}
        </span>
      )}
      {error && (
        <span className="text-sm text-error" role="alert">
          {error}
        </span>
      )}
      <Row gap="sm" justify="end">
        <Button type="submit" icon={Send} busy={busy}>
          Send
        </Button>
      </Row>
    </Surface>
  )
}
