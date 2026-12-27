'use client'

import { useEffect, useId, useMemo, useRef, useState } from 'react'
import {
  ArrowLeft,
  Bell,
  Bookmark,
  ChevronDown,
  Heart,
  Library,
  Newspaper,
  PenLine,
  Search,
  Settings2,
  UserRound,
} from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { useP2pApp } from '../../lib/client/p2p_react'
import { feedAvailable } from '../../lib/feed_navigation'
import { useLive } from '../../lib/place/react'
import { feedRequest } from '../../lib/profile_posts/open_feed'
import { feedReaders, guestReader, type FeedReader } from '../../lib/profile_posts/readers'
import { refreshSocialAccess } from '../../lib/profile_posts/social_access'
import { available, defaultSection, type Section } from '../../lib/profile_posts/timeline'
import { Button, IconButton } from '../controls'
import { useHomeActors } from '../home_actors'
import { Inset, Row, Stack, Surface } from '../layout'
import { Dialog } from '../ui'
import { Alerts, Discover, Federated } from './explore'
import { Following } from './following'
import { IdentityPicker, ReaderName, Scope, openAs } from './identities'
import { PostList } from './list'
import { PostEditor } from './post'
import { TimelineView } from './timeline'

const timelines = [
  ['following', 'Following'],
  ['for_you', 'For you'],
  ['local', 'Local'],
  ['media', 'Media'],
  ['federated', 'Federated'],
] as const

const library = [
  ['bookmarks', 'Bookmarks', Bookmark],
  ['favourites', 'Favourites', Heart],
  ['alerts', 'Alerts', Bell],
  ['mine', 'My posts', UserRound],
] as const

type Pick = {
  section: Section
  following: string[]
  actor?: string
}

function Writer({ reader, done }: { reader: FeedReader; done: () => void }) {
  // A slow upload must not close a different identity's editor.
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  return (
    <PostEditor
      source={reader.source}
      cancel={done}
      saved={() => {
        if (mounted.current && reader.current()) done()
      }}
    />
  )
}

function Single({
  reader,
  section,
  close,
  show,
}: {
  reader: FeedReader
  section: Section
  close: () => void
  show: (section: Section) => void
}) {
  const open = openAs(reader, close)
  if (!available(reader, section)) return null
  switch (section) {
    case 'for_you':
    case 'local':
    case 'media':
    case 'bookmarks':
    case 'favourites':
      return <TimelineView reader={reader} mode={section} close={close} />
    case 'federated':
      return <Federated reader={reader} close={close} />
    case 'alerts':
      return <Alerts reader={reader} close={close} />
    case 'write':
      return <Writer reader={reader} done={() => show('mine')} />
    case 'mine':
      return (
        <PostList source={reader.source} view={{ author: reader.source.viewer! }} open={open} />
      )
    case 'people':
      return <Discover reader={reader} close={close} />
    default:
      return null
  }
}

export function NewsFeed({
  readers,
  initial,
  close,
  requested,
}: {
  readers: FeedReader[]
  initial: string | undefined
  close: () => void
  requested?: Section
}) {
  const first = readers.find(reader => reader.key === initial)
  const [choice, choose] = useState<Pick | null>(null)
  const [expanded, expand] = useState(false)
  const tools = useId()
  const trigger = useRef<HTMLButtonElement>(null)
  // The account's preference can arrive after the first paint. A deliberate
  // choice of account or timeline takes precedence for the rest of this view.
  const defaults = useMemo<Pick>(
    () => ({
      section: requested ?? (first ? defaultSection(first) : 'following'),
      following: first ? [first.key] : [],
      actor: first?.key,
    }),
    [first, requested]
  )
  const picked = choice ?? defaults
  const { section, following, actor } = picked
  const combined = section === 'following'
  const candidates = useMemo(
    () => readers.filter(reader => available(reader, section)),
    [readers, section]
  )
  const selected = useMemo(
    () => candidates.filter(reader => following.includes(reader.key)),
    [candidates, following]
  )
  const writer = candidates.find(reader => reader.key === actor)
  const reader = combined ? (selected.length === 1 ? selected[0] : undefined) : writer
  const keys = combined ? following : actor ? [actor] : []
  const can = (next: Section) => readers.some(r => available(r, next))
  const show = (next: Section) => {
    if (expanded) expand(false)
    // Do not choose a writer for a combined timeline. Even if some identities
    // have since signed out, a switch to one account must remain explicit.
    const single = combined ? (following.length === 1 ? following[0] : undefined) : actor
    choose({ section: next, following, actor: single })
  }
  const change = (next: string[]) =>
    choose(combined ? { ...picked, following: next } : { ...picked, actor: next[0] })
  const label = combined ? 'Show updates for' : section === 'write' ? 'Publish as' : 'View as'
  const picker = (
    <IdentityPicker
      readers={candidates}
      keys={keys}
      initial={initial}
      multiple={combined}
      label={label}
      change={change}
    />
  )
  const single = !combined && writer
  const currentTool = library.find(([value]) => section === value)
  return (
    <Stack gap="sm">
      <Row as="nav" aria-label="News feed" gap="2xs" wrap>
        {timelines.map(([value, title]) =>
          can(value) ? (
            <Button
              key={value}
              variant={section === value ? 'tonal' : 'text'}
              aria-current={section === value ? 'page' : undefined}
              onClick={() => show(value)}
            >
              {title}
            </Button>
          ) : null
        )}
      </Row>
      <Row as="nav" aria-label="Feed actions" gap="2xs" wrap>
        {can('people') && (
          <Button
            icon={Search}
            variant={section === 'people' ? 'tonal' : 'text'}
            aria-current={section === 'people' ? 'page' : undefined}
            onClick={() => show('people')}
          >
            Discover
          </Button>
        )}
        {library.some(([value]) => can(value)) && (
          <Button
            icon={currentTool?.[2] ?? Library}
            ref={trigger}
            variant={currentTool || expanded ? 'tonal' : 'text'}
            aria-expanded={expanded}
            aria-controls={tools}
            onClick={() => expand(!expanded)}
          >
            {currentTool?.[1] ?? 'Library'}
          </Button>
        )}
        {section !== 'write' && can('write') && (
          <Button place="ml-auto" variant="filled" icon={PenLine} onClick={() => show('write')}>
            New post
          </Button>
        )}
      </Row>
      <div
        id={tools}
        hidden={!expanded}
        onKeyDown={event => {
          if (event.key !== 'Escape') return
          event.stopPropagation()
          expand(false)
          trigger.current?.focus()
        }}
      >
        <Surface pad="xs" tone="low" radius="lg">
          <Row as="nav" aria-label="Library" gap="xs" wrap>
            {library.map(([value, title, icon]) =>
              can(value) ? (
                <Button
                  key={value}
                  icon={icon}
                  variant={section === value ? 'tonal' : 'text'}
                  aria-current={section === value ? 'page' : undefined}
                  onClick={() => {
                    trigger.current?.focus()
                    show(value)
                  }}
                >
                  {title}
                </Button>
              ) : null
            )}
          </Row>
        </Surface>
      </div>
      {reader && candidates.length === 1 ? (
        <Row gap="xs" text="sm" ink="muted" wrap>
          {label}
          <Scope reader={reader}>
            <ReaderName reader={reader} />
          </Scope>
        </Row>
      ) : reader || selected.length ? (
        <details>
          <Row as="summary" gap="xs" text="sm" look="cursor-pointer" wrap>
            <ChevronDown size={16} aria-hidden />
            {label}
            {reader ? (
              <Scope reader={reader}>
                <ReaderName reader={reader} />
              </Scope>
            ) : (
              <span>{selected.length} identities</span>
            )}
          </Row>
          <Inset pad="sm" inset="bar">
            {picker}
          </Inset>
        </details>
      ) : (
        picker
      )}
      {combined && selected.length ? (
        <Following
          key={JSON.stringify(selected.map(r => r.key))}
          readers={selected}
          close={close}
          people={() => show('people')}
        />
      ) : single ? (
        <Scope key={single.key + '/' + section} reader={single}>
          <Single reader={single} section={section} close={close} show={show} />
        </Scope>
      ) : (
        <p role="status" className="text-sm text-on-surface-variant">
          {candidates.length
            ? 'Select a connected identity.'
            : 'No connected identity can open this view.'}
        </p>
      )}
    </Stack>
  )
}

function HostedNews({
  peer = false,
  close,
  requested,
}: {
  peer?: boolean
  close: () => void
  requested?: Section
}) {
  const account = useAccount()
  const app = useP2pApp()
  const actors = useHomeActors()
  const owners = [...new Set([account, ...actors.map(a => a.account)])]
  const ids = owners.map(a => a.renderKey).join(',')
  const readers = useLive(useMemo(() => feedReaders(owners), [ids]))
  const initial = readers.find(
    r => r.account === account && (peer ? r.app && r.app === app : !r.app)
  )
  const streamer = useStore(s => s.streamer)
  if (streamer) return <p role="status">News feed is hidden in streamer mode.</p>
  if (!readers.length)
    return (
      <Stack gap="sm" align="start">
        <p role="status">No connected identities are available.</p>
        <Button onClick={() => refreshSocialAccess(account)}>Check again</Button>
      </Stack>
    )
  return <NewsFeed readers={readers} initial={initial?.key} close={close} requested={requested} />
}

function GuestNews({ requested }: { requested?: Section }) {
  const account = useAccount()
  const settings = useStore(s => s.settings)
  const [media, change] = useState(requested === 'media')
  const reader = useMemo(() => guestReader(account), [account, settings])
  if (!reader?.current()) return null
  const mode = media && available(reader, 'media') ? 'media' : 'local'
  return (
    <Stack gap="md">
      <Row as="nav" aria-label="Public feeds" gap="xs" wrap>
        <Button variant={mode === 'local' ? 'tonal' : 'text'} onClick={() => change(false)}>
          Local
        </Button>
        {available(reader, 'media') && (
          <Button variant={mode === 'media' ? 'tonal' : 'text'} onClick={() => change(true)}>
            Media
          </Button>
        )}
      </Row>
      <p className="text-sm text-on-surface-variant">Browsing public posts as a guest.</p>
      <TimelineView key={mode} reader={reader} mode={mode} close={() => {}} />
    </Stack>
  )
}

export function NewsPage({ back }: { back: () => void }) {
  const account = useAccount()
  const guest = useStore(s => s.guest)
  const request = useLive(feedRequest(account))
  return (
    <Inset
      as="section"
      aria-label="News feed"
      pad="md"
      safe
      place="min-h-0 min-w-0 flex-1 overflow-y-auto"
    >
      <Stack gap="md" place="mx-auto w-full max-w-2xl">
        <Row gap="xs" wrap>
          <IconButton label="Back to Home" icon={ArrowLeft} onClick={back} />
          <h1 className="text-lg font-semibold">News feed</h1>
          {!guest && (
            <IconButton
              label="Posts and feeds settings"
              icon={Settings2}
              place="ml-auto"
              onClick={() =>
                account.store.getState().openDialog({ kind: 'settings', section: 'social' })
              }
            />
          )}
        </Row>
        {guest ? (
          <GuestNews key={request?.id} requested={request?.section} />
        ) : (
          <HostedNews key={request?.id} requested={request?.section} close={() => {}} />
        )}
      </Stack>
    </Inset>
  )
}

export function NewsButton({ peer = false }: { peer?: boolean }) {
  const [open, show] = useState(false)
  const enabled = useStore(feedAvailable)
  const goHome = useStore(s => s.goHome)
  if (!peer && !enabled) return null
  return (
    <>
      <Button variant="tonal" icon={Newspaper} onClick={() => (peer ? show(true) : goHome('feed'))}>
        News feed
      </Button>
      {open && (
        <Dialog title="News feed" full onClose={() => show(false)}>
          <HostedNews peer close={() => show(false)} />
        </Dialog>
      )}
    </>
  )
}
