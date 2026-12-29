'use client'

import { useId, useMemo, useRef, useState } from 'react'
import {
  ArrowLeft,
  ArrowUp,
  Eye,
  EyeOff,
  RefreshCw,
  Search,
  UserMinus,
  UserPlus,
} from 'lucide-react'
import type {
  RemoteProfileAddress,
  RemoteProfilePost,
  RemoteProfilePosts,
} from '../../../lib/api/gen'
import { useAccount } from '../../../lib/client/react'
import { handleName, personCalled } from '../../../lib/names'
import { useLive } from '../../../lib/place/react'
import type { PostSource } from '../../../lib/profile_posts/model'
import { feedReaders, type FeedReader } from '../../../lib/profile_posts/readers'
import {
  addressOf,
  canReadRemote,
  followRemote,
  latestRemote,
  REMOTE_GROUP,
  remoteAddress,
  remoteFollowing,
  remotePosts,
  unfollowRemote,
} from '../../../lib/profile_posts/remote'
import { Button, LinkButton, TextField } from '../../controls'
import { Covered } from '../../covered'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAction, useSource } from '../../loaded'
import { Name } from '../../name'
import { MessageTime } from '../../timestamp'
import { FieldError, Masked } from '../../ui'
import { PostText } from '../content'

type Open = (address: RemoteProfileAddress) => void

function Handle({ address }: { address: RemoteProfileAddress }) {
  return (
    <Name of={handleName(addressOf(address), false)} before="@" dir="ltr" look="wrap-anywhere" />
  )
}

// Render plain text only. Neither a media URL nor a local profile lookup
// should be triggered by content supplied by the other instance.
export function RemotePost({
  post,
  author,
}: {
  post: RemoteProfilePost
  author: RemoteProfileAddress
}) {
  const [revealed, reveal] = useState(false)
  const warning = useId()
  const covered = post.sensitive || !!post.content_warning
  return (
    <Surface as="article" tone="low" pad="md" gap="sm" radius="lg">
      <Row gap="xs" justify="between" wrap>
        <Handle address={author} />
        <Row gap="xs" text="xs" ink="muted" wrap>
          <MessageTime ts={post.created_at} className="wrap-anywhere" />
          {post.edited_at !== null && 'Edited'}
        </Row>
      </Row>
      {covered && (
        <Row gap="sm" wrap justify="between">
          <Covered what="status" id={warning} dir="auto" look="font-medium wrap-anywhere">
            <Masked text={post.content_warning || 'Sensitive content'} />
          </Covered>
          <Button
            variant="tonal"
            place="max-w-full"
            icon={revealed ? EyeOff : Eye}
            aria-expanded={revealed}
            aria-describedby={warning}
            onClick={() => reveal(!revealed)}
          >
            {revealed ? 'Hide post' : 'Show post'}
          </Button>
        </Row>
      )}
      {(!covered || revealed) && <PostText text={post.body} />}
    </Surface>
  )
}

function Profile({
  reader,
  address,
  back,
}: {
  reader: FeedReader
  address: RemoteProfileAddress
  back: () => void
}) {
  const [history, move] = useState<number[]>([])
  const before = history.at(-1) ?? null
  const [load, request] = useSource(
    signal => remotePosts(reader, address, before, signal),
    [reader, address, before]
  )
  const action = useAction()
  const change = (page: RemoteProfilePosts) =>
    void action.run(async () => {
      const current = page.following
        ? await unfollowRemote(reader, page)
        : await followRemote(reader, page)
      if (current)
        request.change(old =>
          old?.account === page.account ? { ...old, following: !page.following } : old
        )
    })
  return (
    <Stack gap="sm" place="min-w-0">
      <Row gap="sm" justify="between" wrap>
        <Button icon={ArrowLeft} onClick={back}>
          Remote profiles
        </Button>
        <Button
          icon={before ? ArrowUp : RefreshCw}
          onClick={() => (before ? move([]) : request.retry())}
        >
          {before ? 'Back to latest' : 'Refresh'}
        </Button>
      </Row>
      <Loaded load={load} what="public posts from another RChat instance">
        {page =>
          page ? (
            <>
              <Row gap="sm" justify="between" wrap>
                <Stack gap="2xs" place="min-w-0">
                  <h3 className="font-medium">
                    <Name
                      of={personCalled(page.display_name || page.username, null, false)}
                      look="wrap-anywhere"
                    />
                  </h3>
                  <Handle address={page} />
                </Stack>
                {(page.following || (page.can_follow && reader.policy?.post_follows)) && (
                  <Button
                    busy={action.busy ? 'keep-focus' : false}
                    icon={page.following ? UserMinus : UserPlus}
                    variant={page.following ? 'tonal' : 'filled'}
                    onClick={() => change(page)}
                  >
                    {page.following ? 'Unfollow' : 'Follow'}
                  </Button>
                )}
              </Row>
              <FieldError message={action.error} />
              {!page.posts.length && <p role="status">No visible posts on this page.</p>}
              {page.posts.map(post => (
                <RemotePost
                  key={page.account + '/' + post.id + '/' + post.edited_at}
                  post={post}
                  author={page}
                />
              ))}
              {(before !== null || page.next_before !== null) && (
                <Row as="nav" aria-label="Remote profile pages" gap="sm" wrap>
                  {before !== null && (
                    <Button onClick={() => move(history.slice(0, -1))}>Newer posts</Button>
                  )}
                  {page.next_before !== null && (
                    <Button place="ml-auto" onClick={() => move([...history, page.next_before!])}>
                      Older posts
                    </Button>
                  )}
                </Row>
              )}
            </>
          ) : (
            <p role="status">This profile has no public posts available here.</p>
          )
        }
      </Loaded>
    </Stack>
  )
}

function Recent({ reader, addresses }: { reader: FeedReader; addresses: RemoteProfileAddress[] }) {
  const [load, request] = useSource(
    signal => latestRemote(reader, addresses, signal),
    [reader, addresses]
  )
  return (
    <Stack as="section" gap="sm" aria-label="Recent remote posts">
      <Row gap="sm" justify="between" wrap>
        <h3 className="font-medium">Recent posts</h3>
        <Button icon={RefreshCw} onClick={request.retry}>
          Refresh
        </Button>
      </Row>
      <Loaded load={load} what="recent posts">
        {page =>
          page && (
            <>
              {page.missing > 0 && (
                <p role="status">Some profiles have no updates available here.</p>
              )}
              {!page.missing && !page.items.length && <p role="status">No recent posts.</p>}
              {page.items.map(({ page: author, post }) => (
                <RemotePost
                  key={
                    addressOf(author) + '/' + author.account + '/' + post.id + '/' + post.edited_at
                  }
                  post={post}
                  author={author}
                />
              ))}
            </>
          )
        }
      </Loaded>
    </Stack>
  )
}

function Subscriptions({ reader, open }: { reader: FeedReader; open: Open }) {
  const [load, request] = useSource(signal => remoteFollowing(reader, signal), [reader])
  const rowId = useId()
  const [offset, setOffset] = useState(0)
  const [recent, show] = useState<RemoteProfileAddress[] | null>(null)
  const action = useAction()
  const move = (start: number) => {
    show(null)
    setOffset(start)
  }
  return (
    <Stack gap="sm">
      <h3 className="font-medium">Following on other instances</h3>
      <Loaded load={load} what="remote subscriptions">
        {accounts => {
          const group = accounts.slice(offset, offset + REMOTE_GROUP)
          return (
            <>
              {!group.length && (
                <p role="status" className="text-sm text-on-surface-variant">
                  {canReadRemote(reader)
                    ? 'Open a profile by its full RChat address to follow it here.'
                    : 'You have no remote subscriptions.'}
                </p>
              )}
              {group.map((address, index) => (
                <Row key={addressOf(address)} gap="sm" justify="between" wrap>
                  <span id={rowId + index} className="min-w-0 max-w-full">
                    {canReadRemote(reader) && reader.visible(addressOf(address)) ? (
                      <LinkButton
                        tone="strong"
                        place="min-w-0 max-w-full"
                        onClick={() => open(address)}
                      >
                        <Handle address={address} />
                      </LinkButton>
                    ) : (
                      <Handle address={address} />
                    )}
                  </span>
                  <Button
                    icon={UserMinus}
                    aria-describedby={rowId + index}
                    disabled={action.busy}
                    onClick={() =>
                      void action.run(async () => {
                        if (await unfollowRemote(reader, address)) {
                          move(group.length === 1 ? Math.max(0, offset - REMOTE_GROUP) : offset)
                          request.change(rows =>
                            rows.filter(row => addressOf(row) !== addressOf(address))
                          )
                        }
                      })
                    }
                  >
                    Unfollow
                  </Button>
                </Row>
              ))}
              <FieldError message={action.error} />
              <Row gap="sm" wrap>
                {offset > 0 && (
                  <Button onClick={() => move(offset - REMOTE_GROUP)}>Previous profiles</Button>
                )}
                {accounts.length > offset + REMOTE_GROUP && (
                  <Button onClick={() => move(offset + REMOTE_GROUP)}>More profiles</Button>
                )}
                {group.length > 0 && canReadRemote(reader) && reader.policy?.post_follows && (
                  <Button
                    variant="tonal"
                    aria-expanded={!!recent}
                    onClick={() => show(recent ? null : group)}
                  >
                    {recent ? 'Hide updates' : 'Read updates from these profiles'}
                  </Button>
                )}
              </Row>
              {recent &&
                canReadRemote(reader) &&
                reader.policy?.post_follows &&
                recent.length === group.length &&
                recent.every((item, index) => addressOf(item) === addressOf(group[index])) && (
                  <Recent reader={reader} addresses={recent} />
                )}
            </>
          )
        }}
      </Loaded>
    </Stack>
  )
}

function Panel({ reader }: { reader: FeedReader }) {
  const [input, type] = useState('')
  const [selected, choose] = useState<RemoteProfileAddress | null>(null)
  const title = useRef<HTMLHeadingElement>(null)
  const note = useId()
  const target = remoteAddress(reader.account, input)
  const open = (address: RemoteProfileAddress | null) => {
    choose(address)
    title.current?.focus()
  }
  return (
    <Stack as="section" gap="md" place="min-w-0" aria-label="Other RChat instances">
      <h2 ref={title} tabIndex={-1} className="font-medium">
        Other RChat instances
      </h2>
      {selected && canReadRemote(reader) ? (
        <Profile reader={reader} address={selected} back={() => open(null)} />
      ) : (
        <>
          {canReadRemote(reader) && (
            <Stack
              as="form"
              gap="sm"
              onSubmit={event => {
                event.preventDefault()
                if (target) open(target)
              }}
            >
              <Row gap="sm" align="end" wrap>
                <Stack gap="none" place="max-w-full grow basis-44">
                  <TextField
                    label="RChat address"
                    placeholder="@name@example.org"
                    value={input}
                    dir="ltr"
                    maxLength={462}
                    autoCapitalize="none"
                    autoComplete="off"
                    spellCheck={false}
                    aria-describedby={note}
                    onChange={event => type(event.target.value)}
                  />
                </Stack>
                <Button type="submit" size="md" icon={Search} variant="filled" disabled={!target}>
                  Open profile
                </Button>
              </Row>
              <p id={note} className="text-sm text-on-surface-variant">
                Opening a profile or reading updates shares your RChat address with the other
                instance. Only public posts shared with RChat appear here.
              </p>
            </Stack>
          )}
          <Subscriptions reader={reader} open={open} />
        </>
      )}
    </Stack>
  )
}

export function RemotePosts({ source }: { source: PostSource; close: () => void }) {
  const account = useAccount()
  const readers = useLive(useMemo(() => feedReaders([account]), [account]))
  const reader = readers.find(
    r => !r.app && r.source.viewer === source.viewer && r.source.revision === source.revision
  )
  if (source.kind !== 'hosted' || !source.viewer || !reader?.current()) return null
  return <Panel key={reader.key} reader={reader} />
}
