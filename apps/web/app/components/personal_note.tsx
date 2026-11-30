'use client'

import { useCallback, useMemo, useState, useSyncExternalStore } from 'react'
import { useAccount } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { noteBook, NOTE_LIMIT } from '../lib/personal_notes'
import { useStore } from '../lib/store'
import { Stack } from './layout'
import { fieldCls } from './ui'

const idle = () => () => {}
const empty = () => ''

export function usePersonalNote(person: string, peer = false) {
  const account = useAccount()
  const app = useP2pApp()
  const ik = useP2p(s => s.ik)
  const username = useStore(s => (!s.guest && !s.streamer ? s.me?.username : undefined))
  const book = useMemo(
    () => (username && (!peer || ik) ? noteBook(account.conn, username, peer ? ik : null) : null),
    [username, account, peer, ik]
  )
  const read = useCallback(() => book?.get(person) ?? '', [book, person])
  const text = useSyncExternalStore(book?.subscribe ?? idle, read, empty)
  const set = (value: string) =>
    !!book &&
    account.store.getState().me?.username === username &&
    !account.store.getState().streamer &&
    (!peer ||
      (!!app && account.identities.get(app.localId) === app && app.useP2p.getState().ik === ik)) &&
    book.set(person, value)
  return { available: book !== null, text, set }
}

export function PersonalNote({ person, peer = false }: { person: string; peer?: boolean }) {
  const note = usePersonalNote(person, peer)
  const [failed, setFailed] = useState(false)
  if (!note.available) return null
  return (
    <Stack as="label" gap="2xs" data-personal-note>
      <span className="text-xs font-medium text-on-surface-variant">Personal note</span>
      <textarea
        aria-label="Personal note"
        placeholder="Add a private note"
        rows={2}
        value={note.text}
        className={`w-full resize-none ${fieldCls}`}
        onChange={event => setFailed(!note.set(event.target.value))}
      />
      {failed && (
        <span role="alert" className="text-xs text-error">
          Couldn't save this note on your device.
        </span>
      )}
      {Array.from(note.text).length === NOTE_LIMIT && (
        <span className="text-xs text-on-surface-variant">256 of 256 characters</span>
      )}
    </Stack>
  )
}
