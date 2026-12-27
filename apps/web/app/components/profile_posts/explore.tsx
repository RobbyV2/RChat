'use client'

import { lazy, Suspense, useState } from 'react'
import type { FeedReader } from '../../lib/profile_posts/readers'
import { canReadRemote } from '../../lib/profile_posts/remote'
import { available } from '../../lib/profile_posts/timeline'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { openAs } from './identities'
import { People } from './people'

const ActivityPubFeed = lazy(() =>
  import('../activitypub/feed').then(m => ({ default: m.ActivityPubFeed }))
)
const SocialNotices = lazy(() =>
  import('./interaction/notices').then(m => ({ default: m.SocialNotices }))
)
const PostSearch = lazy(() => import('./interaction/tags').then(m => ({ default: m.PostSearch })))
const RemotePosts = lazy(() =>
  import('./interaction/remote').then(m => ({ default: m.RemotePosts }))
)

type Props = { reader: FeedReader; close: () => void }

export function Discover({ reader, close }: Props) {
  const [view, choose] = useState<'people' | 'posts' | 'remote'>('people')
  const search = available(reader, 'search')
  // Turning off remote lookups must still leave a way to remove subscriptions.
  const manage = !reader.app && !canReadRemote(reader)
  const posts = search && view === 'posts'
  const follows = manage && view === 'remote'
  const people = !posts && !follows
  return (
    <Stack gap="md">
      {(search || manage) && (
        <Row as="nav" aria-label="Discover" gap="xs" wrap>
          <Button
            variant={people ? 'tonal' : 'text'}
            aria-current={people ? 'page' : undefined}
            onClick={() => choose('people')}
          >
            People
          </Button>
          {search && (
            <Button
              variant={posts ? 'tonal' : 'text'}
              aria-current={posts ? 'page' : undefined}
              onClick={() => choose('posts')}
            >
              Posts
            </Button>
          )}
          {manage && (
            <Button
              variant={follows ? 'tonal' : 'text'}
              aria-current={follows ? 'page' : undefined}
              onClick={() => choose('remote')}
            >
              Remote follows
            </Button>
          )}
        </Row>
      )}
      {posts ? (
        <Suspense fallback={<p role="status">Opening search…</p>}>
          <PostSearch source={reader.source} close={() => choose('people')} />
        </Suspense>
      ) : follows ? (
        <Suspense fallback={<p role="status">Opening remote follows…</p>}>
          <RemotePosts source={reader.source} close={close} />
        </Suspense>
      ) : (
        <People reader={reader} open={openAs(reader, close)} />
      )}
    </Stack>
  )
}

export function Federated({ reader, close }: Props) {
  const [ap, choose] = useState(false)
  const activityPub = reader.policy?.activitypub && reader.policy.activitypub_receive
  const remote = canReadRemote(reader)
  const show = activityPub && (ap || !remote)
  if (!remote && !activityPub) return null
  return (
    <Stack gap="md">
      {remote && activityPub && (
        <Row as="nav" aria-label="Federated networks" gap="xs" wrap>
          <Button
            variant={!show ? 'tonal' : 'text'}
            aria-current={!show ? 'page' : undefined}
            onClick={() => choose(false)}
          >
            RChat
          </Button>
          <Button
            variant={show ? 'tonal' : 'text'}
            aria-current={show ? 'page' : undefined}
            onClick={() => choose(true)}
          >
            ActivityPub
          </Button>
        </Row>
      )}
      <Suspense fallback={<p role="status">Opening the federated feed…</p>}>
        {show ? <ActivityPubFeed /> : <RemotePosts source={reader.source} close={close} />}
      </Suspense>
    </Stack>
  )
}

export function Alerts({ reader, close }: Props) {
  return (
    <Suspense fallback={<p role="status">Opening alerts…</p>}>
      <SocialNotices source={reader.source} close={close} />
    </Suspense>
  )
}
