'use client'

import { useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import { Ellipsis, Filter, LayoutGrid, List, Pin, Plus, Settings } from 'lucide-react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { useStore } from '../../lib/client/react'
import { clip } from '../../lib/p2p/rate'
import { useMask } from '../../lib/store'
import { personCalled } from '../../lib/names'
import {
  currentQuery,
  listed,
  readQuery,
  STATUSES,
  WINDOWS,
  type Card,
  type Query,
} from '../../lib/forum/query'
import {
  canPost,
  composeTypes,
  PEER_VOTE_PRIVACY,
  POST_TYPES,
  sortChoices,
  withActivity,
} from '../../lib/forum/rules'
import { P2pRoom } from '../../lib/place/place'
import { useLive } from '../../lib/place/react'
import { roomSwitches } from '../../lib/place/features'
import { shownOf, type ShownRow } from '../../lib/place/shown'
import { composeAt } from '../../lib/place/use_composer'
import { messagesAt } from '../../lib/place/use_messages'
import { useGate } from '../composer_gate'
import { useNow } from '../timeout_dialog'
import { longPress } from '../context_menu'
import { Button, CheckRow, IconButton, ListRow, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { Covered } from '../covered'
import { Dialog, Masked } from '../ui'
import { RuleHideOffer, useRuleHidden } from '../p2p/rule_hide'
import { Pick, Tags } from './fields'
import { PostComposer, type Forum } from './compose'
import { plain, PostActions, VoteControl } from './post_actions'
import { ForumSettings } from './settings'

const PAGE = 50
const empty = (forum: Forum) => readQuery(new URLSearchParams(), forum.options)

function Filters({
  forum,
  initial,
  apply,
  close,
}: {
  forum: Forum
  initial: Query
  apply(query: Query): void
  close(): void
}) {
  const [value, set] = useState(initial)
  const patch = (change: Partial<Query>) => set({ ...value, ...change })
  const sorts = sortChoices(forum.options.votes)
  return (
    <Dialog top title="Filter posts" onClose={close}>
      <Stack
        gap="lg"
        as="form"
        onSubmit={e => {
          e.preventDefault()
          apply(value)
        }}
      >
        {!value.faq && (
          <>
            <Pick
              label="Sort by"
              choices={sorts}
              value={value.sort}
              onChange={sort => patch({ sort })}
            />
            {value.sort === 'top' && (
              <Pick
                label="Time period"
                choices={WINDOWS}
                value={value.window}
                onChange={window => patch({ window })}
              />
            )}
            <Pick
              label="Status"
              choices={STATUSES}
              value={value.status}
              onChange={status => patch({ status })}
            />
          </>
        )}
        <Pick
          label="Post type"
          choices={['', ...POST_TYPES] as const}
          value={value.type ?? ''}
          onChange={type => patch({ type: type || null })}
        />
        {!!forum.options.tags.length && (
          <Stack gap="xs">
            <p className="text-sm">Tags</p>
            <Tags
              options={forum.options.tags}
              values={value.tags}
              onChange={tags => patch({ tags })}
            />
            {value.tags.length > 1 && (
              <CheckRow
                label="Match every selected tag"
                checked={value.match === 'all'}
                onChange={yes => patch({ match: yes ? 'all' : 'any' })}
              />
            )}
          </Stack>
        )}
        <Row justify="end" gap="sm" wrap>
          <Button onClick={() => set({ ...empty(forum), faq: value.faq })}>Reset</Button>
          <Button type="submit" variant="filled">
            Apply filters
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

function PostCard({
  card,
  position,
  size,
  forum,
  open,
  actions,
}: {
  card: Card<ShownRow>
  position: number
  size: number
  forum: Forum
  open(): void
  actions(): void
}) {
  const id = useId()
  const mask = useMask()
  const {
    state,
    replies,
    row: { m, p },
  } = card
  const own = forum.actor.id === p.sender
  const tags = forum.options.tags.filter(t => state.tags.includes(t.id))
  const description = [
    state.ptype,
    state.closed && 'closed',
    state.locked && 'locked',
    state.answer && 'solved',
    state.archived && 'archived',
    state.wiki && 'wiki',
    p.failed ? 'delivery failed' : p.pending ? 'pending' : null,
    ...tags.map(t => mask(t.name)),
  ]
    .filter(Boolean)
    .join(' · ')
  return (
    <Surface
      as="article"
      tone="low"
      pad="sm"
      gap="xs"
      radius="lg"
      place="min-w-0"
      aria-labelledby={id}
      aria-describedby={id + '-about'}
      aria-posinset={position}
      aria-setsize={size}
    >
      <ListRow
        wrap
        data-post-link
        label={
          <Covered what="preview" id={id} look="font-medium">
            {state.title}
          </Covered>
        }
        leading={state.pin !== null && <Pin aria-label="Pinned" size={16} className="shrink-0" />}
        description={
          card.body && (
            <Covered what="preview" look="line-clamp-3">
              {clip(card.body, 180)}
            </Covered>
          )
        }
        onClick={open}
        {...longPress(actions)}
      />
      <Surface tone="plain" pad="md" inset="sides" gap="xs" place="mt-auto" look="wrap-anywhere">
        <Row gap="sm" lineGap="3xs" align="baseline" wrap>
          <Name
            of={personCalled(m.author.display_name, m.author.username, own)}
            fit
            look="truncate"
            place="max-w-full"
          />
          <span className="text-xs text-on-surface-variant">
            {new Date(card.activity * 1000).toLocaleDateString()}
          </span>
        </Row>
        <p className="text-xs text-on-surface-variant" id={id + '-about'}>
          {replies} {replies === 1 ? 'reply' : 'replies'} · {description}
        </p>
        <Row gap="sm" wrap>
          <VoteControl forum={forum} message={p} />
          <IconButton
            icon={Ellipsis}
            label="Post options"
            aria-haspopup="dialog"
            place="ml-auto"
            onClick={actions}
          />
        </Row>
      </Surface>
    </Surface>
  )
}

export function ForumView({
  forum,
  timeline,
  gap,
}: {
  forum: Forum
  timeline(): void
  gap: ReactNode
}) {
  const { ch, room, actor, options } = forum
  const app = useP2pApp()!
  const place = P2pRoom.open(app, room)
  const mask = useMask()
  const list = messagesAt(place)
  const { older } = useLive(list.state)
  const { messages, rows, me } = useLive(shownOf(place))
  const compose = composeAt(place, 'main')
  const { shut } = useGate(compose)
  const polls = !!useLive(compose.state).poll
  const hidden = useRuleHidden(app, room, ch, messages, me)
  const contacts = useP2p(s => s.contacts)
  const roomView = useP2p(s => s.servers[room])
  const switches = roomSwitches(
    roomView,
    useStore(s => s.settings),
    ch
  )
  const search = switches.part('message_search') !== null
  const threads = switches.part('threads') !== null
  const loading = useP2p(s => !!s.chat?.loading)
  const [filters, setQuery] = useState<Query | null>(null)
  const query = useMemo(
    () => (filters ? currentQuery(filters, options) : readQuery(new URLSearchParams(), options)),
    [filters, options]
  )
  const [chosenLayout, setLayout] = useState<typeof options.layout | null>(null)
  const layout = chosenLayout ?? options.layout
  const [count, setCount] = useState(PAGE)
  const [panel, show] = useState<'filters' | 'compose' | 'settings' | null>(null)
  const [target, optionsOf] = useState<string | null>(null)
  const [notice, say] = useState('')
  const now = useNow(true, 60000) / 1000
  const box = useRef<HTMLElement>(null)
  const cards = useMemo(() => {
    if (!hidden.settled || !me || me !== actor.id) return []
    const blocked = new Set(contacts.filter(c => c.state === 'blocked').map(c => c.ik))
    const result: Card<ShownRow>[] = []
    for (const row of rows) {
      const p = row.p
      const post = p.forum?.post
      if (
        !post ||
        post.held ||
        p.unavailable ||
        p.removed ||
        p.slowHidden ||
        p.system ||
        p.thread ||
        p.noThread ||
        p.unreadable ||
        hidden.has(p.id) ||
        blocked.has(p.sender) ||
        (post.editor && blocked.has(post.editor))
      )
        continue
      const activity = (p.lastReply ?? p.ts) / 1000
      const state = withActivity(post.state, options, activity, now)
      const clean = (value: string) => mask(plain(value))
      result.push({
        id: p.id,
        state: { ...state, title: clean(state.title) },
        activity,
        created: p.ts / 1000,
        replies: p.replies ?? 0,
        score: p.forum!.votes.ups - p.forum!.votes.downs,
        body: clean(p.body).replace(/\s+/g, ' ').trim(),
        row,
      })
    }
    return result
  }, [rows, contacts, hidden, me, actor.id, now, options, mask])
  const entries = useMemo(
    () => listed(cards, search ? query : { ...query, q: '' }, now),
    [cards, query, now, search]
  )
  const selected = target && cards.find(c => c.id === target)
  const blocked = canPost(options, actor)
  const writable = !blocked && composeTypes(options, actor, polls).length > 0
  const update = (result: Query | null) => {
    show(null)
    setQuery(result)
    setCount(PAGE)
    if (box.current) box.current.scrollTop = 0
  }
  const key = (e: KeyboardEvent<HTMLElement>) => {
    if (
      !(e.target instanceof HTMLElement) ||
      e.defaultPrevented ||
      e.nativeEvent.isComposing ||
      e.altKey ||
      e.ctrlKey ||
      e.metaKey ||
      panel ||
      target ||
      e.target.closest('input,textarea,select,[contenteditable]')
    )
      return
    const k = e.key.toLowerCase()
    if (k === 'n' && writable && !shut) {
      e.preventDefault()
      show('compose')
    }
    if ((k !== 'j' && k !== 'k') || !box.current) return
    const links = [...box.current.querySelectorAll<HTMLButtonElement>('[data-post-link]')]
    const at = links.findIndex(b => b === e.target)
    const next = at < 0 ? 0 : at + (k === 'j' ? 1 : -1)
    if (!links[next]) return
    e.preventDefault()
    links[next].focus()
  }
  return (
    <Stack gap="none" place="min-h-0 flex-1" onKeyDown={key}>
      <RuleHideOffer room={room} latest={messages.at(-1)?.id ?? null} />
      <Surface
        pad="sm"
        radius="none"
        gap="xs"
        tone="plain"
        border="bottom"
        place="max-h-1/2 shrink-0 overflow-y-auto"
      >
        <Row wrap gap="xs">
          <Button
            aria-pressed={!query.faq}
            variant={!query.faq ? 'tonal' : 'text'}
            onClick={() => update({ ...query, faq: false })}
          >
            Posts
          </Button>
          <Button
            aria-pressed={query.faq}
            variant={query.faq ? 'tonal' : 'text'}
            onClick={() => update({ ...query, faq: true })}
          >
            FAQ
          </Button>
          <IconButton
            icon={Filter}
            size="sm"
            label="Filter posts"
            aria-haspopup="dialog"
            onClick={() => show('filters')}
          />
          <IconButton
            icon={layout === 'list' ? LayoutGrid : List}
            size="sm"
            label={layout === 'list' ? 'Gallery view' : 'List view'}
            onClick={() => setLayout(layout === 'list' ? 'gallery' : 'list')}
          />
          {forum.manage && (
            <IconButton
              icon={Settings}
              size="sm"
              label="Forum settings"
              onClick={() => show('settings')}
              aria-haspopup="dialog"
            />
          )}
          <Button onClick={timeline}>Timeline</Button>
          {writable && (
            <Button
              icon={Plus}
              variant="filled"
              disabled={shut}
              onClick={() => show('compose')}
              place="ml-auto"
            >
              New post
            </Button>
          )}
        </Row>
        {search && (
          <TextField
            type="search"
            label="Search loaded posts"
            labelShown={false}
            placeholder="Search loaded posts"
            grow={false}
            value={query.q}
            maxLength={256}
            autoComplete="off"
            onChange={e => update({ ...query, q: e.target.value })}
          />
        )}
      </Surface>
      <Surface
        ref={box}
        pad="md"
        gap="sm"
        tone="plain"
        radius="none"
        place="min-h-0 flex-1"
        look="overflow-y-auto"
      >
        {options.guidelines && (
          <details>
            <summary className="cursor-pointer text-sm text-primary">Posting guidelines</summary>
            <p className="text-sm whitespace-pre-wrap break-words">
              <Masked text={options.guidelines} />
            </p>
          </details>
        )}
        <Row gap="sm" wrap>
          <p className="text-xs text-on-surface-variant">
            {query.faq
              ? 'Frequently asked questions'
              : query.sort + ' · ' + query.status.replaceAll('_', ' ')}
            {query.type && ' · ' + query.type}
            {query.tags.length > 0 && ' · ' + query.tags.length + ' tags'}
          </p>
          <Button onClick={() => update(null)}>Reset filters</Button>
        </Row>
        {options.votes !== 'off' && (
          <p className="text-xs text-on-surface-variant">{PEER_VOTE_PRIVACY}</p>
        )}
        {notice && (
          <p role="status" className="text-sm">
            {notice}
          </p>
        )}
        {!writable && (
          <p className="text-sm text-on-surface-variant">
            {blocked ?? 'No available post types on this device.'}
          </p>
        )}
        {!entries.length ? (
          <Surface pad="lg" tone="low" gap="sm">
            <p role="status">
              {!hidden.settled || loading
                ? 'Loading posts…'
                : query.faq
                  ? 'No matching FAQ posts on this device.'
                  : cards.length
                    ? 'No loaded posts match these filters.'
                    : 'No posts here yet.'}
            </p>
            {writable && !shut && !cards.length && !loading && hidden.settled && (
              <Button onClick={() => show('compose')}>Start a post</Button>
            )}
          </Surface>
        ) : (
          <Grid
            role="feed"
            aria-label="Forum posts"
            cols={layout === 'gallery' ? 'cards' : 1}
            gap="sm"
          >
            {entries.slice(0, count).map((card, i) => (
              <PostCard
                key={card.id}
                card={card}
                forum={forum}
                position={i + 1}
                size={older.more ? -1 : entries.length}
                actions={() => optionsOf(card.id)}
                open={() => {
                  if (threads) void app.p2pThread.open(card.id)
                  else list.jump(card.id)
                }}
              />
            ))}
          </Grid>
        )}
        {entries.length > count ? (
          <Button onClick={() => setCount(count + PAGE)}>Show more posts</Button>
        ) : (
          older.more && (
            <Button busy={older.loading} onClick={list.loadOlder}>
              Load older posts
            </Button>
          )
        )}
        {gap}
        {!!messages.length && (
          <Button onClick={() => list.markRead(messages.at(-1)!.id)}>Mark forum read</Button>
        )}
      </Surface>
      {panel === 'filters' && (
        <Filters forum={forum} initial={query} apply={update} close={() => show(null)} />
      )}
      {panel === 'settings' && forum.manage && (
        <ForumSettings forum={forum} close={() => show(null)} />
      )}
      {panel === 'compose' && (
        <PostComposer
          forum={forum}
          polls={polls}
          stopped={shut || !writable}
          cards={search && threads ? cards : []}
          onClose={() => show(null)}
          onPosted={(id, warning) => {
            update(null)
            say(warning ? 'Posted. ' + warning : 'Posted.')
            if (threads) void app.p2pThread.open(id)
          }}
        />
      )}
      {selected && (
        <PostActions forum={forum} message={selected.row.p} onClose={() => optionsOf(null)} />
      )}
    </Stack>
  )
}
