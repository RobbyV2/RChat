'use client'

import { useLayoutEffect } from 'react'
import type { RemoteMembership } from '../../lib/api/gen'
import type { Pages } from '../../lib/load'
import { useLive } from '../../lib/place/react'
import { membershipPages } from '../../lib/remote/servers'
import type { RemoteFeed } from '../../lib/server_browser/remote'
import { Refreshed, More } from '../loaded'

function Memberships({ feed, pages }: { feed: RemoteFeed; pages: Pages<RemoteMembership> }) {
  useLayoutEffect(() => feed.publish(pages.items), [feed, pages.items])
  return <More pages={pages} label="Load more remote servers" />
}

// The rail and browser share the same session-bound pager. No requests to
// another instance, registration, participant lookups or channel discovery.
export function RemoteServers({ feed }: { feed: RemoteFeed }) {
  const source = membershipPages(feed.actor.account)
  const data = useLive(source)
  return (
    <Refreshed<Pages<RemoteMembership> | null> load={data} known={null}>
      {(pages, notice) =>
        pages && !notice && source.fresh() && <Memberships feed={feed} pages={pages} />
      }
    </Refreshed>
  )
}
