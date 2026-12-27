'use client'

import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { ArrowLeft, FilePenLine, RefreshCw, Trash2 } from 'lucide-react'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import { tooltipText } from '../../lib/controls'
import {
  deleteDraft,
  draftKey,
  draftRevision,
  listDrafts,
  matchesDraft,
  unchangedDraft,
  type StorageLike,
  type StoredDraft,
} from '../../lib/letters/drafts'
import { nextLetter } from '../../lib/letters/mail_folders'
import { canOpenLetters } from '../../lib/letters/navigation'
import { personCalled } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import { formatStamp, fullTime } from '../../lib/timestamps'
import { Button, IconButton, ListRow, TextField } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { Name } from '../name'
import { FieldError, Masked } from '../ui'

interface Props {
  account: string
  home: string
  storage: StorageLike
  onResume: (draftId: string, draft: StoredDraft) => void
  onClose: () => void
  onChange?: () => void
  busy?: boolean
}

export function LetterDrafts(props: Props) {
  const owner = useAccount()
  const allowed = useStore(s => s.me?.username === props.account && canOpenLetters(s))
  const session = props.storage.draftSession
  if (
    !allowed ||
    owner.conn.origin !== props.home ||
    (session && (session.aborted || session !== owner.lifetime.sessionMark()))
  )
    return null
  return <DraftList key={draftKey(props.home, props.account, String(owner.renderKey))} {...props} />
}

function DraftList({ account, home, storage, onClose, onResume, onChange, busy }: Props) {
  const owner = useAccount()
  const session = owner.lifetime.sessionMark()
  const [ended, setEnded] = useState(false)
  const revision = useLive(draftRevision(storage))
  const [version, setVersion] = useState(0)
  const [query, setQuery] = useState('')
  const [confirm, setConfirm] = useState<StoredDraft | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState('')
  const heading = useRef<HTMLHeadingElement>(null)
  const search = useRef<HTMLInputElement>(null)
  const keep = useRef<HTMLButtonElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const buttons = useRef<(HTMLButtonElement | null)[]>([])
  const focusAfter = useRef<number | null>(null)
  const title = useId()
  const now = useClock().now()
  const today = new Date(now).toDateString()
  const { rows, incomplete } = useMemo(
    () => listDrafts(storage, home, account),
    [storage, home, account, revision, version]
  )
  const visible = rows.filter(({ draft }) => matchesDraft(draft, query))

  useEffect(() => {
    heading.current?.focus()
    const end = () => setEnded(true)
    session.addEventListener('abort', end)
    return () => session.removeEventListener('abort', end)
  }, [session])

  useEffect(() => {
    if (confirm) keep.current?.focus()
    else if (focusAfter.current !== null) {
      const index = Math.min(focusAfter.current, visible.length - 1)
      const target = buttons.current[index] ?? search.current ?? heading.current
      target?.focus()
      focusAfter.current = null
    }
  }, [confirm, version, visible.length])

  if (ended || session.aborted) return null

  const available = () => {
    const state = owner.store.getState()
    return (
      !busy &&
      !session.aborted &&
      owner.conn.origin === home &&
      state.me?.username === account &&
      canOpenLetters(state)
    )
  }
  const refresh = (index: number, problem: string | null = null) => {
    setConfirm(null)
    setError(problem)
    setNotice('')
    focusAfter.current = index
    setVersion(v => v + 1)
    onChange?.()
  }
  const cancel = () => {
    setConfirm(null)
    trigger.current?.focus()
  }
  const clearSearch = () => {
    setQuery('')
    search.current?.focus()
  }

  return (
    <Inset
      as="section"
      aria-labelledby={title}
      pad="sm"
      gap="sm"
      safe="bottom"
      place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
      onKeyDown={event => {
        if (
          event.defaultPrevented ||
          event.nativeEvent.isComposing ||
          event.key !== 'Escape' ||
          event.ctrlKey ||
          event.metaKey ||
          event.altKey ||
          event.shiftKey
        )
          return
        event.preventDefault()
        event.stopPropagation()
        if (confirm) cancel()
        else if (query) clearSearch()
        else onClose()
      }}
    >
      <Row as="header" gap="xs" wrap>
        <IconButton
          icon={ArrowLeft}
          label="Back to letters"
          data-letter-drafts-back=""
          onClick={onClose}
        />
        <h2
          ref={heading}
          id={title}
          tabIndex={-1}
          className="min-w-0 flex-1 font-semibold wrap-anywhere"
        >
          Drafts
        </h2>
        <IconButton
          icon={RefreshCw}
          label="Refresh drafts"
          disabled={busy}
          onClick={() => refresh(0)}
        />
      </Row>
      <p className="text-sm text-on-surface-variant">
        Plain letters and replies stay here until you reload this tab or sign out. Reselect files
        when you resume.
      </p>
      {rows.length > 0 && (
        <TextField
          ref={search}
          type="search"
          label="Search drafts by subject, To or Cc"
          labelShown={false}
          placeholder="Search drafts"
          autoComplete="off"
          spellCheck={false}
          value={query}
          onChange={event => {
            setQuery(event.target.value)
            setConfirm(null)
            setNotice('')
          }}
        />
      )}
      <FieldError
        message={
          error ?? (incomplete ? 'Some drafts couldn’t be read. Try refreshing drafts.' : null)
        }
      />
      {busy ? (
        <p role="status" className="text-sm text-on-surface-variant">
          Opening the original conversation…
        </p>
      ) : (
        notice && (
          <p role="status" className="text-sm text-primary">
            {notice}
          </p>
        )
      )}
      {visible.length === 0 ? (
        (rows.length > 0 || !incomplete) && (
          <Inset pad="lg" gap="sm" align="center">
            <FilePenLine aria-hidden size={28} className="text-on-surface-variant" />
            <p role="status" className="text-center text-sm text-on-surface-variant wrap-anywhere">
              {rows.length
                ? 'No drafts match your search.'
                : 'No drafts yet. Close a plain letter while writing to save it here.'}
            </p>
            {rows.length > 0 && <Button onClick={clearSearch}>Clear search</Button>}
          </Inset>
        )
      ) : (
        <Stack as="ul" gap="none" divided aria-label="Saved drafts" aria-busy={busy}>
          {visible.map(({ draftId, draft }, i) => {
            const confirming = confirm === draft
            const subject = title + '-subject-' + i
            const mode = !draft.parent
              ? 'New letter'
              : draftId.startsWith('all:')
                ? 'Reply all'
                : 'Reply'
            const date = new Date(draft.updatedAt)
            return (
              <Stack as="li" key={draftId} gap="xs" place="min-w-0">
                <Row gap="2xs">
                  <ListRow
                    ref={element => {
                      buttons.current[i] = element
                    }}
                    place="flex-1"
                    data-letter-draft={draftId}
                    disabled={busy}
                    label={
                      <span className="font-medium">
                        <span className="sr-only">Resume draft </span>
                        <span id={subject} dir="auto">
                          <Masked text={draft.subject.trim() || '(No subject)'} own />
                        </span>
                      </span>
                    }
                    description={
                      <Stack as="span" gap="2xs">
                        <RecipientLine draft={draft} />
                        <Row as="span" gap="xs" wrap>
                          <span className="text-primary">{mode}</span>
                          <time
                            className="max-w-full truncate tabular-nums"
                            dateTime={date.toISOString()}
                            {...tooltipText(fullTime(draft.updatedAt))}
                          >
                            <span className="sr-only">Saved </span>
                            {formatStamp(
                              draft.updatedAt,
                              date.toDateString() === today ? 't' : 'd',
                              now
                            )}
                          </time>
                        </Row>
                      </Stack>
                    }
                    onKeyDown={event => {
                      const next = nextLetter(event, i, visible.length, 8)
                      if (next === null || event.nativeEvent.isComposing) return
                      event.preventDefault()
                      event.stopPropagation()
                      buttons.current[next]?.focus()
                    }}
                    onClick={() => {
                      if (!available()) return
                      const current = unchangedDraft(
                        storage,
                        draftKey(home, account, draftId),
                        draft
                      )
                      if (!current)
                        return refresh(
                          i,
                          'This draft changed or is no longer available. Check the refreshed list.'
                        )
                      setConfirm(null)
                      setError(null)
                      setNotice('')
                      onResume(draftId, current)
                    }}
                  />
                  <IconButton
                    label="Delete draft"
                    tone="danger"
                    icon={Trash2}
                    aria-describedby={subject}
                    aria-expanded={confirming}
                    disabled={busy}
                    onClick={event => {
                      if (confirming) return cancel()
                      trigger.current = event.currentTarget
                      setError(null)
                      setNotice('')
                      setConfirm(draft)
                    }}
                  />
                </Row>
                {confirming && (
                  <Inset
                    pad="sm"
                    gap="xs"
                    role="group"
                    aria-describedby={subject}
                    aria-label="Delete this draft?"
                  >
                    <p className="text-sm wrap-anywhere">Delete this draft permanently?</p>
                    <Row gap="xs" wrap>
                      <Button ref={keep} variant="tonal" onClick={cancel}>
                        Keep draft
                      </Button>
                      <Button
                        variant="danger"
                        disabled={busy}
                        onClick={() => {
                          if (!available()) return
                          if (!deleteDraft(storage, draftKey(home, account, draftId), draft))
                            return refresh(
                              i,
                              'Couldn’t delete this draft. Check the refreshed list before trying again.'
                            )
                          refresh(i)
                          setNotice('Draft deleted.')
                        }}
                      >
                        Delete permanently
                      </Button>
                    </Row>
                  </Inset>
                )}
              </Stack>
            )
          })}
        </Stack>
      )}
    </Inset>
  )
}

function RecipientLine({ draft }: { draft: StoredDraft }) {
  const addresses = draft.to.length ? draft.to : draft.cc
  const others = draft.to.length + draft.cc.length - 1
  return (
    <span className="truncate text-sm">
      {addresses.length ? (
        <>
          {draft.to.length ? 'To ' : 'Cc '}
          <Name of={personCalled(addresses[0])} />
          {others > 0 && ' +' + others}
        </>
      ) : draft.bcc.length ? (
        'Blind copies only'
      ) : (
        'No recipients yet'
      )}
    </span>
  )
}
