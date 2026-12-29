'use client'

import { FxLayer } from './fx/fx_layer'
import { SeasonGlyph } from './fx/season_glyph'
import { Name } from './name'
import { personCalled, serverCalled } from '../lib/names'
import { PeerActorTag, ViewActorTag } from './view_actor'
import { useAccount } from '../lib/client/react'
import { useCallback, useEffect, useRef, useState, type RefObject } from 'react'
import { CircleAlert, FileText, Hash, Search, Server, X } from 'lucide-react'
import { useMask } from '../lib/store'
import { dayEndTs, dayStartTs, endOfList } from '../lib/search'
import { Button, Chip, TextField, Select } from './controls'
import { FirstLine, Inset, NavigationList, Row, Stack } from './layout'
import { Masked, PanelHeader, Sentinel, useEscape } from './ui'
import { MessageListSkeleton } from './skeletons'
import { ShownAvatar, ShownName } from './shown_user'
import { MessageTime } from './timestamp'
import { plainStamps } from '../lib/timestamps'
import { ProfileButton } from './profile_card'
import { ForwardedTag, SpoilerLine } from './replies'
import { PreviewRow, PreviewFilename, RevealChannelPreview } from './preview_reveal'
import { spoilerParts } from '../lib/spoilers'
import { useForwardAccess } from '../lib/forward_access'
import { isUnsupported } from '../lib/place/feature'
import { useFeature, useLive } from '../lib/place/react'
import {
  accountSearch,
  search,
  type Search as SearchFeature,
  type SearchFilters,
  type SearchHit,
  type SearchState,
} from '../lib/place/search'
import type { Load } from '../lib/load'
import { Loaded, useLoad } from './loaded'
import { FailureNotice, Unavailable } from './notices'
import { MemberAvatar } from './p2p/p2p_badge'
import { time } from '../lib/platform/time'
import { labelWith, notAName } from '../lib/label'
import {
  SEARCH_EXAMPLES,
  localDays,
  narrowed,
  parseSearch,
  queryChips,
  type SearchQuery,
} from '../lib/search_query'

const tighter = (a: number | null, b: number | null, pick: (x: number, y: number) => number) =>
  a === null ? b : b === null ? a : pick(a, b)

// The panel's filters: the typed query's operators with the fields beside it.
const filtersOf = (
  parsed: SearchQuery,
  fields: { from: string; channel: string; hasFile: boolean; before: string; after: string },
  inId: string
): SearchFilters => ({
  q: parsed.text,
  from: (fields.from.trim() || parsed.from || '').toLowerCase(),
  channel: fields.channel || inId,
  hasFile: fields.hasFile,
  beforeTs: tighter(dayStartTs(fields.before), parsed.beforeTs, Math.min),
  afterTs: tighter(dayEndTs(fields.after), parsed.afterTs, Math.max),
  narrow: parsed.narrow,
})

function HitText({ r }: { r: SearchHit }) {
  const copy = useForwardAccess(r.copy?.message, { server: r.copy?.server })
  if (r.reveal)
    return (
      <p className="text-sm text-on-surface-variant">
        <RevealChannelPreview target={r.reveal} />
      </p>
    )
  if (copy.access !== 'open')
    return (
      <Row as="p" gap="2xs" wrap text="sm" ink="muted" place="min-w-0">
        <span className="italic">Forwarded message</span>
        {copy.target && <RevealChannelPreview target={copy.target} />}
      </Row>
    )
  const hasText = !!r.content.trim()
  if (!hasText && r.file === null) return null
  return (
    <Stack gap="3xs">
      {hasText && (
        <p className="line-clamp-2 text-sm wrap-anywhere text-on-surface">
          <SpoilerLine parts={spoilerParts(plainStamps(r.content))} own={r.own && !r.forwarded} />
        </p>
      )}
      {r.file !== null && (
        <Row as="p" gap="2xs" align="start" text="xs" ink="muted">
          <FirstLine>
            <FileText size={12} aria-hidden />
          </FirstLine>
          <span className="min-w-0 wrap-anywhere">
            <PreviewFilename
              name={r.file.trim() ? r.file : 'Attachment'}
              spoiler={r.fileSpoiler}
              own={r.own && !r.forwarded}
            />
          </span>
        </Row>
      )}
    </Stack>
  )
}

// Who wrote a hit, as its side shows people.
function HitAuthor({ r }: { r: SearchHit }) {
  const { author } = r
  if (author === null) return r.channel.trim() || r.server.trim() ? 'Open channel' : 'Open message'
  if (author.kind === 'key')
    return (
      <>
        <span className="shrink-0">
          <MemberAvatar members={author.of} ik={author.ik} size={20} />
        </span>
        <Name of={personCalled(author.name, null, r.own)} fit="line" look="truncate" />
      </>
    )
  return (
    <>
      <ProfileButton
        user={author.user}
        server={author.server}
        focusable={false}
        shape="round"
        title="View profile"
        place="flex shrink-0"
      >
        <ShownAvatar user={author.user} server={author.server} size={20} />
      </ProfileButton>
      <ProfileButton user={author.user} server={author.server}>
        <ShownName user={author.user} server={author.server} link fit="line" look="truncate" />
      </ProfileButton>
    </>
  )
}

function Hit({ r }: { r: SearchHit }) {
  const channel = r.channel.trim()
  const server = r.server.trim()
  const Icon = channel ? Hash : Server
  return (
    <PreviewRow
      onOpen={r.onOpen}
      className="block w-full rounded-xl text-left hover:bg-surface-container-high"
    >
      <Inset pad="sm" gap="2xs">
        {(channel || server) && (
          <Row as="p" gap="2xs" text="xs" ink="muted">
            <Icon size={12} aria-hidden className="shrink-0" />
            {channel && (
              <span className="truncate">
                <Masked text={channel} own={r.ownPlace} />
              </span>
            )}
            {channel && server && <span className="shrink-0">·</span>}
            {server && <Name of={serverCalled(server, r.ownPlace)} fit look="truncate" />}
          </Row>
        )}
        <Row gap="sm" wrap lineGap="3xs">
          <Row gap="xs" text="sm" look="font-medium" place="max-w-full">
            <HitAuthor r={r} />
          </Row>
          <MessageTime
            ts={r.createdAt}
            className="max-w-full text-xs wrap-anywhere text-on-surface-variant tabular-nums"
          />
          {r.forwarded && (
            <span className="text-xs">
              <ForwardedTag />
            </span>
          )}
        </Row>
        <HitText r={r} />
      </Inset>
    </PreviewRow>
  )
}

export function SearchView({
  peer = false,
  channels,
  results,
  seed,
  note,
  scrollForMore,
  onRun,
  onClose,
}: {
  peer?: boolean
  // The "in:" choices (the current server's channels), or none.
  channels: { id: string; name: string }[] | undefined
  results: Load<SearchState>
  // A query to start with; a new `n` puts its text in the field again.
  seed?: { q: string | null; n: number }
  // Shown under the filters (where the search looks).
  note?: string | null
  // Whether, for this text, the next page loads only when the member asks for it or scrolls to
  // the end of the list after the page arrived (one page a scroll), not as soon as the end
  // shows. Without it every page loads on sight.
  scrollForMore?: (q: string) => boolean
  // A first page (`fresh`) or the next one.
  onRun: (f: SearchFilters, fresh: boolean) => void
  onClose: () => void
}) {
  const mask = useMask()
  const [q, setQ] = useState(() => seed?.q ?? '')
  const [seedN, setSeedN] = useState(seed?.n ?? 0)
  if (seed && seed.n !== seedN) {
    setSeedN(seed.n)
    if (seed.q) setQ(seed.q)
  }
  const [from, setFrom] = useState('')
  const [channelId, setChannelId] = useState('')
  const [hasFile, setHasFile] = useState(false)
  const [before, setBefore] = useState('')
  const [after, setAfter] = useState('')

  const parsed = parseSearch(q, localDays(time().now()))
  const inId =
    parsed.in === null
      ? ''
      : (channels?.find(c => c.name.toLowerCase() === parsed.in?.toLowerCase())?.id ?? '')
  const unplaced = parsed.in !== null && inId === ''
  const chips = queryChips(q, parsed)
  const args = filtersOf(parsed, { from, channel: channelId, hasFile, before, after }, inId)
  const narrowKey = JSON.stringify(args.narrow)
  const active =
    args.q !== '' ||
    args.from !== '' ||
    args.channel !== '' ||
    hasFile ||
    args.beforeTs !== null ||
    args.afterTs !== null ||
    narrowed(args.narrow)
  const inputRef = useRef<HTMLInputElement>(null)
  const addOp = (op: string) => {
    setQ(v => (v.trim() ? `${v.trimEnd()} ${op}` : op))
    inputRef.current?.focus()
  }
  const argsRef = useRef(args)
  argsRef.current = args
  const runRef = useRef(onRun)
  runRef.current = onRun
  const stepped = active && (scrollForMore?.(args.q) ?? false)
  const listRef = useRef<HTMLDivElement>(null)
  useEscape(onClose, 'panel')

  useEffect(() => {
    if (!active) return
    const t = time().after(300, () => runRef.current(argsRef.current, true))
    return () => t()
  }, [args.q, args.from, args.channel, hasFile, args.beforeTs, args.afterTs, narrowKey, active])

  const more = useCallback(() => runRef.current(argsRef.current, false), [])

  const dateField = (
    label: string,
    value: string,
    onChange: (value: string) => void,
    max?: string
  ) => (
    <label className="min-w-0 grow text-xs text-on-surface-variant">
      <Row as="span" gap="xs" lineGap="2xs" wrap>
        <span className="w-10">{label}</span>
        <TextField
          type="date"
          value={value}
          max={max}
          onChange={e => onChange(e.target.value)}
          size="sm"
          fill={false}
          place="min-w-0 max-w-full grow"
          named="outside"
        />
      </Row>
    </label>
  )

  return (
    <div className="flex h-full w-full flex-col bg-surface-container-low">
      <PanelHeader
        actor={peer ? <PeerActorTag header /> : <ViewActorTag header />}
        icon={Search}
        title="Search"
        closeTitle="Close search"
        onClose={onClose}
      />
      <Inset
        pad="md"
        inset="bar"
        gap="xs"
        border="bottom"
        look="max-h-dvh-50"
        place="shrink-0 overflow-y-auto"
      >
        <TextField
          ref={inputRef}
          value={q}
          onChange={e => setQ(e.target.value)}
          data-message-search
          label="Search messages"
          labelShown={false}
          placeholder="Search messages"
          autoFocus
        />
        {chips.length > 0 && (
          <Row gap="xs" wrap>
            {chips.map(c => {
              const bad = c.invalid || (unplaced && c.label.toLowerCase().startsWith('in:'))
              return (
                <Chip
                  key={c.key}
                  on={!bad}
                  icon={bad ? CircleAlert : X}
                  title={
                    bad
                      ? labelWith`Not a filter here: ${notAName(c.label)}. Remove`
                      : labelWith`Remove ${notAName(c.label)}`
                  }
                  label={labelWith`Remove ${notAName(c.label)}`}
                  onClick={() => {
                    setQ(c.without)
                    inputRef.current?.focus()
                  }}
                >
                  {c.label}
                </Chip>
              )
            })}
          </Row>
        )}
        <Row gap="xs" wrap>
          <TextField
            basis={28}
            grow
            value={from}
            onChange={e => setFrom(e.target.value)}
            placeholder="from: user"
            size="sm"
            fill={false}
            label="Filter by author"
            labelShown={false}
          />
          {channels && (
            <Select
              muted
              value={channelId}
              onChange={e => setChannelId(e.target.value)}
              size="sm"
              basis={28}
              grow
              place="max-w-full"
              label="Filter by channel"
              labelShown={false}
            >
              <option value="">in: any channel</option>
              {channels.map(c => (
                <option key={c.id} value={c.id}>
                  in: #{mask(c.name)}
                </option>
              ))}
            </Select>
          )}
          <Chip on={hasFile} title="Only messages with a file" onClick={() => setHasFile(v => !v)}>
            has:file
          </Chip>
        </Row>
        <Row gap="xs" wrap>
          {dateField('before', before, setBefore)}
          {dateField('after', after, setAfter)}
        </Row>
        {note && <p className="text-xs wrap-anywhere text-on-surface-variant">{note}</p>}
      </Inset>
      <div ref={listRef} className="anchor-none flex-1 overflow-y-auto">
        <Inset pad="sm" safe>
          {!active && (
            <Inset pad="sm" gap="sm" align="center">
              <p className="text-center text-sm text-on-surface-variant">
                Type a query or pick a filter to search.
              </p>
              <Row gap="xs" wrap justify="center">
                {SEARCH_EXAMPLES.map(e => (
                  <Chip key={e.op} as="action" title={e.does} onClick={() => addOp(e.op)}>
                    {e.op}
                  </Chip>
                ))}
              </Row>
            </Inset>
          )}
          {(active || results.status === 'ready') && (
            <Loaded
              load={results}
              what="results"
              skeleton={
                <MessageListSkeleton seed="search" variant="search" label="Loading results" />
              }
              empty={
                <FxLayer area="search_empty" place={null} empty>
                  <Inset pad="sm" gap="sm" align="center">
                    <p role="status" className="text-center text-sm text-on-surface-variant">
                      No results.
                    </p>
                    <SeasonGlyph />
                  </Inset>
                </FxLayer>
              }
            >
              {found => (
                <Hits found={found} active={active} stepped={stepped} list={listRef} more={more} />
              )}
            </Loaded>
          )}
        </Inset>
      </div>
    </div>
  )
}

// The hits of a search, with the way to its next page: on sight, or (`stepped`) one page for each
// scroll to the end and a button. A page that failed says so under the hits.
function Hits({
  found,
  active,
  stepped,
  list,
  more,
}: {
  found: SearchState
  // Whether a search is typed: without one the hits of the last search stay, with no next page.
  active: boolean
  stepped: boolean
  list: RefObject<HTMLDivElement | null>
  more: () => void
}) {
  const { hits, loading, hasMore, pageKey, failure } = found
  const steppedRef = useRef(stepped)
  steppedRef.current = stepped
  const pageRef = useRef(pageKey)
  pageRef.current = pageKey
  const [end] = useState(endOfList)
  const endShown = useCallback(() => {
    if (end.sight(true, pageRef.current, steppedRef.current)) more()
  }, [end, more])
  const endHidden = useCallback(() => {
    end.sight(false, pageRef.current, steppedRef.current)
  }, [end])
  useEffect(() => {
    const el = list.current
    if (!el) return
    const scrolled = () => {
      if (end.scroll(el.scrollTop, pageRef.current, steppedRef.current)) more()
    }
    el.addEventListener('scroll', scrolled, { passive: true })
    return () => el.removeEventListener('scroll', scrolled)
  }, [list, end, more])
  return (
    <>
      {hits.length > 0 && (
        <NavigationList as="ul" aria-label="Search results">
          {hits.map(r => (
            <li key={r.key}>
              <Hit r={r} />
            </li>
          ))}
        </NavigationList>
      )}
      {!active ? null : failure !== null ? (
        <FailureNotice error={failure} lead="Could not load more results." retry={more} />
      ) : (
        <>
          {hasMore && <Sentinel key={pageKey} onVisible={endShown} onHidden={endHidden} />}
          {stepped && (hasMore || loading) && (
            <div className="flex min-h-9 items-center justify-center">
              {loading ? (
                <p className="text-xs text-on-surface-variant">Searching</p>
              ) : (
                <Button onClick={more}>Search older messages</Button>
              )}
            </div>
          )}
          {loading && !stepped && (
            <Inset pad="sm">
              <p className="text-center text-xs text-on-surface-variant">Searching</p>
            </Inset>
          )}
        </>
      )}
    </>
  )
}

// The search panel of a hosted server or DM, or of a P2P room or conversation.
export default function SearchPanel() {
  const account = useAccount()
  const here = useFeature(search)
  return <SearchOf of={isUnsupported(here) ? accountSearch(account) : here} />
}

function ClosedSearch({ line, peer, close }: { line: string; peer: boolean; close: () => void }) {
  useEscape(close, 'panel')
  return (
    <div className="flex h-full w-full flex-col bg-surface-container-low">
      <PanelHeader
        actor={peer ? <PeerActorTag header /> : <ViewActorTag header />}
        icon={Search}
        title="Search"
        closeTitle="Close search"
        onClose={close}
      />
      <Inset pad="md">
        <Unavailable line={line}>
          <span>Search messages</span>
        </Unavailable>
      </Inset>
    </div>
  )
}

function SearchOf({ of }: { of: SearchFeature }) {
  const state = useLive(of.state)
  const results = useLoad(of.results)
  useEffect(() => of.watch(), [of])
  if (state.off) return <ClosedSearch line={state.off} peer={state.byIdentity} close={of.close} />
  return (
    <SearchView
      peer={state.byIdentity}
      channels={state.channels}
      results={results}
      seed={state.seed ?? undefined}
      note={state.note}
      scrollForMore={of.steps}
      onRun={of.run}
      onClose={of.close}
    />
  )
}
