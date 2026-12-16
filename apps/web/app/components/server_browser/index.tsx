'use client'

import { ArrowLeft, SlidersHorizontal } from 'lucide-react'
import { useId, useMemo, useRef, useState, type KeyboardEvent } from 'react'
import { useStore } from '../../lib/client/react'
import { accountLabel } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import {
  clearFilter,
  nextCard,
  type Filter,
  type Focus,
  type Order,
} from '../../lib/server_browser/catalog'
import { browserSource, type MoreServers } from '../../lib/server_browser/source'
import { Button, Chip, IconButton } from '../controls'
import { ActorScope, useHomeActors } from '../home_actors'
import { Grid, Inset, Row, Stack, Surface } from '../layout'
import { Name, NameInput, NameSelect } from '../name'
import { Notice } from '../notices'
import { FieldError } from '../ui'
import { Card } from './card'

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

function More({ page }: { page: MoreServers }) {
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
        Load more from <Name of={accountLabel(page.name)} />
      </Button>
      <FieldError message={failed ? 'Could not load more servers. Try again.' : null} />
    </Stack>
  )
}

const origins = new Map([
  ['hosted', 'Hosted'],
  ['peer', 'P2P'],
])
const cardSelector = 'button[data-server-card]'

function navigate(e: KeyboardEvent<HTMLButtonElement>) {
  if (
    e.altKey ||
    e.ctrlKey ||
    e.metaKey ||
    e.shiftKey ||
    !['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)
  )
    return
  const grid = e.currentTarget.closest('ul')
  if (!grid) return
  const buttons = Array.from(grid.querySelectorAll<HTMLButtonElement>(cardSelector))
  const style = getComputedStyle(grid)
  const next = nextCard(
    e.key,
    buttons.indexOf(e.currentTarget),
    style.gridTemplateColumns.split(/\s+/).length,
    buttons.length,
    style.direction === 'rtl'
  )
  if (next === null) return
  e.preventDefault()
  e.stopPropagation()
  buttons[next].focus()
}

export function ServerBrowser({ back }: { back(): void }) {
  const actors = useHomeActors()
  const streamer = useStore(s => s.streamer)
  const byKey = useMemo(() => new Map(actors.map(actor => [actor.key, actor])), [actors])
  const source = useMemo(() => browserSource(actors, streamer), [actors, streamer])
  const data = useLive(source)
  const [filter, set] = useState<Filter>(clearFilter)
  const [expanded, expand] = useState(false)
  const [failure, fail] = useState<string | null>(null)
  const search = useRef<HTMLInputElement>(null)
  const grid = useRef<HTMLElement>(null)
  const extra = useId()
  const result = useMemo(() => data.search(filter), [filter, data])
  const { items } = result
  const filters = [filter.source, filter.actor, filter.folder, filter.topic].filter(Boolean).length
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
      aria-label="Server browser"
      pad="lg"
      gap="lg"
      place="min-w-0 flex-1 overflow-y-auto"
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
                    source: source === 'peer' || source === 'hosted' ? source : null,
                    actor: null,
                    folder: null,
                    topic: null,
                  })
                }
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
      {failure && <Notice line={failure} tone="error" />}
      {items.length ? (
        <Grid as="ul" ref={grid} cols="cards" gap="md" aria-label="Joined servers">
          {items.map(card => {
            const actor = byKey.get(card.actor)
            return actor ? (
              <ActorScope key={card.key} actor={actor}>
                <Card card={card} failure={fail} keyDown={navigate} />
              </ActorScope>
            ) : null
          })}
        </Grid>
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
      {data.more.length > 0 && (
        <Row gap="sm" wrap>
          {data.more.map(page => (
            <More key={page.key} page={page} />
          ))}
        </Row>
      )}
    </Inset>
  )
}
