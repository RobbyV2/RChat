'use client'

import { ArrowLeft, SlidersHorizontal } from 'lucide-react'
import { useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { useStore } from '../../lib/client/react'
import { accountLabel } from '../../lib/names'
import { useLive, useWatch } from '../../lib/place/react'
import { unloadedAccounts, type UnloadedAccount } from '../../lib/server_browser/accounts'
import { connected, watchConnection } from '../../lib/server_browser/offline'
import { clearFilter, type Filter, type Focus, type Order } from '../../lib/server_browser/catalog'
import { browserSource, type BrowserCard, type MoreServers } from '../../lib/server_browser/source'
import { Button, Chip, IconButton } from '../controls'
import { useHomeActors } from '../home_actors'
import { Grid, Inset, Row, Stack, Surface } from '../layout'
import { Name, NameInput, NameSelect } from '../name'
import { Notice } from '../notices'
import { FieldError } from '../ui'
import { CardGrid } from './grid'
import { RemoteServers } from './remote'

const focusNames: Record<Focus, string> = {
  all: 'All',
  unread: 'Unread',
  mentions: 'Mentions',
  pinned: 'Pinned',
  muted: 'Muted',
  voice: 'In voice',
  hidden: 'Hidden',
}
const orders: Record<Order, string> = {
  rail: 'Sidebar order',
  unread: 'Unread first',
  name: 'Name',
  recent: 'Recently visited',
  activity: 'Recent activity',
  joined: 'Recently joined',
  custom: 'Custom order',
}

function Choice({
  options,
  label,
  current,
  change,
  named = true,
}: {
  options: ReadonlyMap<string, string>
  label: string
  current: string | null
  change(value: string | null): void
  named?: boolean
}) {
  const pairs = Array.from(options)
  if (!pairs.length && !current) return null
  const index = pairs.findIndex(([key]) => key === current)
  return (
    <Stack as="label" gap="xs" text="xs" ink="muted">
      {label}
      <NameSelect
        named={named}
        value={index < 0 && current ? 'gone' : String(index)}
        onChange={e => change(pairs[Number(e.target.value)]?.[0] ?? null)}
      >
        <option value="-1">All</option>
        {index < 0 && current && (
          <option value="gone" disabled>
            Unavailable
          </option>
        )}
        {pairs.map(([key, label], i) => (
          <option key={key} value={i}>
            {label}
          </option>
        ))}
      </NameSelect>
    </Stack>
  )
}

function More({ page }: { page: MoreServers | UnloadedAccount }) {
  const [busy, setBusy] = useState(false)
  const [failed, setFailed] = useState(false)
  async function next() {
    if (busy) return
    setBusy(true)
    setFailed(false)
    try {
      await page.load()
    } catch {
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }
  return (
    <Stack gap="sm">
      <Button busy={busy} disabled={busy} variant="tonal" onClick={() => void next()}>
        {'unloaded' in page ? 'Load servers from ' : 'Load more from '}
        <Name of={accountLabel(page.name)} />
      </Button>
      <FieldError message={failed ? 'Could not load servers. Try again.' : null} />
    </Stack>
  )
}

// Membership pages omit channel references. Start with a small group and let
// people include the rest in local searches without opening each server.
function Details({ missing }: { missing: BrowserCard[] }) {
  const [batch, start] = useState<BrowserCard[]>([])
  const [failed, fail] = useState(false)
  useEffect(() => {
    if (!batch.length) return
    let stopped = false
    const load = async () => {
      let error = false
      for (let i = 0; !stopped && i < batch.length; i += 4) {
        const results = await Promise.allSettled(
          batch.slice(i, i + 4).map(card => card.loadDetails?.())
        )
        if (results.some(result => result.status === 'rejected')) error = true
      }
      if (!stopped) {
        fail(error)
        start([])
      }
    }
    void load()
    return () => {
      stopped = true
    }
  }, [batch])
  return (
    <Row gap="sm" wrap text="xs" ink="muted">
      {batch.length ? (
        <span role="status">Loading channels and counts…</span>
      ) : (
        <>
          <Button variant="text" onClick={() => start(missing)}>
            Load channels and counts ({missing.length})
          </Button>
          {failed && <span role="status">Some servers couldn’t be refreshed.</span>}
        </>
      )}
    </Row>
  )
}

const origins = new Map([
  ['hosted', 'Hosted'],
  ['peer', 'P2P'],
  ['remote', 'Remote'],
])
const cardSelector = 'button[data-server-card]'

export function ServerBrowser({ back }: { back(): void }) {
  const actors = useHomeActors()
  const online = useSyncExternalStore(watchConnection, connected, connected)
  const streamer = useStore(s => s.streamer)
  const byKey = useMemo(() => new Map(actors.map(actor => [actor.key, actor])), [actors])
  // Re-project optional network-backed blocks when connectivity changes.
  const source = useMemo(() => browserSource(actors, streamer), [actors, streamer, online])
  const data = useLive(source)
  const unloaded = useWatch(() => unloadedAccounts(streamer), [streamer])
  const [filter, set] = useState<Filter>(clearFilter)
  const [expanded, expand] = useState(false)
  const [failure, fail] = useState<string | null>(null)
  const search = useRef<HTMLInputElement>(null)
  const grid = useRef<HTMLElement>(null)
  useEffect(() => {
    if (window.matchMedia('(pointer: fine)').matches) search.current?.focus()
  }, [])
  const extra = useId()
  const result = useMemo(() => data.search(filter), [filter, data])
  const { items } = result
  const missing = result.scope.filter(card => card.loadDetails)
  const available = unloaded.filter(
    page => filter.source !== 'peer' && (!filter.actor || filter.actor === page.key)
  )
  const more = data.more.filter(
    page =>
      filter.source !== 'peer' &&
      filter.source !== 'remote' &&
      (!filter.actor || filter.actor === page.key)
  )
  const filters = [
    filter.source,
    filter.instance,
    filter.actor,
    filter.folder,
    filter.topic,
  ].filter(Boolean).length
  const reset = () => {
    set(clearFilter)
    search.current?.focus()
  }
  const update = (change: Partial<Filter>) => set(old => ({ ...old, ...change }))
  function choose(focus: Focus) {
    const switchList = (focus === 'hidden') !== (filter.focus === 'hidden')
    update(switchList ? { ...clearFilter, focus, order: filter.order } : { focus })
  }
  return (
    <Inset
      as="section"
      data-browser-scroll=""
      aria-label="Server browser"
      pad="lg"
      gap="lg"
      place="min-w-0 flex-1 overflow-y-auto"
      onKeyDown={e => {
        if (e.nativeEvent.isComposing || e.ctrlKey || e.metaKey || e.altKey) return
        if (
          e.target instanceof HTMLSelectElement ||
          (e.target instanceof HTMLInputElement && e.target !== search.current)
        )
          return
        if (e.key === '/' && e.target !== search.current) {
          e.preventDefault()
          e.stopPropagation()
          search.current?.focus()
        } else if (e.key === 'Escape') {
          e.preventDefault()
          e.stopPropagation()
          if (expanded) expand(false)
          else if (filter.text || filters || filter.focus !== 'all') reset()
          else back()
        }
      }}
    >
      <Stack as="header" gap="sm">
        <Row gap="sm">
          <IconButton label="Back" icon={ArrowLeft} onClick={back} />
          <h1 className="text-lg font-semibold">Servers</h1>
          <span className="text-sm text-on-surface-variant" role="status">
            {items.length === 1 ? '1 result' : items.length + ' results'}
          </span>
        </Row>
        <Row gap="sm">
          <NameInput
            ref={search}
            type="search"
            aria-label="Search joined servers"
            placeholder="Search servers, topics and channels"
            value={filter.text}
            maxLength={240}
            onChange={e => update({ text: e.target.value })}
            onKeyDown={e => {
              if (e.nativeEvent.isComposing) return
              if (e.key === 'ArrowDown' && items.length) {
                e.preventDefault()
                grid.current?.querySelector<HTMLButtonElement>(cardSelector)?.focus()
              } else if (e.key === 'Enter' && items.length === 1) {
                e.preventDefault()
                items[0].open()
              } else if (e.key === 'Escape' && filter.text) {
                e.preventDefault()
                e.stopPropagation()
                update({ text: '' })
              }
            }}
          />
          <Button
            variant={expanded || filters > 0 ? 'tonal' : 'text'}
            icon={SlidersHorizontal}
            aria-expanded={expanded}
            aria-controls={extra}
            onClick={() => expand(!expanded)}
          >
            Filters{filters ? ' (' + filters + ')' : ''}
          </Button>
        </Row>
        <Row gap="sm" wrap role="group" aria-label="Show servers">
          {(Object.keys(focusNames) as Focus[]).map(
            focus =>
              (focus !== 'hidden' || data.hidden > 0 || filter.focus === focus) && (
                <Chip key={focus} on={filter.focus === focus} onClick={() => choose(focus)}>
                  {focusNames[focus]}
                </Chip>
              )
          )}
        </Row>
        <div id={extra} hidden={!expanded}>
          <Surface tone="low" pad="md" gap="sm">
            <Grid cols={{ base: 2, md: 3, lg: 4 }} gap="sm">
              <Stack as="label" gap="xs" text="xs" ink="muted">
                Sort by
                <NameSelect
                  named={false}
                  value={filter.order}
                  onChange={e => update({ order: e.target.value as Order })}
                >
                  {Object.entries(orders).map(([key, name]) => (
                    <option key={key} value={key}>
                      {name}
                    </option>
                  ))}
                </NameSelect>
              </Stack>
              <Choice
                options={origins}
                label="Type"
                named={false}
                current={filter.source}
                change={source =>
                  update({
                    source:
                      source === 'peer' || source === 'hosted' || source === 'remote'
                        ? source
                        : null,
                    instance: null,
                    actor: null,
                    folder: null,
                    topic: null,
                  })
                }
              />
              <Choice
                options={result.instances}
                label="Instance"
                current={filter.instance ?? null}
                change={instance => update({ instance, actor: null, folder: null, topic: null })}
              />
              <Choice
                options={result.actors}
                label="Account"
                current={filter.actor}
                change={actor => update({ actor, folder: null, topic: null })}
              />
              <Choice
                options={result.folders}
                label="Folder"
                current={filter.folder}
                change={folder => update({ folder, topic: null })}
              />
              <Choice
                options={result.topics}
                label="Topic"
                current={filter.topic}
                change={topic => update({ topic })}
              />
            </Grid>
            <Button variant="text" place="self-start" onClick={reset}>
              Clear filters
            </Button>
          </Surface>
        </div>
      </Stack>
      {online && data.feeds.map(feed => <RemoteServers key={feed.actor.key} feed={feed} />)}
      {filter.order === 'custom' && (
        <p className="text-sm text-on-surface-variant">
          Use the arrows to reorder cards within an account. Pinned servers stay on top.
        </p>
      )}
      {!online && (
        <Notice icon="none" line="Offline. Showing servers already loaded on this device." />
      )}
      {online && available.length > 0 && (
        <Row gap="sm" wrap>
          {available.map(page => (
            <More key={page.key} page={page} />
          ))}
        </Row>
      )}
      {online && missing.length > 0 && (
        <Details key={filter.focus === 'hidden' ? 'hidden' : 'shown'} missing={missing} />
      )}
      {failure && <Notice line={failure} tone="error" />}
      {items.length ? (
        <CardGrid
          items={items}
          byKey={byKey}
          grid={grid}
          failure={fail}
          online={online}
          custom={filter.order === 'custom'}
        />
      ) : data.count ? (
        <Notice
          icon="none"
          line={
            filter.focus === 'hidden' && !data.hidden
              ? 'No hidden servers.'
              : 'No servers match your filters.'
          }
        >
          <Button onClick={reset} variant="text">
            Show all servers
          </Button>
        </Notice>
      ) : (
        <Notice icon="none" line="Servers you join on connected accounts will appear here." />
      )}
      {online && more.length > 0 && (
        <Row gap="sm" wrap>
          {more.map(page => (
            <More key={page.key} page={page} />
          ))}
        </Row>
      )}
    </Inset>
  )
}
