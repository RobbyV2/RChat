'use client'

import { useId, useMemo, useState, type ReactNode } from 'react'
import { ArrowUp, RefreshCw, Search, Settings2 } from 'lucide-react'
import type { ApAccount } from '../../lib/api/gen'
import { activityPub, type ActivityPubClient } from '../../lib/activitypub/client'
import { changedAccount, parseHandle, permissions, viewer } from '../../lib/activitypub/model'
import { useAccount, useStore } from '../../lib/client/react'
import { fieldLabelLook } from '../../lib/controls'
import type { Page } from '../../lib/load'
import { accountLabel } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import {
  refreshSocialAccess,
  socialAccess,
  useSocialAccess,
} from '../../lib/profile_posts/social_access'
import { homeHost } from '../../lib/remote/servers'
import { Button, Tab } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, Refreshed, useAccountWork, useRefreshOn, useRefreshWhen } from '../loaded'
import { Name, NameInput } from '../name'
import { FieldError, Note } from '../ui'
import { AccountActions, ActorName } from './actions'
import { FederatedPost, YourInteraction } from './posts'

// Hold one page of text. Returning to a previous page rechecks visibility
// on the account's server, even if the post was visible a moment ago.
function Pages<T>({
  client,
  read,
  what,
  empty,
  children,
}: {
  client: ActivityPubClient
  read: (cursor: string | null, signal: AbortSignal) => Promise<Page<T>>
  what: string
  empty: ReactNode
  children: (item: T, update: (apply: (items: T[]) => T[]) => void) => ReactNode
}) {
  const [history, move] = useState<string[]>([])
  const cursor = history.at(-1) ?? null
  const [load, source] = useAccountWork(
    (_, signal) => read(cursor, signal),
    [read, cursor],
    cursor === null ? { everyMs: 60_000 } : undefined
  )
  useRefreshWhen(source, useLive(client.revision))
  useRefreshOn(source, { front: true })
  const update = (apply: (items: T[]) => T[]) =>
    source.change(page => ({ ...page, items: apply(page.items) }))
  return (
    <Stack gap="sm">
      <Row gap="xs" justify="between" wrap>
        <h3 className="font-medium">{what}</h3>
        <Button
          icon={cursor ? ArrowUp : RefreshCw}
          place="ml-auto max-w-full"
          onClick={() => (cursor ? move([]) : source.refresh())}
        >
          {cursor ? 'Back to latest' : 'Refresh'}
        </Button>
      </Row>
      <Refreshed<Page<T> | null> load={load} known={null} what={what.toLowerCase()}>
        {(page, notice) => {
          // Never leave old remote text on screen after an access refusal.
          if (notice || !page) return notice
          const next = page.next
          return (
            <>
              {page.items.length ? (
                page.items.map(item => children(item, update))
              ) : cursor || next ? (
                <Note>No visible items on this page.</Note>
              ) : (
                empty
              )}
              {(cursor || next) && (
                <Row as="nav" aria-label={what + ' pages'} gap="xs" wrap>
                  {cursor && (
                    <Button onClick={() => move(h => h.slice(0, -1))}>Previous page</Button>
                  )}
                  {next && !history.includes(next) && (
                    <Button place="ml-auto" onClick={() => move(h => [...h, next])}>
                      Next page
                    </Button>
                  )}
                </Row>
              )}
            </>
          )
        }}
      </Refreshed>
    </Stack>
  )
}

function Person({
  client,
  actor,
  update,
}: {
  client: ActivityPubClient
  actor: ApAccount
  update: (actor: ApAccount) => void
}) {
  return (
    <Surface as="article" gap="xs" pad="md" radius="lg" tone="low">
      <ActorName actor={actor} />
      <AccountActions client={client} actor={actor} update={update} />
    </Surface>
  )
}

function Result({ client, handle }: { client: ActivityPubClient; handle: string }) {
  const [load, source] = useAccountWork(
    (_, signal) => client.discover(handle, signal),
    [client, handle]
  )
  return (
    <Loaded load={load} what="the remote account">
      {actor => <Person client={client} actor={actor} update={next => source.change(() => next)} />}
    </Loaded>
  )
}

function People({ client }: { client: ActivityPubClient }) {
  const [text, edit] = useState('')
  const [search, find] = useState<string | null>(null)
  const [invalid, warn] = useState(false)
  const hint = useId()
  return (
    <Stack gap="sm">
      {client.can.receive && (
        <Stack
          as="form"
          gap="xs"
          onSubmit={event => {
            event.preventDefault()
            const handle = parseHandle(text)
            warn(!handle)
            find(handle)
          }}
        >
          <Row gap="sm" align="end" wrap>
            <Stack as="label" gap="2xs" place="max-w-full grow basis-44">
              <span className={fieldLabelLook}>ActivityPub address</span>
              <NameInput
                value={text}
                placeholder="@name@server.example"
                dir="ltr"
                autoCapitalize="none"
                autoComplete="off"
                autoCorrect="off"
                spellCheck={false}
                aria-describedby={hint}
                aria-invalid={invalid}
                onChange={event => {
                  edit(event.target.value)
                  warn(false)
                  find(null)
                }}
              />
            </Stack>
            <Button
              variant="filled"
              size="md"
              icon={Search}
              type="submit"
              disabled={!text.trim() || !!search}
            >
              Find
            </Button>
          </Row>
          <p id={hint} className="text-xs text-on-surface-variant">
            Your server contacts the other server when you choose Find.
          </p>
          <FieldError message={invalid ? 'Enter an address like @name@server.example.' : null} />
        </Stack>
      )}
      {search ? (
        <>
          <Result key={search} client={client} handle={search} />
          <Button
            place="self-start"
            onClick={() => {
              edit('')
              find(null)
            }}
          >
            Show managed accounts
          </Button>
        </>
      ) : (
        <Pages
          client={client}
          read={client.accounts}
          what="Managed accounts"
          empty={<Note>No follows, pending requests, mutes or blocks.</Note>}
        >
          {(actor, update) => (
            <Person
              key={actor.id}
              client={client}
              actor={actor}
              update={next => update(rows => rows.map(row => (row.id === next.id ? next : row)))}
            />
          )}
        </Pages>
      )}
    </Stack>
  )
}

type Section = 'posts' | 'people' | 'activity'

export function FederatedSections({
  client,
  management = false,
}: {
  client: ActivityPubClient
  management?: boolean
}) {
  const { can } = client
  const [section, select] = useState<Section>(can.feed ? 'posts' : 'people')
  const id = useId()
  const tab = (value: Section, label: string) => (
    <Tab
      id={id + value}
      aria-controls={id}
      selected={section === value}
      place="min-w-0 max-w-full grow"
      onClick={() => select(value)}
    >
      {label}
    </Tab>
  )
  return (
    <Stack gap="sm" look="wrap-anywhere">
      {management ? null : !can.receive ? (
        <Note>
          Receiving ActivityPub posts is off. You can still manage accounts and withdraw past
          interactions.
        </Note>
      ) : !can.publish ? (
        <Note>Following and reacting require public posts and ActivityPub publishing.</Note>
      ) : !can.feed ? (
        <Note>Turn on feeds and follows in Posts and feeds to read updates here.</Note>
      ) : null}
      <Row gap="2xs" wrap role="tablist" aria-label="ActivityPub">
        {can.feed && tab('posts', 'Posts')}
        {tab('people', 'Accounts')}
        {tab('activity', 'Your activity')}
      </Row>
      <Stack role="tabpanel" id={id} aria-labelledby={id + section} gap="sm">
        {section === 'posts' && can.feed ? (
          <>
            {can.like && (
              <Note>Likes go to the author’s server. Boosts and replies are public.</Note>
            )}
            <Pages
              key="posts"
              client={client}
              read={client.posts}
              what="Latest posts"
              empty={
                <Stack gap="xs" align="start">
                  <Note>
                    New public posts will appear here after someone accepts your follow request.
                  </Note>
                  <Button icon={Search} variant="tonal" onClick={() => select('people')}>
                    Find an account
                  </Button>
                </Stack>
              }
            >
              {(post, update) => (
                <FederatedPost
                  key={post.activity}
                  post={post}
                  client={client}
                  update={actor => update(items => changedAccount(items, actor))}
                  reacted={(kind, active) =>
                    update(items =>
                      items.map(row =>
                        row.id === post.id
                          ? { ...row, [kind === 'like' ? 'liked' : 'announced']: active }
                          : row
                      )
                    )
                  }
                />
              )}
            </Pages>
          </>
        ) : section === 'activity' ? (
          <>
            <Note>
              Withdraw a reply, like or boost here even if the original post is no longer visible.
            </Note>
            <Pages
              key="activity"
              client={client}
              read={client.interactions}
              what="Your interactions"
              empty={<Note>No replies, likes or boosts to withdraw.</Note>}
            >
              {(item, update) => (
                <YourInteraction
                  key={item.id}
                  client={client}
                  item={item}
                  remove={() => update(items => items.filter(row => row.id !== item.id))}
                />
              )}
            </Pages>
          </>
        ) : (
          <People client={client} />
        )}
      </Stack>
    </Stack>
  )
}

function useActivityPub(management: boolean) {
  const account = useAccount()
  const user = useStore(viewer)
  const policy = useSocialAccess()
  const session = account.lifetime.sessionMark()
  const client = useMemo(() => {
    if (!policy || !user) return null
    const can = permissions(management ? { ...policy, activitypub: false } : policy)
    return activityPub(account, can, () => socialAccess(account).get() === policy)
  }, [account, user, policy, session, management])
  return { account, user, client, key: JSON.stringify([account.renderKey, user, client?.can]) }
}

// Embedded in personal settings, including after opt-out. This surface can
// never discover actors, read posts or publish, even if access later changes.
export function ActivityPubConnections() {
  const { client, key } = useActivityPub(true)
  return client ? <FederatedSections key={key} client={client} management /> : null
}

export function ActivityPubFeed() {
  const { account, user, client, key } = useActivityPub(false)
  const host = useStore(homeHost) || account.conn.host
  if (!user) return null
  return (
    <Stack as="section" gap="sm" place="min-w-0">
      <Row gap="sm" wrap justify="between">
        <Stack gap="2xs" place="min-w-0">
          <h2 className="font-medium">ActivityPub</h2>
          <Name before="@" of={accountLabel(user + '@' + host)} look="text-sm wrap-anywhere" />
        </Stack>
        <Button
          icon={Settings2}
          onClick={() =>
            account.store
              .getState()
              .openDialog({ kind: 'settings', section: 'social', focus: 'activitypub' })
          }
        >
          Posts and feeds
        </Button>
      </Row>
      {client ? (
        <FederatedSections key={key} client={client} />
      ) : (
        <Row gap="xs" wrap>
          <Note>ActivityPub settings are unavailable.</Note>
          <Button icon={RefreshCw} onClick={() => refreshSocialAccess(account)}>
            Check again
          </Button>
        </Row>
      )}
    </Stack>
  )
}
