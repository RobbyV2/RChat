'use client'

import { useEffect, useState } from 'react'
import { Download, MailOpen, Trash2 } from 'lucide-react'
import { fmtSize } from '../../lib/bytes'
import { client } from '../../lib/client/client'
import { storedCredential } from '../../lib/client/credentials'
import { useAccount, useStore } from '../../lib/client/react'
import type { AccountSession } from '../../lib/client/session'
import type { RemoteLetterThread } from '../../lib/letters/remote'
import { matchingMessages, plainCopy, type LetterCopy } from '../../lib/offline/letter_copy'
import { ownerOf, rememberOwner, storedOwner } from '../../lib/offline/owner'
import type { PeerSlot } from '../../lib/offline/peer_letters'
import { openLetters } from '../../lib/platform/web_letters'
import { Button, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { FieldError, Masked } from '../ui'

type Library = Awaited<ReturnType<typeof openLetters>>
type Entry = Awaited<ReturnType<Library['list']>>[number]

function problem(error: unknown) {
  return error instanceof Error ? error.message : 'Could not open offline Letters.'
}

// Signing out, a device change or a streamer-mode transition must also cover
// in-flight reads. A cold start can use only a previously recorded personal device.
function binding(account: AccountSession, cold?: string) {
  const session = account.lifetime.sessionMark()
  const credential = () =>
    storedCredential(account.conn, client.book.getState(), account.credentialTarget)
  const before = cold ? credential() : null
  if (cold && before?.username !== cold) return null
  const currentOwner = () =>
    cold ? storedOwner(account.conn, cold, session) : ownerOf(account)?.owner
  const owner = currentOwner()
  if (!owner) return null
  const current = () => {
    const s = account.store.getState()
    if (
      session.aborted ||
      account.lifetime.sessionMark() !== session ||
      s.streamer ||
      s.signedOut ||
      s.guest
    )
      return false
    const next = currentOwner()
    if (
      !next ||
      next.origin !== owner.origin ||
      next.instance !== owner.instance ||
      next.device !== owner.device ||
      next.username !== owner.username
    )
      return false
    if (!cold) return !!s.token && !s.authExpired
    const saved = credential()
    return !s.me && saved?.username === cold && !!before?.token.same(saved.token)
  }
  return current() ? { current, owner } : null
}

export function SaveOfflineLetter({ thread }: { thread: RemoteLetterThread }) {
  const account = useAccount()
  const device = useStore(s => s.e2ee.device)
  const available = useStore(s => !!s.me && !s.streamer && !s.guest && !s.authExpired)
  const [state, setState] = useState<'checking' | 'unavailable' | 'ready' | 'saved' | 'busy'>(
    'checking'
  )
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    let live = true
    setError(null)
    setState('checking')
    const access = available && binding(account)
    if (!access) {
      setState('unavailable')
      return
    }
    const { owner, current } = access
    void (async () => {
      const row = plainCopy(thread, account.time.now())
      const db = await openLetters(owner)
      try {
        const existing = await db.get(thread.cid)
        if (!live || !current()) return
        // Refresh only an explicit prior download. Never re-create a removed copy.
        if (existing) await db.put(thread.cid, row, true)
        if (live && current()) setState(!row ? 'unavailable' : existing ? 'saved' : 'ready')
      } finally {
        db.close()
      }
    })().catch(() => {
      if (live) setState('unavailable')
    })
    return () => {
      live = false
    }
  }, [account, available, device, thread])
  if (!available || state === 'checking' || state === 'unavailable') return null
  const change = async () => {
    const access = binding(account)
    if (!access || state === 'busy') return
    const before = state
    const { owner, current } = access
    setState('busy')
    setError(null)
    try {
      const row = before === 'saved' ? null : plainCopy(thread, account.time.now())
      const db = await openLetters(owner)
      try {
        if (!current()) return
        rememberOwner(account, owner)
        await db.put(thread.cid, row)
        if (current()) setState(row ? 'saved' : 'ready')
      } finally {
        db.close()
      }
    } catch (e) {
      if (current()) {
        setError(problem(e))
        setState(before)
      }
    }
  }
  return (
    <Stack gap="xs">
      <Row gap="sm" wrap>
        <Button
          disabled={state === 'busy'}
          icon={state === 'saved' ? Trash2 : Download}
          onClick={() => void change()}
        >
          {state === 'saved' ? 'Remove offline copy' : 'Save text offline'}
        </Button>
        <span className="text-xs text-on-surface-variant">
          Saves readable text on this device until removal or sign-out. Files and sealed messages
          stay out.
        </span>
      </Row>
      <FieldError message={error} />
    </Stack>
  )
}

function SavedText({ copy, query }: { copy: LetterCopy; query: string }) {
  const messages = matchingMessages(copy, query)
  return (
    <Stack gap="sm">
      {!messages.length && <p>No messages match.</p>}
      {messages.map(message => (
        <Surface as="article" pad="sm" gap="xs" key={message.id}>
          {[message, ...message.quotes].map((q, index) => (
            <Stack gap="xs" key={index}>
              <span className="text-xs wrap-anywhere text-on-surface-variant">
                {index > 0 && 'Forwarded · '}
                <Masked text={q.author} by={q.author} /> · {new Date(q.ts * 1000).toLocaleString()}
              </span>
              {q.subject && (
                <strong className="wrap-anywhere">
                  <Masked text={q.subject} by={q.author} />
                </strong>
              )}
              <p className="text-sm whitespace-pre-wrap wrap-anywhere">
                <Masked text={q.body} by={q.author} />
              </p>
            </Stack>
          ))}
        </Surface>
      ))}
    </Stack>
  )
}

export function OfflineLetters({ cold, onClose }: { cold?: string; onClose?: () => void }) {
  const account = useAccount()
  const allowed = useStore(s => !s.streamer && !s.signedOut && !s.guest && !s.authExpired)
  const peerEnabled = useStore(s => !!cold || !!s.settings.p2p)
  const [open, setOpen] = useState(!!onClose)
  const [peer, setPeer] = useState<PeerSlot | null>(null)
  const [slots, setSlots] = useState<PeerSlot[]>([])
  const [chosen, setChosen] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [version, setVersion] = useState(0)
  const [view, setView] = useState<{ rows: Entry[]; copy: LetterCopy | null } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const close = () => {
    onClose?.()
    setOpen(false)
    setPeer(null)
    setChosen(null)
    setView(null)
    setSlots([])
    setQuery('')
    setError(null)
  }
  useEffect(() => {
    if (!open || !allowed) return
    const access = binding(account, cold)
    if (!access) {
      setError('This device has no saved personal account.')
      return
    }
    const { owner, current } = access
    const abort = new AbortController()
    const invalidate = () => {
      abort.abort()
      close()
    }
    const check = () => {
      if (!current()) invalidate()
    }
    const off = account.store.subscribe(check)
    const book = client.book.subscribe((next, prev) => {
      const identity = (book: typeof next) =>
        book.instances
          .find(i => i.origin === owner.origin)
          ?.accounts.find(a => a.username === owner.username)
      const before = identity(prev)
      const after = identity(next)
      if (
        before?.added !== after?.added ||
        JSON.stringify(before?.identities) !== JSON.stringify(after?.identities)
      )
        invalidate()
      else check()
    })
    const changed = (event: StorageEvent) => {
      if (!event.key || (peer && event.key.startsWith('rchat_p2p:'))) invalidate()
      else check()
    }
    if (typeof window !== 'undefined') window.addEventListener('storage', changed)
    owner.signal.addEventListener('abort', invalidate, { once: true })
    setView(null)
    setError(null)
    const signal = abort.signal
    const run = async () => {
      const peers = peerEnabled
        ? await import('../../lib/offline/peer_letters').catch(() => null)
        : null
      if (signal.aborted || !current()) return
      setSlots(peers?.peerSlots(account, owner.username) ?? [])
      if (peer && !peers) throw new Error('P2P is turned off.')
      const db =
        peer && peers
          ? await peers.peerLibrary(account, owner.username, peer, signal)
          : await openLetters({ ...owner, signal })
      try {
        if (signal.aborted || !current()) return
        const copy = chosen ? await db.get(chosen) : null
        if (chosen && !copy) throw new Error('This saved Letter is unavailable.')
        const rows = copy ? [] : await db.list(query)
        if (!signal.aborted && current()) setView({ rows, copy })
      } finally {
        db.close()
      }
    }
    const cancel = account.time.after(query ? 200 : 0, () => {
      void run().catch(err => {
        if (!signal.aborted && current()) setError(problem(err))
      })
    })
    return () => {
      cancel()
      abort.abort()
      off()
      book()
      owner.signal.removeEventListener('abort', invalidate)
      if (typeof window !== 'undefined') window.removeEventListener('storage', changed)
    }
  }, [account, cold, allowed, open, peerEnabled, peer, chosen, query, version, onClose])
  if (!allowed) return onClose ? <Button onClick={onClose}>Back to Letters</Button> : null
  if (!open)
    return (
      <Button icon={Download} onClick={() => setOpen(true)}>
        Offline Letters
      </Button>
    )
  const remove = async (cid: string) => {
    const access = binding(account, cold)
    if (!access || peer) return
    try {
      const db = await openLetters(access.owner)
      try {
        if (access.current()) await db.put(cid, null)
      } finally {
        db.close()
      }
      if (access.current()) setVersion(v => v + 1)
    } catch (e) {
      if (access.current()) setError(problem(e))
    }
  }
  const choose = (slot: PeerSlot | null) => {
    if (slot?.ik === peer?.ik && !chosen && !query) return
    setPeer(slot)
    setView(null)
    setChosen(null)
    setQuery('')
  }
  return (
    <Surface gap="md" pad="md">
      <Row gap="sm" justify="between" wrap>
        <h2 className="font-semibold">Offline Letters</h2>
        <Button onClick={close}>Close</Button>
      </Row>
      <p className="text-xs text-on-surface-variant">
        Local copies may be out of date. P2P messages are opened from the chosen identity without
        connecting to a peer.
      </p>
      <Row gap="xs" wrap>
        <Button aria-pressed={!peer} onClick={() => choose(null)}>
          Saved on this device
        </Button>
        {slots.map(slot => (
          <Button key={slot.local} aria-pressed={slot.ik === peer?.ik} onClick={() => choose(slot)}>
            P2P · <Masked text={slot.name} by={slot.ik} />
          </Button>
        ))}
      </Row>
      <TextField
        label={chosen ? 'Search this Letter' : 'Search offline Letters'}
        value={query}
        onChange={e => setQuery(e.target.value)}
      />
      {chosen && (
        <Button
          onClick={() => {
            setChosen(null)
            setQuery('')
          }}
        >
          Back to saved Letters
        </Button>
      )}
      <FieldError message={error} />
      {!error && !view && <p role="status">Reading local copies…</p>}
      {view?.copy && <SavedText copy={view.copy} query={query} />}
      {view && !view.copy && !view.rows.length && (
        <p role="status">No matching Letters saved here.</p>
      )}
      {view?.rows.map(row => (
        <Stack key={row.cid} gap="xs">
          <Row gap="xs" wrap>
            <Button
              icon={MailOpen}
              onClick={() => {
                setView(null)
                setChosen(row.cid)
              }}
            >
              <Masked text={row.subject || 'No subject'} by={row.author} />
            </Button>
            {!peer && (
              <Button icon={Trash2} onClick={() => void remove(row.cid)}>
                Remove copy
              </Button>
            )}
          </Row>
          <span className="text-xs text-on-surface-variant">
            {row.count} {row.count === 1 ? 'message' : 'messages'} · {fmtSize(row.bytes)} ·{' '}
            {new Date(row.saved).toLocaleDateString()}
          </span>
        </Stack>
      ))}
    </Surface>
  )
}
