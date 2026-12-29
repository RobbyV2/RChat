'use client'

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from 'react'
import {
  ArrowLeft,
  Bell,
  Bookmark,
  ChevronDown,
  Ellipsis,
  Heart,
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
import { Button, IconButton, Select } from '../controls'
import { useHomeActors } from '../home_actors'
import { ActionGrid, Inset, Row, Stack, Surface } from '../layout'
import { Dialog } from '../ui'
import { Alerts, Discover, Federated } from './explore'
import { Following } from './following'
import { IdentityPicker, ReaderName, Scope, openAs } from './identities'
import { PostList } from './list'
import { PostEditor } from './post'
import { TimelineView } from './timeline'
import { EventFeed } from '../room/event_feed'
import { ChannelFeed } from './channels'

const timelines = [
  ['following', 'Following'],
  ['channels', 'Channels'],
  ['events', 'Events'],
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
    case 'events':
      return <EventFeed />
    case 'channels':
      return <ChannelFeed reader={reader} close={close} />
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

function Back({ back }: { back?: () => void }) {
  return back && <IconButton label="Back to Home" icon={ArrowLeft} onClick={back} />
}

export function NewsFeed({
  readers,
  initial,
  close,
  requested,
  back,
  settings,
}: {
  back?: () => void
  settings?: () => void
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
  const timeline = useRef<HTMLSelectElement>(null)
  const escape = (event: KeyboardEvent) => {
    if (!expanded || event.key !== 'Escape') return
    event.stopPropagation()
    expand(false)
    trigger.current?.focus()
  }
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
    // The action that opened Discover, the editor or a library view can disappear.
    timeline.current?.focus()
    // Do not choose a writer for a combined timeline. Even if some identities
    // have since signed out, a switch to one account must remain explicit.
    const single = combined ? (following.length === 1 ? following[0] : undefined) : actor
    const active =
      next === 'channels' || next === 'events' ? readers.find(r => available(r, next))?.key : single
    choose({ section: next, following, actor: active })
  }
  const change = (next: string[]) =>
    choose(combined ? { ...picked, following: next } : { ...picked, actor: next[0] })
  const label = combined ? 'Show updates for' : section === 'write' ? 'Publish as' : 'View as'
  const hasFollowing = combined && selected.length > 0
  const needsIdentity = !reader && !hasFollowing
  const picker = (
    <IdentityPicker
      readers={candidates}
      keys={keys}
      initial={initial}
      multiple={combined}
      label={label}
      labelShown={needsIdentity}
      change={change}
    />
  )
  const views = timelines.filter(([value]) => can(value))
  const saved = library.filter(([value]) => can(value))
  const current = saved.find(([value]) => section === value)?.[1]
  const other = section === 'write' ? 'New post' : section === 'people' ? 'Discover' : current
  const more = !!settings || saved.length > 0 || hasFollowing
  const options = (actions?: ReactNode) =>
    more && (
      <div id={tools} hidden={!expanded} onKeyDown={escape}>
        <Surface pad="xs" tone="low" radius="lg" gap="xs">
          {saved.length > 0 && (
            <ActionGrid label="Library">
              {saved.map(([value, title, icon]) => (
                <Button
                  key={value}
                  icon={icon}
                  variant={section === value ? 'tonal' : 'text'}
                  aria-current={section === value ? 'page' : undefined}
                  onClick={() => show(value)}
                >
                  {title}
                </Button>
              ))}
            </ActionGrid>
          )}
          {(actions || settings) && (
            <Row gap="2xs" wrap justify="end">
              {actions}
              {settings && (
                <Button icon={Settings2} onClick={settings}>
                  Posts and feeds settings
                </Button>
              )}
            </Row>
          )}
        </Surface>
      </div>
    )

  return (
    <Stack gap="md">
      <Row as="nav" aria-label="Feed actions" gap="2xs" look="@container" wrap>
        <Row gap="2xs" place="grow basis-44 max-w-full">
          <Back back={back} />
          <Select
            label="Timeline"
            ref={timeline}
            labelShown={false}
            place="max-w-full"
            value={section}
            onChange={event => {
              const next = views.find(([value]) => value === event.target.value)
              if (next) show(next[0])
            }}
          >
            {!views.some(([value]) => section === value) && (
              <option value={section} disabled>
                {other ?? 'Choose a feed'}
              </option>
            )}
            {views.map(([value, title]) => (
              <option key={value} value={value}>
                {title}
              </option>
            ))}
          </Select>
        </Row>
        <Row gap="2xs" place="ml-auto" wrap>
          {can('people') && section !== 'people' && (
            <IconButton
              label="Discover"
              tooltip={combined ? 'Discover people and manage following' : 'Discover'}
              icon={Search}
              onClick={() => show('people')}
            />
          )}
          {section !== 'write' && !(section === 'mine' && writer) && can('write') && (
            <Button
              variant="filled"
              size="md"
              icon={PenLine}
              label="Write"
              title="New post"
              onClick={() => show('write')}
            >
              <span className="@max-sm:hidden">Write</span>
            </Button>
          )}
          {more && (
            <IconButton
              icon={Ellipsis}
              ref={trigger}
              label="More feed actions"
              aria-expanded={expanded}
              aria-controls={tools}
              onKeyDown={escape}
              onClick={() => expand(!expanded)}
            />
          )}
        </Row>
      </Row>
      {needsIdentity ? (
        picker
      ) : candidates.length > 1 ? (
        <details className="group/identities">
          <Row as="summary" gap="xs" text="sm" look="app-target cursor-pointer wrap-anywhere" wrap>
            <Row as="span" gap="2xs">
              <ChevronDown
                size={16}
                aria-hidden
                className="shrink-0 group-open/identities:rotate-180"
              />
              {label}
            </Row>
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
      ) : reader && section === 'write' ? (
        <Row gap="xs" text="sm" ink="muted" wrap>
          {label}
          <Scope reader={reader}>
            <ReaderName reader={reader} />
          </Scope>
        </Row>
      ) : null}
      {hasFollowing ? (
        <Following
          key={JSON.stringify(selected.map(r => r.key))}
          readers={selected}
          close={close}
          people={() => show('people')}
          channels={() => show('channels')}
          renderOptions={options}
        />
      ) : (
        <>
          {options()}
          {!combined && writer ? (
            <Scope key={writer.key + '/' + section} reader={writer}>
              <Single reader={writer} section={section} close={close} show={show} />
            </Scope>
          ) : (
            <p role="status" className="text-sm text-on-surface-variant">
              {candidates.length
                ? 'Select a connected identity.'
                : 'No connected identity can open this view.'}
            </p>
          )}
        </>
      )}
    </Stack>
  )
}

function HostedNews({
  peer = false,
  back,
  close,
  requested,
}: {
  peer?: boolean
  back?: () => void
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
  const settings = back
    ? () => account.store.getState().openDialog({ kind: 'settings', section: 'social' })
    : undefined
  if (streamer || !readers.length)
    return (
      <Stack gap="sm">
        <Row gap="xs" wrap>
          <Back back={back} />
          {settings && (
            <IconButton
              label="Posts and feeds settings"
              icon={Settings2}
              place="ml-auto"
              onClick={settings}
            />
          )}
        </Row>
        <p role="status">
          {streamer
            ? 'News feed is hidden in streamer mode.'
            : 'No connected identities are available.'}
        </p>
        {!streamer && (
          <Button place="self-start" onClick={() => refreshSocialAccess(account)}>
            Check again
          </Button>
        )}
      </Stack>
    )
  return (
    <NewsFeed
      readers={readers}
      initial={initial?.key}
      close={close}
      requested={requested}
      back={back}
      settings={settings}
    />
  )
}

function GuestNews({ requested, back }: { requested?: Section; back: () => void }) {
  const account = useAccount()
  const settings = useStore(s => s.settings)
  const [media, change] = useState(requested === 'media')
  const reader = useMemo(() => guestReader(account), [account, settings])
  if (!reader?.current()) return <Back back={back} />
  const mode = media && available(reader, 'media') ? 'media' : 'local'
  return (
    <Stack gap="md">
      <Row as="nav" aria-label="Public feeds" gap="xs" wrap>
        <Back back={back} />
        <Select
          label="Timeline"
          labelShown={false}
          maxWidth={56}
          value={mode}
          onChange={event => change(event.target.value === 'media')}
        >
          <option value="local">Local</option>
          {available(reader, 'media') && <option value="media">Media</option>}
        </Select>
        <span className="text-sm text-on-surface-variant">Guest</span>
      </Row>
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
        <h1 className="sr-only">News feed</h1>
        {guest ? (
          <GuestNews key={request?.id} back={back} requested={request?.section} />
        ) : (
          <HostedNews key={request?.id} back={back} requested={request?.section} close={() => {}} />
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
