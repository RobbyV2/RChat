'use client'

import { useId, useLayoutEffect, useRef, useState, type Ref } from 'react'
import { ArrowLeft, NotebookText, Search } from 'lucide-react'
import { useAccount } from '../../lib/client/react'
import { layerAbove } from '../../lib/layer_focus'
import { handleName, personCalled, personName } from '../../lib/names'
import { identityPerson, shownUser } from '../../lib/people'
import { useLive } from '../../lib/place/react'
import { feedPeople, type FollowedPerson } from '../../lib/profile_posts/people'
import type { FeedReader } from '../../lib/profile_posts/readers'
import { available } from '../../lib/profile_posts/timeline'
import { formatQualified, isHomeHost, parseQualified } from '../../lib/qualified'
import { Button, LinkButton, TextField } from '../controls'
import { FaceAvatar } from '../face_avatar'
import { Row, Stack } from '../layout'
import { Loaded, useRequest } from '../loaded'
import { Name } from '../name'
import { BrowsePages, Follow } from './browse'
import { PostList } from './list'
import { PeerAuthor } from './post'

export type OpenPerson = (person: FollowedPerson, anchor: HTMLElement) => void

// Hosted lookup accepts local prefixes. A pasted address for another site
// must not silently find a different person with the same name here.
export function peopleQuery(input: string, host: string | null) {
  const text = input.trim()
  if (host === null) return { term: text, problem: null }
  const { name, host: site } = parseQualified(text.replace(/^@/, ''))
  const term = name.trim()
  const length = Array.from(term).length
  const problem = term.includes('\0')
    ? 'Remove invalid characters.'
    : !isHomeHost(site, host)
      ? 'Choose an account on that site to search there.'
      : length > 32
        ? 'Use at most 32 characters.'
        : text && length < 2
          ? 'Enter at least 2 characters.'
          : null
  return { term, problem }
}

function ProfileLink({
  person,
  open,
  nameId,
}: {
  person: FollowedPerson
  open: OpenPerson
  nameId?: string
}) {
  const { user, author } = person
  const account = useAccount()
  const shown = user ? shownUser(user, null) : identityPerson(author, 'contact')
  return (
    <LinkButton tone="strong" onClick={event => open(person, event.currentTarget)}>
      <span className="sr-only">{user ? 'Open profile for ' : 'Open contact for '}</span>
      <Row as="span" gap="sm" place="max-w-full">
        <span aria-hidden className="shrink-0">
          <FaceAvatar person={shown} peer={!user} size={36} />
        </span>
        <Stack as="span" id={nameId} gap="3xs" look="text-left">
          {user ? (
            <>
              <Name of={personName(shown)} dir="auto" look="truncate" titled />
              <Name
                of={handleName(formatQualified(author, account.conn.host))}
                before="@"
                dir="ltr"
                look="wrap-anywhere text-sm font-normal text-on-surface-variant"
              />
            </>
          ) : (
            <PeerAuthor ik={author} />
          )}
        </Stack>
      </Row>
    </LinkButton>
  )
}

interface PeopleProps {
  reader: FeedReader
  open: OpenPerson
}

export function PersonRow({
  reader,
  open,
  person,
  following,
  posts,
  postsRef,
  unfollowed,
}: PeopleProps & {
  person: FollowedPerson
  following: boolean
  posts: () => void
  postsRef?: Ref<HTMLButtonElement>
  unfollowed: () => void
}) {
  const id = useId()
  if (
    !reader.visible(person.author) ||
    (reader.app ? person.user : person.user?.username !== person.author)
  )
    return null
  return (
    <Row as="li" gap="sm" lineGap="xs" wrap>
      <Stack gap="none" align="start" place="min-w-0 max-w-full grow basis-44">
        <ProfileLink person={person} open={open} nameId={id} />
      </Stack>
      <Row gap="xs" wrap place="max-w-full">
        <Button
          variant="tonal"
          icon={NotebookText}
          place="max-w-full"
          ref={postsRef}
          aria-labelledby={id + '-posts ' + id}
          onClick={posts}
        >
          <span id={id + '-posts'}>Posts</span>
        </Button>
        {following && (
          <Follow
            source={reader.source}
            author={person.author}
            following
            nameId={id}
            visible={reader.visible}
            changed={unfollowed}
          />
        )}
      </Row>
    </Row>
  )
}

export function People({ reader, open }: PeopleProps) {
  if (!reader.source.viewer || !available(reader, 'people'))
    return <p role="status">Select a connected identity to find people.</p>
  const canSearch = !!reader.app || !!reader.policy?.post_search
  const canFollow = !!reader.app || !!reader.policy?.post_follows
  return (
    <Directory
      key={JSON.stringify([reader.key, canSearch, canFollow])}
      reader={reader}
      open={open}
      canSearch={canSearch}
      canFollow={canFollow}
    />
  )
}

function Directory({
  reader,
  open,
  canSearch,
  canFollow,
}: PeopleProps & {
  canSearch: boolean
  canFollow: boolean
}) {
  const [search, find] = useState('')
  const [profile, select] = useState<FollowedPerson | null>(null)
  const [cursors, move] = useState<string[]>([])
  const heading = useRef<HTMLHeadingElement>(null)
  const origin = useRef<HTMLButtonElement>(null)
  const focusResults = useRef(false)
  const backTo = useRef<string | null>(null)
  const revision = useLive(reader.source.revision)
  const before = cursors.at(-1) ?? null
  const load = useRequest(
    signal =>
      search || canFollow ? feedPeople(reader, search, before, signal) : Promise.resolve(null),
    [reader, search, canFollow, before, revision]
  )
  const viewing = profile && reader.visible(profile.author) ? profile : null
  useLayoutEffect(() => {
    if (viewing) return
    if (focusResults.current) {
      focusResults.current = false
      heading.current?.focus()
    }
    if (!backTo.current) return
    // Unfollowing can remove the row that opened Posts.
    const target = origin.current ?? heading.current
    target?.focus()
    backTo.current = null
  }, [viewing, cursors])
  if (profile && !viewing) select(null)
  if (viewing)
    return (
      <Stack
        as="section"
        aria-label="Posts by this person"
        gap="md"
        onKeyDown={event => {
          if (
            event.key !== 'Escape' ||
            event.nativeEvent.isComposing ||
            event.defaultPrevented ||
            layerAbove(event.currentTarget) ||
            !(event.target instanceof HTMLElement) ||
            !event.currentTarget.contains(event.target) ||
            event.target.closest('input, textarea, select, [contenteditable="true"]')
          )
            return
          event.preventDefault()
          event.stopPropagation()
          select(null)
        }}
      >
        <Row as="header" gap="sm" wrap>
          <Button icon={ArrowLeft} autoFocus place="max-w-full" onClick={() => select(null)}>
            {search ? 'Back to results' : 'Back to following'}
          </Button>
          <ProfileLink person={viewing} open={open} />
        </Row>
        <PostList source={reader.source} view={{ author: viewing.author }} open={open} />
      </Stack>
    )

  const page = (cursors: string[]) => {
    focusResults.current = true
    move(cursors)
  }
  return (
    <Stack as="section" aria-label="People" gap="sm" look="wrap-anywhere">
      {canSearch && (
        <PeopleSearch
          host={reader.app ? null : reader.account.conn.host}
          search={search}
          canFollow={canFollow}
          submit={term => {
            if (term && search === term && !before) load.retry?.()
            find(term)
            if (term) page([])
            else move([])
          }}
        />
      )}
      {(search || canFollow) && (
        <Stack gap="sm">
          <h2 ref={heading} tabIndex={-1} className="min-w-0 font-semibold">
            {search ? (
              <>
                Search results for “<Name of={personCalled(search)} dir="auto" />”
              </>
            ) : (
              'People you follow'
            )}
          </h2>
          <Loaded load={load} what={search ? 'search results' : 'people you follow'}>
            {result =>
              result && (
                <>
                  {!result.items.length ? (
                    <p role="status" className="text-sm text-on-surface-variant">
                      {before || result.next
                        ? 'No visible profiles on this page.'
                        : search
                          ? 'No matches. Try a shorter name.'
                          : canSearch
                            ? 'Search for someone and open Posts to follow them.'
                            : 'You’re not following anyone yet.'}
                    </p>
                  ) : (
                    <>
                      <p role="status" className="sr-only">
                        Page {cursors.length + 1}. {result.items.length}{' '}
                        {result.items.length === 1 ? 'profile' : 'profiles'} shown.
                      </p>
                      <Stack as="ul" gap="sm">
                        {result.items.map(person => (
                          <PersonRow
                            key={person.author}
                            reader={reader}
                            open={open}
                            person={person}
                            following={!search}
                            postsRef={backTo.current === person.author ? origin : undefined}
                            posts={() => {
                              if (!reader.visible(person.author)) return
                              backTo.current = person.author
                              select(person)
                            }}
                            unfollowed={() => heading.current?.focus()}
                          />
                        ))}
                      </Stack>
                    </>
                  )}
                  <BrowsePages
                    label="People pages"
                    cursors={cursors}
                    next={result.next}
                    move={page}
                  />
                </>
              )
            }
          </Loaded>
          {load.status === 'failed' && (
            <BrowsePages label="People pages" cursors={cursors} next={null} move={page} />
          )}
        </Stack>
      )}
    </Stack>
  )
}

// Keep typing local to the field. A lookup only runs on submit, and changing
// a draft query does not rerender a page of names and avatars.
function PeopleSearch({
  host,
  search,
  canFollow,
  submit,
}: {
  host: string | null
  search: string
  canFollow: boolean
  submit: (term: string) => void
}) {
  const [text, change] = useState(search)
  const hint = useId()
  const field = useRef<HTMLInputElement>(null)
  const { term, problem } = peopleQuery(text, host)
  const label = host ? 'Find a local account' : 'Find a P2P contact'
  const reset = () => {
    change('')
    if (search) submit('')
    field.current?.focus()
  }
  return (
    <Stack
      as="form"
      role="search"
      aria-label={label}
      gap="xs"
      onSubmit={event => {
        event.preventDefault()
        if (!problem && term) submit(term)
      }}
    >
      <Row gap="sm" align="end" wrap>
        <Stack gap="none" place="grow basis-44 max-w-full">
          <TextField
            ref={field}
            label={label}
            type="search"
            enterKeyHint="search"
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            value={text}
            maxLength={host ? 320 : 100}
            aria-describedby={hint}
            onChange={event => {
              const value = event.target.value
              if (!value && search) reset()
              else change(value)
            }}
            onKeyDown={event => {
              if (event.key !== 'Escape' || event.nativeEvent.isComposing || !(text || search))
                return
              event.preventDefault()
              event.stopPropagation()
              reset()
            }}
          />
        </Stack>
        <Button
          icon={Search}
          type="submit"
          size="md"
          variant="filled"
          place="max-w-full"
          disabled={!term || !!problem}
        >
          Search
        </Button>
        {search && (
          <Button icon={ArrowLeft} place="max-w-full" onClick={reset}>
            {canFollow ? 'Show following' : 'Clear search'}
          </Button>
        )}
      </Row>
      <p id={hint} aria-live="polite" className="text-xs text-on-surface-variant">
        {problem ??
          (!host
            ? 'Search contact names on this device.'
            : 'Type at least 2 characters from the start of a name or @handle.')}
      </p>
    </Stack>
  )
}
