'use client'

import { useId, useMemo, useRef, useState } from 'react'
import { ArrowLeft, Minus, Plus, Search } from 'lucide-react'
import type { ProfileTag } from '../../../lib/api/gen'
import { useAccount, useStore } from '../../../lib/client/react'
import { handleName } from '../../../lib/names'
import { useLive } from '../../../lib/place/react'
import type { Post, PostSource } from '../../../lib/profile_posts/model'
import { mutedAuthors } from '../../../lib/profile_posts/mutes'
import { useSocialAccess } from '../../../lib/profile_posts/social_access'
import {
  followTag,
  hashtag,
  listTags,
  postReferences,
  searchPosts,
  tagPosts,
} from '../../../lib/profile_posts/tags'
import { Button, Chip, LinkButton, TextField } from '../../controls'
import { Covered } from '../../covered'
import { Row, Stack } from '../../layout'
import { Loaded, useAccountWork, useAction, useRefreshOn } from '../../loaded'
import { Name } from '../../name'
import { Dialog, FieldError, Masked } from '../../ui'
import { BrowsePages } from '../browse'
import { LinkedProfile } from '../linked_profile'
import { PostCard } from '../post'

type Target = { tag: string } | { author: string }

// A refusal after a visibility change must replace the last readable page.
function useRecheck(retry: () => void) {
  useRefreshOn(
    useMemo(() => ({ refresh: retry }), [retry]),
    { front: true }
  )
}

function Topic({ name }: { name: string }) {
  return (
    <Covered what="status" dir="auto" look="wrap-anywhere">
      #<Masked text={name} />
    </Covered>
  )
}

// A mention is a spelling, not proof that the profile exists. Resolve only
// on activation, in this account's own profile view and access context.
export function PostTags({
  post,
  source,
}: {
  post: Post
  source: PostSource
  changed?: () => void
}) {
  const access = useSocialAccess()
  const blocked = useStore(s => s.blocked)
  const viewer = useStore(s => s.me?.username)
  const [target, open] = useState<Target | null>(null)
  if (
    source.kind !== 'hosted' ||
    !source.viewer ||
    source.viewer !== viewer ||
    !access?.profile_posts ||
    !access.post_tags ||
    blocked[post.author] === true
  )
    return null
  const refs = postReferences(post)
  const tags = access.social_feed && access.post_search ? refs.tags : []
  const mentions = refs.mentions.filter(name => blocked[name] !== true)
  if (!tags.length && !mentions.length) return null
  const close = () => open(null)
  return (
    <Row gap="sm" wrap role="group" aria-label="Hashtags and mentions" text="sm">
      {tags.map(tag => (
        <LinkButton
          key={'#' + tag}
          place="min-w-0 max-w-full"
          onClick={() => open({ tag })}
          aria-haspopup="dialog"
        >
          <span className="sr-only">View public posts tagged </span>
          <Topic name={tag} />
        </LinkButton>
      ))}
      {mentions.map(author => (
        <LinkButton
          key={'@' + author}
          place="min-w-0 max-w-full"
          onClick={() => open({ author })}
          aria-haspopup="dialog"
        >
          <span className="sr-only">Open profile for </span>
          <Name of={handleName(author)} before="@" look="wrap-anywhere" />
        </LinkButton>
      ))}
      {target && 'author' in target && mentions.includes(target.author) && (
        <Dialog title="Profile" full onClose={close}>
          <LinkedProfile author={target.author} />
        </Dialog>
      )}
      {target && 'tag' in target && tags.includes(target.tag) && (
        <Dialog title="Hashtags" full onClose={close}>
          <PostSearch source={source} close={close} initialTag={target.tag} />
        </Dialog>
      )}
    </Row>
  )
}

type View =
  | { kind: 'recent' | 'following' | 'feed' }
  | { kind: 'tag'; name: string }
  | { kind: 'search'; query: string }

function TagRow({ tag, choose }: { tag: ProfileTag; choose?: (name: string) => void }) {
  const account = useAccount()
  const access = useSocialAccess()
  const [following, set] = useState(tag.following)
  const action = useAction()
  const name = useId()
  const label = useId()
  return (
    <Stack gap="xs">
      <Row gap="sm" wrap justify="between">
        {choose ? (
          <LinkButton place="min-w-0 max-w-full" id={name} onClick={() => choose(tag.name)}>
            <Topic name={tag.name} />
          </LinkButton>
        ) : (
          <span id={name} className="min-w-0 font-medium wrap-anywhere">
            <Topic name={tag.name} />
          </span>
        )}
        {(following ||
          (access?.profile_posts &&
            access.social_feed &&
            access.post_follows &&
            access.post_search &&
            access.post_tags)) && (
          <Button
            icon={following ? Minus : Plus}
            variant={following ? 'text' : 'tonal'}
            busy={action.busy ? 'keep-focus' : false}
            aria-labelledby={label + ' ' + name}
            onClick={() =>
              void action.run(async () => {
                await followTag(account, tag.name, !following)
                set(!following)
              })
            }
          >
            <span id={label}>{following ? 'Unfollow' : 'Follow'}</span>
          </Button>
        )}
      </Row>
      <FieldError message={action.error} />
    </Stack>
  )
}

function TagList({ followed, choose }: { followed: boolean; choose?: (name: string) => void }) {
  const [history, move] = useState<string[]>([])
  const before = history.at(-1) ?? null
  const blocked = useStore(s => s.blocked)
  const muted = useLive(mutedAuthors(useAccount()))
  const [load, request] = useAccountWork(
    (account, signal) => listTags(account, '', followed, before, signal),
    [followed, before, blocked, muted]
  )
  useRecheck(request.retry)
  return (
    <Loaded load={load} what={followed ? 'hashtags you follow' : 'recent hashtags'}>
      {page => (
        <>
          {!page.items.length && (
            <p role="status" className="text-sm text-on-surface-variant">
              {followed ? 'No followed hashtags on this page.' : 'No recent hashtags to show.'}
            </p>
          )}
          {page.items.map(tag => (
            <TagRow key={tag.name + tag.following} tag={tag} choose={choose} />
          ))}
          <Row as="nav" aria-label="Hashtag pages" gap="sm" wrap>
            {before && <Button onClick={() => move(history.slice(0, -1))}>Previous tags</Button>}
            {page.next && <Button onClick={() => move([...history, page.next!])}>More tags</Button>}
          </Row>
        </>
      )}
    </Loaded>
  )
}

function SelectedTag({ name }: { name: string }) {
  // A prefix list is sorted by tag name. The exact match, if any, is first.
  // Read only the caller's subscriptions, even for a tag with no public posts.
  const [load, request] = useAccountWork(
    (account, signal) => listTags(account, name, true, null, signal),
    [name]
  )
  useRecheck(request.retry)
  return (
    <Loaded load={load} what="your hashtag subscription">
      {page => {
        const following = page.items[0]?.name === name
        return <TagRow key={name + following} tag={{ name, following }} />
      }}
    </Loaded>
  )
}

function Results({ source, view }: { source: PostSource; view: View }) {
  const [author, open] = useState<string | null>(null)
  const [history, move] = useState<string[]>([])
  const before = history.at(-1) ?? null
  const revision = useLive(source.revision)
  const blocked = useStore(s => s.blocked)
  const muted = useLive(mutedAuthors(useAccount()))
  const [load, request] = useAccountWork(
    (account, signal) =>
      view.kind === 'search'
        ? searchPosts(account, view.query, before, signal)
        : tagPosts(account, view.kind === 'tag' ? view.name : null, before, signal),
    [source, view, revision, before, blocked, muted]
  )
  useRecheck(request.retry)
  return (
    <Loaded load={load} what="public posts">
      {page => (
        <>
          {!page.items.length && (
            <p role="status" className="text-sm text-on-surface-variant">
              {page.next ? 'No matches here. Try older posts.' : 'No matching public posts.'}
            </p>
          )}
          {page.items.map(post => (
            <PostCard
              key={post.id}
              source={source}
              post={post}
              open={p => open(p.author)}
              changed={request.retry}
            />
          ))}
          <BrowsePages cursors={history} next={page.next} move={move} />
          {author && blocked[author] !== true && (
            <Dialog title="Profile" full onClose={() => open(null)}>
              <LinkedProfile author={author} />
            </Dialog>
          )}
        </>
      )}
    </Loaded>
  )
}

function Browse({
  source,
  initialTag,
  topics,
}: {
  source: PostSource
  initialTag?: string
  topics: boolean
}) {
  const access = useSocialAccess()
  const [query, type] = useState('')
  const heading = useRef<HTMLHeadingElement>(null)
  const hint = useId()
  const [view, select] = useState<View>(
    !topics
      ? { kind: 'search', query: '' }
      : initialTag
        ? { kind: 'tag', name: initialTag }
        : { kind: 'recent' }
  )
  const show = (next: View) => {
    heading.current?.focus()
    select(next)
  }
  const choose = (name: string) => {
    type('')
    show({ kind: 'tag', name })
  }
  const text = query.trim()
  const unavailable = !topics && /(?:^|\s)[#@]/u.test(text)
  const tag = text.startsWith('#') ? hashtag(text) : null
  const selected = view.kind === 'tag' ? view.name : null
  const title =
    view.kind === 'recent'
      ? 'Recent public hashtags'
      : view.kind === 'following'
        ? 'Hashtags you follow'
        : view.kind === 'feed'
          ? 'Posts from followed hashtags'
          : 'Matching public posts'
  return (
    <Stack gap="md">
      <Row
        as="form"
        gap="sm"
        align="end"
        wrap
        onSubmit={event => {
          event.preventDefault()
          if (unavailable) return
          if (tag) choose(tag)
          else if (text) show({ kind: 'search', query: text })
        }}
      >
        <Stack gap="xs" place="min-w-0 grow basis-40">
          <TextField
            label={topics ? 'Search public posts or #hashtags' : 'Search public posts'}
            value={query}
            type="search"
            wrong={unavailable}
            aria-describedby={hint}
            autoComplete="off"
            maxLength={200}
            onChange={event => type(event.target.value)}
          />
        </Stack>
        <Button type="submit" variant="tonal" icon={Search} disabled={!text || unavailable}>
          Search
        </Button>
      </Row>
      {unavailable ? (
        <FieldError id={hint} message="Hashtag and mention searches are unavailable." />
      ) : (
        <p id={hint} className="text-sm text-on-surface-variant">
          {topics
            ? 'Search by text or author. Use #tag for a topic or @name for a mention.'
            : 'All words must match the text or author.'}
        </p>
      )}
      {topics && (
        <Row role="group" aria-label="Browse hashtags" gap="xs" wrap>
          <Chip on={view.kind === 'recent'} onClick={() => show({ kind: 'recent' })}>
            Recent tags
          </Chip>
          <Chip on={view.kind === 'following'} onClick={() => show({ kind: 'following' })}>
            Your tags
          </Chip>
          {access?.post_follows && (
            <Chip on={view.kind === 'feed'} onClick={() => show({ kind: 'feed' })}>
              Followed posts
            </Chip>
          )}
        </Row>
      )}
      <h2 ref={heading} tabIndex={-1} aria-live="polite" className="font-medium">
        {view.kind === 'search' && !view.query ? 'Find posts by text or author' : title}
      </h2>
      {selected && <SelectedTag key={selected} name={selected} />}
      {view.kind === 'search' && !view.query ? null : view.kind === 'following' ||
        view.kind === 'recent' ? (
        <TagList key={view.kind} followed={view.kind === 'following'} choose={choose} />
      ) : view.kind !== 'feed' || access?.post_follows ? (
        <Results key={JSON.stringify(view)} source={source} view={view} />
      ) : (
        <TagList followed />
      )}
    </Stack>
  )
}

export function PostSearch({
  source,
  close,
  initialTag,
}: {
  source: PostSource
  close: () => void
  initialTag?: string
}) {
  const account = useAccount()
  const access = useSocialAccess()
  const viewer = useStore(s => s.me?.username)
  if (source.kind !== 'hosted' || !source.viewer || source.viewer !== viewer || !access) return null
  return (
    <Stack gap="md">
      <Row gap="sm" wrap>
        <Button icon={ArrowLeft} onClick={close}>
          Back
        </Button>
      </Row>
      {access.profile_posts && access.post_search && access.social_feed ? (
        <Browse
          key={JSON.stringify([account.renderKey, viewer, initialTag, access.post_tags])}
          source={source}
          initialTag={initialTag}
          topics={access.post_tags}
        />
      ) : (
        <TagList followed />
      )}
    </Stack>
  )
}
