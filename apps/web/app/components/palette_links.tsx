'use client'

import { ArrowLeft, Hash, MessageSquare, MessagesSquare, Server, Volume2 } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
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
import { Button, Chip, IconButton } from './controls'
import { Inset, Row, Stack } from './layout'
import { Name } from './name'
import { PaletteInput, PaletteOption, usePaletteInput } from './palette_input'
import { MaskControl, Masked } from './ui'

type Source = 'site' | 'peer'
const symbol = {
  Server,
  Channel: Hash,
  'Voice channel': Volume2,
  'Direct message': MessageSquare,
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
  const { field, listId, results } = usePaletteInput(
    query,
    rows.length,
    active,
    i => select(rows[i].id),
    () => {
      if (activeRow) void pick(activeRow)
    }
  )
  const label = home ? 'Search threads' : 'Search places'
  return (
    <>
      <Inset pad="md" inset="bar" border="bottom" place="shrink-0">
        <PaletteInput
          {...field}
          aria-label={label}
          maxLength={100}
          placeholder={label}
          onChange={e => {
            setQuery(e.target.value)
            setCursor(null)
            setNotice('')
            select(null)
          }}
        />
      </Inset>
      <Inset ref={results} pad="sm" place="min-h-0 flex-auto overflow-y-auto overscroll-contain">
        <Stack
          gap="none"
          role="listbox"
          id={listId}
          aria-label={home ? 'Threads' : 'Places'}
          aria-busy={!answer}
        >
          {rows.map((item, i) => {
            const Icon = symbol[item.kind]
            const id = `${listId}-${i}`
            return (
              <Row key={item.id} gap="xs">
                <PaletteOption
                  id={id}
                  active={i === active}
                  onPick={() => void pick(item)}
                  onHover={() => i !== active && select(item.id)}
                >
                  <Icon
                    size={18}
                    aria-hidden
                    className={i === active ? 'shrink-0' : 'shrink-0 text-on-surface-variant'}
                  />
                  <MaskControl>
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="wrap-anywhere @max-xs:line-clamp-3 @xs:truncate">
                        <ChoiceName item={item} />
                      </span>
                      <span
                        className={
                          i === active
                            ? 'truncate text-xs'
                            : 'truncate text-xs text-on-surface-variant'
                        }
                      >
                        {item.kind}
                        {item.subtitle && (
                          <>
                            {' · '}
                            <Name
                              of={
                                item.kind === 'Direct message'
                                  ? personCalled(item.subtitle, null, item.own)
                                  : serverCalled(item.subtitle, item.own)
                              }
                            />
                          </>
                        )}
                      </span>
                    </span>
                  </MaskControl>
                </PaletteOption>
                {item.threads && (
                  <IconButton
                    label="Browse threads"
                    aria-describedby={id}
                    icon={MessagesSquare}
                    onClick={() => browse(item)}
                  />
                )}
              </Row>
            )
          })}
        </Stack>
        {answer?.next && (
          <Button
            variant="text"
            onClick={() => {
              setCursor(answer.next)
              field.ref.current?.focus({ preventScroll: true })
            }}
          >
            More threads
          </Button>
        )}
        {notice && (
          <p role="status" className="text-center text-sm wrap-anywhere">
            {notice}
          </p>
        )}
        {!answer ? (
          <p role="status" className="text-center text-sm text-on-surface-variant">
            {home ? 'Loading threads…' : 'Loading places…'}
          </p>
        ) : answer.failed ? (
          <Button
            variant="text"
            onClick={() => {
              setRetry(n => n + 1)
              field.ref.current?.focus({ preventScroll: true })
            }}
          >
            {home ? 'Could not load threads. Retry' : 'Could not load places. Retry'}
          </Button>
        ) : (
          !rows.length &&
          !answer.next && (
            <p role="status" className="text-center text-sm text-on-surface-variant">
              {home ? 'No matching threads.' : 'No matching places.'}
            </p>
          )
        )}
      </Inset>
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
    <Stack gap="none" place="min-h-0 flex-auto" look="@container">
      <Inset pad="md" inset="sides" border="bottom" place="shrink-0">
        <Row gap="sm" wrap lineGap="2xs">
          <Row gap="sm" place="max-w-full">
            <IconButton icon={ArrowLeft} label="Back" size="lg" onClick={back} />
            {home ? (
              <span className="truncate">
                <ChoiceName item={home} />
              </span>
            ) : (
              <strong>Insert link</strong>
            )}
          </Row>
          {!home && app && (
            <Row gap="xs" wrap>
              <Chip on={source === 'site'} onClick={() => mode('site')}>
                This site
              </Chip>
              <Chip on={source === 'peer'} onClick={() => mode('peer')}>
                Peer-to-peer
              </Chip>
            </Row>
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
