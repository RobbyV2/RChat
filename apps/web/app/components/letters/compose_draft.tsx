'use client'

import { useCallback, useEffect, useRef, useState } from 'react'
import { Trash2 } from 'lucide-react'
import { useClock } from '../../lib/client/react'
import { addressTokens } from '../../lib/letters/address'
import {
  deleteDraft,
  loadDraft,
  saveDraft,
  unchangedDraft,
  type StorageLike,
  type StoredDraft,
} from '../../lib/letters/drafts'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Dialog, FieldError } from '../ui'

export interface ComposeFields {
  to: string
  cc: string
  bcc: string
  subject: string
  body: string
}

// One draft slot belongs to one login and one reply target. Never overwrite
// edits made in another open composer or delete a newer draft on send.
export function useComposeDraft({
  storage,
  slot,
  saved,
  form,
  active,
  edited,
  parent,
  cid,
}: {
  storage: StorageLike
  slot: string
  saved: StoredDraft | null
  form: ComposeFields
  active: boolean
  edited: boolean
  parent?: string
  cid?: string
}) {
  const clock = useClock()
  const last = useRef(saved)
  const [stored, setStored] = useState(saved ? form : null)
  const [failed, setFailed] = useState(false)
  const pending = useRef<(() => boolean) | null>(null)
  const dirty = active && edited && stored !== form
  const ownsSlot = useCallback(() => {
    if (last.current) {
      return !!unchangedDraft(storage, slot, last.current)
    }
    try {
      return storage.getItem(slot) === null
    } catch {
      return false
    }
  }, [storage, slot])
  const write = useCallback(() => {
    if (!dirty) return true
    const ok =
      ownsSlot() &&
      saveDraft(
        storage,
        slot,
        {
          subject: form.subject,
          body: form.body,
          to: addressTokens(form.to),
          cc: addressTokens(form.cc),
          bcc: addressTokens(form.bcc),
          parent,
          cid,
        },
        clock.now()
      )
    if (ok) last.current = loadDraft(storage, slot)
    return ok
  }, [dirty, ownsSlot, storage, slot, form, parent, cid, clock])
  const flush = useCallback(() => {
    const ok = write()
    setFailed(!ok)
    if (ok) {
      pending.current = null
      if (dirty) setStored(form)
    }
    return ok
  }, [write, dirty, form])
  useEffect(() => {
    pending.current = dirty ? write : null
    if (!dirty) return
    return clock.after(2000, () => {
      if (pending.current === write) flush()
    })
  }, [clock, dirty, write, flush])
  useEffect(
    () => () => {
      pending.current?.()
    },
    []
  )

  // Clear the old plain copy before enabling encryption or adding a peer.
  // Memory-only composers never touch a different, ordinary draft.
  const clear = () => {
    if (last.current && !deleteDraft(storage, slot, last.current)) return false
    last.current = null
    pending.current = null
    setFailed(false)
    setStored(null)
    return true
  }
  return {
    dirty,
    failed: active && failed,
    flush,
    clear,
    saved: active && stored === form && !failed,
    finish() {
      pending.current = null
      if (last.current) deleteDraft(storage, slot, last.current)
      last.current = null
    },
  }
}

export type ComposePrompt = 'discard' | 'close' | 'files' | 'scheduled' | 'plain'

const prompts = {
  discard: ['Discard draft?', 'The message and its saved draft will be deleted.', 'Discard draft'],
  close: [
    'Discard this letter?',
    'This draft is only in memory. Closing it will lose your changes.',
    'Discard letter',
  ],
  files: [
    'Close without attachments?',
    'The text and recipients stay in this tab. You’ll need to choose the files again.',
    'Close without files',
  ],
  scheduled: [
    'Discard changes?',
    'The original scheduled letter will stay unchanged.',
    'Discard changes',
  ],
  plain: [
    'Switch to a plain letter?',
    'This tab may save the text as a draft. Your instance and delivery instances can read a plain letter.',
    'Switch to plain letter',
  ],
}

export function ComposeConfirmation({
  prompt,
  cancel,
  confirm,
}: {
  prompt: ComposePrompt
  cancel: () => void
  confirm: () => boolean
}) {
  const [title, description, action] = prompts[prompt]
  const [failed, setFailed] = useState(false)
  return (
    <Dialog title={title} onClose={cancel} layer="confirm" compact>
      <Stack gap="md">
        <p className="text-sm">{description}</p>
        <FieldError
          message={
            failed
              ? 'The saved draft could not be removed. Keep editing and check the draft list.'
              : null
          }
        />
        <Row gap="xs" wrap justify="end">
          <Button autoFocus onClick={cancel}>
            {prompt === 'plain' ? 'Keep sealed' : 'Keep editing'}
          </Button>
          <Button
            variant={prompt === 'plain' || prompt === 'files' ? 'filled' : 'filled-danger'}
            icon={prompt === 'discard' || prompt === 'close' ? Trash2 : undefined}
            onClick={() => {
              if (!confirm()) setFailed(true)
            }}
          >
            {action}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
