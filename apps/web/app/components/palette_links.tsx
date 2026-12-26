'use client'

import {
  ArrowLeft,
  Hash,
  MessageCircle,
  MessagesSquare,
  Search,
  Server,
  Volume2,
} from 'lucide-react'
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { useP2pApp } from '../lib/client/p2p_react'
import { useAccount } from '../lib/client/react'
import type { AccountSession } from '../lib/client/session'
import type { DraftLinkTarget } from '../lib/insert_place'
import { SUGGEST_DEBOUNCE } from '../lib/mention_suggest'
import { placeShareUrl } from '../lib/message_links'
import { personCalled, serverCalled } from '../lib/names'
import type { P2pApp } from '../lib/p2p/app/runtime'
import { closePalette, setPaletteView } from '../lib/palette_store'
import {
  hostedLinkChoices,
  linkThreads,
  mayInsertChoice,
  peerLinkChoices,
  type LinkChoice,
} from '../lib/place/link_choices'
import { built, type Live } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import { Button, Chip, IconButton, ListRow } from './controls'
import { Inset, Row, Stack, Surface } from './layout'
import { Name } from './name'
import { Masked } from './ui'

type Source = 'site' | 'peer'
const symbol = {
  Server,
  Channel: Hash,
  'Voice channel': Volume2,
  'Direct message': MessageCircle,
  Thread: MessagesSquare,
}

function changes(account: AccountSession, peer: P2pApp | null): Live<object> {
  const get = built(
    () => {
      const s = account.store.getState()
      const p = peer?.useP2p.getState()
      return [
        s.me,
        s.guestServers,
        s.dms,
        s.dmsMore,
        s.servers,
        s.blocked,
        s.settings,
        s.channelLabelEpoch,
        s.wsStatus,
        peer ? null : s.messages,
        s.view,
        account.viewing.useViewing.getState().revision,
        p?.enabled,
        p?.me,
        p?.servers,
        p?.rooms,
        p?.contacts,
        p?.chat?.messages,
      ] as const
    },
    () => ({})
  )
  return {
    get,
    subscribe: changed => {
      const off = [
        account.store.subscribe(changed),
        account.viewing.useViewing.subscribe(changed),
        peer?.useP2p.subscribe(changed),
      ]
      return () => off.forEach(fn => fn?.())
    },
  }
}

function ChoiceName({ item }: { item: LinkChoice }) {
  if (item.kind === 'Server') return <Name of={serverCalled(item.title, item.own)} />
  if (item.kind === 'Direct message') return <Name of={personCalled(item.title, null, item.own)} />
  return <Masked text={item.title} own={item.own} />
}

function Choices({
  draft,
  app,
  source,
  home,
  browse,
}: {
  draft: DraftLinkTarget
  app: P2pApp | null
  source: Source
  home: LinkChoice | null
  browse: (home: LinkChoice) => void
}) {
  const account = useAccount()
  const [query, setQuery] = useState('')
  const [cursor, setCursor] = useState<string | null>(null)
  const [selected, select] = useState<string | null>(null)
  const [retry, setRetry] = useState(0)
  const [notice, setNotice] = useState('')
  const revision = useLive(
    useMemo(() => changes(account, source === 'peer' ? app : null), [account, source, app])
  )
  const find = useMemo(() => {
    void revision
    if (home)
      return (q: string, c: string | null, signal: AbortSignal) =>
        linkThreads(account, app, home, q, c, signal)
    const lookup = source === 'site' ? hostedLinkChoices(account) : app && peerLinkChoices(app)
    return async (q: string, _cursor: string | null, signal: AbortSignal) => ({
      rows: lookup ? await lookup(q, signal) : [],
      next: null,
    })
  }, [account, app, home, source, revision])
  const request = useMemo(() => ({ query, cursor, retry, find }), [query, cursor, retry, find])
  const [page, setPage] = useState<{
    request: typeof request
    rows: LinkChoice[]
    next: string | null
    failed?: true
  } | null>(null)
  const pending = useRef<AbortController | null>(null)
  const input = useRef<HTMLInputElement>(null)
  const id = useId()
  useEffect(() => {
    input.current?.focus()
  }, [])
  useEffect(() => {
    const controller = new AbortController()
    const stop = account.time.after(SUGGEST_DEBOUNCE, async () => {
      try {
        const result = await request.find(request.query, request.cursor, controller.signal)
        if (!controller.signal.aborted) setPage({ ...result, request })
      } catch {
        if (!controller.signal.aborted) setPage({ request, rows: [], next: null, failed: true })
      }
    })
    return () => {
      stop()
      controller.abort()
      pending.current?.abort()
      pending.current = null
    }
  }, [account, request])
  const answer = page?.request === request ? page : null
  const rows = answer?.rows ?? []
  const active = Math.max(
    0,
    rows.findIndex(r => r.id === selected)
  )
  const activeRow = rows[active]
  useEffect(() => {
    if (activeRow) document.getElementById(id + active)?.scrollIntoView({ block: 'nearest' })
  }, [id, active, activeRow])
  const pick = async (item: LinkChoice) => {
    if (pending.current) return
    if (!draft.available()) return setPaletteView({ kind: 'list' })
    const check = new AbortController()
    pending.current = check
    try {
      if (await mayInsertChoice(account, app, item, check.signal)) {
        if (!check.signal.aborted) {
          if (draft.insert(placeShareUrl(account.shareOrigin, item.target))) closePalette()
          else setPaletteView({ kind: 'list' })
        }
      } else if (!check.signal.aborted) {
        setNotice('That place is no longer available.')
        setRetry(n => n + 1)
      }
    } catch {
      if (!check.signal.aborted) setNotice('Could not check access. Try again.')
    } finally {
      if (pending.current === check) pending.current = null
    }
  }
  const key = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || !activeRow) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      select(rows[(active + (e.key === 'ArrowDown' ? 1 : rows.length - 1)) % rows.length].id)
    } else if (e.key === 'Enter') {
      e.preventDefault()
      void pick(activeRow)
    }
  }
  return (
    <>
      <Inset pad="md" inset="sides" border="bottom">
        <Row gap="md">
          <Search size={18} aria-hidden />
          <input
            ref={input}
            role="combobox"
            aria-label={home ? 'Search threads' : 'Search places'}
            aria-expanded="true"
            aria-controls={id}
            aria-activedescendant={activeRow ? id + active : undefined}
            className="min-w-0 flex-1 bg-transparent text-on-surface outline-none"
            value={query}
            maxLength={100}
            placeholder={home ? 'Search threads' : 'Search places'}
            onChange={e => {
              setQuery(e.target.value)
              setCursor(null)
              setNotice('')
              select(null)
            }}
            onKeyDown={key}
          />
        </Row>
      </Inset>
      <Surface pad="sm" tone="plain" radius="none" place="min-h-0 flex-auto overflow-y-auto">
        <Stack gap="xs" role="listbox" id={id} aria-label={home ? 'Threads' : 'Places'}>
          {rows.map((item, i) => {
            const Icon = symbol[item.kind]
            return (
              <Row key={item.id} gap="xs">
                <ListRow
                  id={id + i}
                  role="option"
                  aria-selected={i === active}
                  current={i === active}
                  onClick={() => void pick(item)}
                  onPointerMove={() => select(item.id)}
                  place="min-w-0 flex-1"
                  icon={Icon}
                  label={<ChoiceName item={item} />}
                  description={
                    <>
                      {item.kind}
                      {item.subtitle && (
                        <>
                          {' '}
                          ·{' '}
                          <Name
                            of={
                              item.kind === 'Direct message'
                                ? personCalled(item.subtitle, null, item.own)
                                : serverCalled(item.subtitle, item.own)
                            }
                          />
                        </>
                      )}
                    </>
                  }
                />
                {item.threads && (
                  <IconButton
                    label="Browse threads"
                    icon={MessagesSquare}
                    onClick={() => browse(item)}
                  />
                )}
              </Row>
            )
          })}
        </Stack>
        {answer?.next && (
          <Button variant="text" onClick={() => setCursor(answer.next)}>
            More threads
          </Button>
        )}
        {notice && <p role="status">{notice}</p>}
        {!answer ? (
          <p role="status">Loading places…</p>
        ) : answer.failed ? (
          <Button variant="text" onClick={() => setRetry(n => n + 1)}>
            Could not load places. Retry
          </Button>
        ) : (
          !rows.length && !answer.next && <p role="status">No matching places.</p>
        )}
      </Surface>
    </>
  )
}

export function PaletteLinks({ draft }: { draft: DraftLinkTarget }) {
  const selectedApp = useP2pApp()
  const app = draft.identity ?? selectedApp
  const [source, setSource] = useState<Source>(draft.identity ? 'peer' : 'site')
  const [home, setHome] = useState<LinkChoice | null>(null)
  const back = () => (home ? setHome(null) : setPaletteView({ kind: 'list' }))
  const mode = (next: Source) => {
    setSource(next)
    setHome(null)
  }
  return (
    <Stack gap="none" place="min-h-0 flex-auto">
      <Inset pad="md" inset="sides" border="bottom">
        <Row gap="sm">
          <IconButton icon={ArrowLeft} label="Back" onClick={back} />
          {home ? (
            <span className="truncate">
              <ChoiceName item={home} />
            </span>
          ) : (
            <>
              <strong>Insert link</strong>
              {app && (
                <>
                  <Chip on={source === 'site'} onClick={() => mode('site')}>
                    This site
                  </Chip>
                  <Chip on={source === 'peer'} onClick={() => mode('peer')}>
                    Peer-to-peer
                  </Chip>
                </>
              )}
            </>
          )}
        </Row>
      </Inset>
      <Choices
        key={JSON.stringify([source, source === 'peer' ? app?.localId : null, home?.id])}
        source={source}
        app={app}
        draft={draft}
        home={home}
        browse={setHome}
      />
    </Stack>
  )
}
