'use client'

import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from 'react'
import { ArrowDown, ArrowUp, Pencil, Plus } from 'lucide-react'
import { useAccount, useClock, useStore } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { isHosted } from '../lib/place/place'
import { useLive, usePlace } from '../lib/place/react'
import type { Compose } from '../lib/place/composer'
import { enterKey } from '../lib/keys'
import { bindSnippets } from '../lib/personal/requests'
import {
  expandSnippet,
  insertSnippet,
  searchSnippets,
  snippetBook,
  snippetProblem,
  type Collection,
  type SavedSnippet,
  type SnippetBook,
} from '../lib/snippets'
import { SnippetContext } from './snippet_context'
import { longPress } from './context_menu'
import { Button, CheckRow, IconButton, ListRow } from './controls'
import { Row, Stack, Surface } from './layout'
import { Dialog, FieldError, fieldCls } from './ui'

const title = (collection: Collection, peer: boolean) =>
  collection === 'device' ? 'All my accounts' : peer ? 'This P2P identity' : 'This account'

function useBook(peer: boolean) {
  const account = useAccount()
  const me = useStore(s =>
    !s.guest && !s.streamer && !s.e2ee.device?.shared ? s.me?.username : null
  )
  const app = useP2pApp()
  const ik = useP2p(s => s.ik)
  const origin = account.conn.origin
  const mark = account.lifetime.sessionMark()
  return useMemo(() => {
    if (!me || (peer && (!app || !ik))) return null
    const current = () => {
      const s = account.store.getState()
      return (
        !mark.aborted &&
        account.conn.origin === origin &&
        !s.streamer &&
        !s.guest &&
        !s.e2ee.device?.shared &&
        s.me?.username === me &&
        (!peer ||
          (!!app &&
            app.isCurrent() &&
            account.identities.get(app.localId) === app &&
            app.useP2p.getState().ik === ik))
      )
    }
    return snippetBook(account.conn, me, peer ? ik : null, current)
  }, [account, origin, me, peer, app, ik, mark])
}

interface Draft {
  name: string
  text: string
  collection: Collection
  before?: SavedSnippet
}
const fresh = (text = ''): Draft => ({ name: '', text, collection: 'private' })

function SnippetEditor({
  book,
  peer,
  draft,
  onClose,
  onDone,
}: {
  book: SnippetBook
  peer: boolean
  draft: Draft
  onClose(): void
  onDone(line: string): void
}) {
  const [value, setValue] = useState(draft)
  const [error, setError] = useState<string | null>(null)
  const [ask, setAsk] = useState<'delete' | 'discard' | null>(null)
  const name = useRef<HTMLInputElement>(null)
  const field = useRef<HTMLTextAreaElement>(null)
  const problem = useId()
  const clock = useClock()
  const preview = expandSnippet(value.text, new Date(clock.now()))
  const addToken = (token: string) => {
    const el = field.current
    if (!el) return
    const { selectionStart: start, selectionEnd: end } = el
    const text = value.text.slice(0, start) + token + value.text.slice(end)
    setValue({ ...value, text })
    clock.frame(() => {
      if (!el.isConnected || el.value !== text) return
      el.focus({ preventScroll: true })
      el.setSelectionRange(start + token.length, start + token.length)
    })
  }
  const close = () => {
    if (ask) setAsk(null)
    else if (
      value.name !== draft.name ||
      value.text !== draft.text ||
      value.collection !== draft.collection
    )
      setAsk('discard')
    else onClose()
  }
  const save = () => {
    const clean = { name: value.name.trim().normalize('NFC'), text: value.text }
    const issue = snippetProblem(clean)
    if (issue) {
      setError(issue)
      if (snippetProblem({ ...clean, text: 'test' })) name.current?.focus()
      else field.current?.focus()
      return
    }
    const failed = book.change({
      kind: 'save',
      collection: value.collection,
      before: draft.before,
      value: clean,
    })
    if (failed) setError(failed)
    else onDone('Snippet saved on this device.')
  }
  const remove = () => {
    if (!draft.before) return
    const failed = book.change({ kind: 'remove', before: draft.before })
    if (failed) setError(failed)
    else onDone('Snippet deleted.')
    setAsk(null)
  }
  if (ask) {
    const deleting = ask === 'delete'
    return (
      <Dialog top title={deleting ? 'Delete snippet?' : 'Discard changes?'} onClose={close}>
        <Stack gap="lg">
          <p className="text-sm text-on-surface-variant">
            {deleting
              ? 'This removes the saved text from this device.'
              : 'Your edits will be lost.'}
          </p>
          <Row gap="sm" justify="end" wrap>
            <Button autoFocus onClick={close}>
              Cancel
            </Button>
            <Button variant="filled-danger" onClick={deleting ? remove : onClose}>
              {deleting ? 'Delete snippet' : 'Discard'}
            </Button>
          </Row>
        </Stack>
      </Dialog>
    )
  }
  return (
    <Dialog top full title={draft.before ? 'Edit snippet' : 'New snippet'} onClose={close}>
      <Stack
        as="form"
        gap="lg"
        onSubmit={event => {
          event.preventDefault()
          save()
        }}
      >
        <Stack as="label" gap="xs" text="sm">
          Name
          <input
            ref={name}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            value={value.name}
            aria-describedby={error ? problem : undefined}
            className={fieldCls}
            onChange={e => setValue({ ...value, name: e.target.value })}
          />
        </Stack>
        <Stack as="label" gap="xs" text="sm">
          Reply
          <textarea
            ref={field}
            rows={5}
            className={fieldCls}
            autoComplete="off"
            spellCheck={false}
            value={value.text}
            aria-describedby={error ? problem : undefined}
            onChange={e => setValue({ ...value, text: e.target.value })}
            onKeyDown={e => {
              if ((e.ctrlKey || e.metaKey) && enterKey(e)) {
                e.preventDefault()
                save()
              }
            }}
          />
        </Stack>
        <Stack gap="xs">
          <Row gap="xs" wrap>
            <Button variant="tonal" onClick={() => addToken('{cursor}')}>
              Caret
            </Button>
            <Button variant="tonal" onClick={() => addToken('{date}')}>
              Local date
            </Button>
            <Button variant="tonal" onClick={() => addToken('{time}')}>
              Local time
            </Button>
          </Row>
          <p className="text-xs text-on-surface-variant">
            {'The caret marks where you can keep typing. Double braces print a brace.'}
          </p>
        </Stack>
        <FieldError message={error} id={problem} />
        {value.text && (
          <Surface pad="md" tone="base" gap="sm" text="sm">
            <Row gap="xs" justify="between" text="xs" ink="muted">
              Preview
              <span className="tabular-nums">{Array.from(value.text).length} / 4,000</span>
            </Row>
            <p className="whitespace-pre-wrap break-words" dir="auto">
              {preview.text.slice(0, preview.cursor)}
              {value.text.includes('{cursor}') && (
                <span aria-label="Caret" className="text-primary">
                  │
                </span>
              )}
              {preview.text.slice(preview.cursor)}
            </p>
          </Surface>
        )}
        {draft.before ? (
          <p className="text-sm text-on-surface-variant">{title(value.collection, peer)}</p>
        ) : (
          <CheckRow
            checked={value.collection === 'device'}
            onChange={checked => setValue({ ...value, collection: checked ? 'device' : 'private' })}
            label="Use with all my accounts"
            line={
              value.collection === 'device'
                ? 'Anyone signed in on this device can read this reply.'
                : title('private', peer) + ' only. Saved as plain text on this device.'
            }
          />
        )}
        <Row gap="sm" wrap justify="end">
          {draft.before && (
            <Button variant="danger" place="mr-auto" onClick={() => setAsk('delete')}>
              Delete
            </Button>
          )}
          <Button onClick={close}>Cancel</Button>
          <Button variant="filled" type="submit">
            Save snippet
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

interface PickerProps {
  book: SnippetBook
  peer: boolean
  onClose(): void
  insert?(item: SavedSnippet): boolean
  attach?: () => void
  initial?: string
}
function Picker({ book, peer, onClose, insert, initial, attach }: PickerProps) {
  const [draft, setDraft] = useState<Draft | null>(() =>
    initial !== undefined ? fresh(initial) : null
  )
  const [query, setQuery] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [note, setNote] = useState('')
  const [limit, setLimit] = useState(50)
  const list = useLive(book)
  const results = useMemo(() => searchSnippets(list.items, query), [list, query])
  const pick = (item: SavedSnippet) => {
    if (!insert) setDraft({ ...item, before: item })
    else if (insert(item)) onClose()
    else setError('The draft or snippet changed. Reopen Snippets to insert it.')
  }
  if (draft)
    return (
      <SnippetEditor
        draft={draft}
        book={book}
        peer={peer}
        onClose={() => (initial !== undefined ? onClose() : setDraft(null))}
        onDone={line => {
          setError(null)
          setQuery('')
          setDraft(null)
          setNote(line)
        }}
      />
    )
  return (
    <Dialog top full title={attach ? 'Add to message' : 'Snippets'} onClose={onClose}>
      <Stack gap="md">
        {attach && (
          <ListRow
            label="Attach files"
            onClick={() => {
              onClose()
              attach()
            }}
          />
        )}
        <Row gap="sm" justify="between" wrap>
          <h3 className="text-sm font-medium">{insert ? 'Insert snippet' : 'Saved replies'}</h3>
          <Button variant="tonal" icon={Plus} onClick={() => setDraft(fresh())}>
            New snippet
          </Button>
        </Row>
        <input
          autoFocus={!attach}
          className={fieldCls}
          aria-label="Search snippets"
          placeholder="Search snippets"
          autoComplete="off"
          type="search"
          value={query}
          onChange={event => {
            setLimit(50)
            setQuery(event.target.value)
          }}
          onKeyDown={event => {
            if (enterKey(event) && results.length) {
              event.preventDefault()
              pick(results[0])
            }
          }}
        />
        {list.damaged && (
          <p role="alert" className="text-sm text-error">
            Some snippets could not be read. The saved data is unchanged.
          </p>
        )}
        <FieldError message={error} />
        {note && (
          <p role="status" className="text-sm text-on-surface-variant">
            {note}
          </p>
        )}
        {results.length === 0 && (
          <p role="status" className="text-sm text-on-surface-variant">
            {query
              ? 'No matching replies. Try another word.'
              : 'Save a reply to reuse it on this device.'}
          </p>
        )}
        <Stack gap="2xs" as="ul">
          {results.slice(0, limit).map((item, index) => {
            const edit = () => setDraft({ ...item, before: item })
            const move = (by: -1 | 1) => setError(book.change({ kind: 'move', before: item, by }))
            return (
              <Row as="li" key={item.collection + ':' + item.name} gap="xs">
                <ListRow
                  place="min-w-0 flex-1"
                  label={<bdi>{item.name}</bdi>}
                  description={<bdi className="line-clamp-2">{item.text.slice(0, 160)}</bdi>}
                  trailing={item.collection === 'device' ? 'All accounts' : undefined}
                  onClick={() => pick(item)}
                  {...longPress(edit)}
                />
                {insert ? (
                  <IconButton icon={Pencil} label="Edit snippet" onClick={edit} />
                ) : (
                  !query && (
                    <>
                      <IconButton
                        icon={ArrowUp}
                        label="Move up"
                        onClick={() => move(-1)}
                        disabled={results[index - 1]?.collection !== item.collection}
                      />
                      <IconButton
                        icon={ArrowDown}
                        label="Move down"
                        onClick={() => move(1)}
                        disabled={results[index + 1]?.collection !== item.collection}
                      />
                    </>
                  )
                )}
              </Row>
            )
          })}
        </Stack>
        {results.length > limit && (
          <Button onClick={() => setLimit(limit + 50)}>More snippets</Button>
        )}
        <CheckRow
          label="Type ;; and a name to insert a snippet"
          line={title('private', peer)}
          checked={list.trigger}
          onChange={on => setError(book.change({ kind: 'trigger', on }))}
        />
      </Stack>
    </Dialog>
  )
}

export function SnippetSettings() {
  const hosted = useBook(false)
  const peer = useBook(true)
  const [opened, setOpened] = useState<SnippetBook | null>(null)
  if (!hosted) return null
  return (
    <Stack gap="xs">
      <ListRow
        label="Snippets"
        description="Replies saved on this device"
        chevron
        onClick={() => setOpened(hosted)}
      />
      {peer && (
        <ListRow
          label="P2P snippets"
          description="For this identity"
          chevron
          onClick={() => setOpened(peer)}
        />
      )}
      {opened && (opened === hosted || opened === peer) && (
        <Picker peer={opened === peer} book={opened} onClose={() => setOpened(null)} />
      )}
    </Stack>
  )
}

interface ScopeProps {
  compose: Compose
  input: RefObject<HTMLTextAreaElement | null>
  children: ReactNode
}
export function SnippetScope(props: ScopeProps) {
  const place = usePlace()
  const peer = place && !isHosted(place) ? place.app : null
  const book = useBook(!!peer)
  const active = useP2pApp()
  const { key, peer: writingAsPeer } = useLive(props.compose.state)
  if (!book || !key || writingAsPeer !== !!peer || (peer && peer !== active)) return props.children
  return <BoundDraft {...props} book={book} draftKey={key} />
}
interface Selection {
  start: number
  end: number
  draft: string
  book: SnippetBook
  key: string
  initial?: string
  attach?: () => void
}
function BoundDraft({
  compose,
  input,
  children,
  book,
  draftKey,
}: ScopeProps & { book: SnippetBook; draftKey: string }) {
  const [picker, setPicker] = useState<Selection | null>(null)
  const account = useAccount()
  const list = useLive(book)
  const place = usePlace()
  const peer = place && !isHosted(place) ? place.app : null
  const current = useCallback(() => {
    const el = input.current
    const state = account.store.getState()
    return (
      !!state.me &&
      !state.guest &&
      !state.streamer &&
      !!el &&
      el.isConnected &&
      !el.disabled &&
      !el.readOnly &&
      compose.state.get().key === draftKey &&
      (!peer || peer.isCurrent())
    )
  }, [account, compose, draftKey, input, peer])
  const open = useCallback(
    (initial?: string, attach?: () => void) => {
      const el = input.current
      if (!el || !current()) return
      setPicker({
        book,
        key: draftKey,
        draft: el.value,
        start: el.selectionStart,
        end: el.selectionEnd,
        initial,
        attach,
      })
    },
    [book, draftKey, current, input]
  )
  useEffect(() => {
    const el = input.current
    if (el) return bindSnippets(el, { account, peer, current, open })
  }, [account, peer, current, open, input])
  useEffect(() => {
    if (picker && (picker.book !== book || picker.key !== draftKey)) setPicker(null)
  }, [picker, book, draftKey])
  const accept = (item: SavedSnippet, start: number, end: number, draft: string) => {
    const el = input.current
    if (
      !el ||
      !current() ||
      el.value !== draft ||
      compose.getText() !== draft ||
      !book.contains(item)
    )
      return false
    const next = insertSnippet(draft, { start, end }, item, new Date(account.time.now()))
    compose.setText(next.text)
    account.time.frame(() => {
      if (!current() || el !== input.current || el.value !== next.text) return
      const active = el.ownerDocument.activeElement
      if (
        active &&
        active !== el &&
        active !== el.ownerDocument.body &&
        !active.closest('[data-long-press]')
      )
        return
      el.focus({ preventScroll: true })
      el.setSelectionRange(next.caret, next.caret)
    })
    return true
  }
  return (
    <SnippetContext.Provider
      value={{
        items: list.trigger ? list.items : [],
        open: attach => open(undefined, attach),
        accept,
      }}
    >
      {children}
      {picker && picker.book === book && picker.key === draftKey && (
        <Picker
          book={book}
          peer={!!peer}
          initial={picker.initial}
          attach={picker.attach}
          insert={item => accept(item, picker.start, picker.end, picker.draft)}
          onClose={() => setPicker(null)}
        />
      )}
    </SnippetContext.Provider>
  )
}
