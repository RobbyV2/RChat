'use client'

import { useEffect, useMemo, useState } from 'react'
import { ArrowLeft } from 'lucide-react'
import { ask, sendTo } from '../../lib/asks'
import { allowsAccountOrigin } from '../../lib/client/hosted_policy'
import { AccountProvider, useAccount } from '../../lib/client/react'
import { AccountSession } from '../../lib/client/session'
import { siteSettings } from '../../lib/features'
import { endpointsFrom, InstanceConnection, resolveInstance } from '../../lib/instances'
import { hostedPosts } from '../../lib/profile_posts/hosted'
import type { SiteSettings } from '../../lib/types'
import { Button } from '../controls'
import { Stack } from '../layout'
import { Loaded, useRequest } from '../loaded'
import { useHostedProfileAccess } from '../profile_posts'
import { LinkedProfile } from './linked_profile'
import { PostList } from './list'

type View = { author: string; id?: string }

// Portable clients may receive a link on the welcome screen, before there
// is a home instance. Discovery and settings use the destination alone.
export async function guestDestination(origin: string, signal: AbortSignal) {
  const current = () => !signal.aborted && allowsAccountOrigin(origin)
  if (!current()) return null
  const resolved = await resolveInstance(origin)
  if (!current() || resolved.origin !== origin) return null
  const conn = new InstanceConnection(endpointsFrom(origin, resolved.info), resolved.info)
  const settings = siteSettings(await sendTo(conn, ask.getSettings()))
  return current() && settings.guests_enabled ? { conn, settings } : null
}

function GuestPost({ view }: { view: View }) {
  const account = useAccount()
  const source = useMemo(() => hostedPosts(account, null), [account])
  const access = useHostedProfileAccess(view.author)
  const [author, open] = useState<string | null>(null)
  if (!access.posts || source.viewer) return <p role="status">This post is unavailable.</p>
  if (author)
    return (
      <Stack gap="md">
        <Button icon={ArrowLeft} place="self-start" onClick={() => open(null)}>
          Back to post
        </Button>
        <LinkedProfile author={author} />
      </Stack>
    )
  return <PostList source={source} view={view} open={post => open(post.author)} />
}

function Reader({
  conn,
  settings,
  view,
}: {
  conn: InstanceConnection
  settings: SiteSettings
  view: View
}) {
  const [reader, setReader] = useState<AccountSession | null>(null)
  useEffect(() => {
    if (!allowsAccountOrigin(conn.origin)) return
    // No bootstrap, saved token, cookie, or persistent guest visit.
    const account = new AccountSession(conn)
    account.store.setState({
      instance: conn.info,
      instanceHost: conn.host,
      settings,
      settingsLoaded: true,
    })
    setReader(account)
    return () => account.store.dispose()
  }, [conn, settings])
  if (reader?.conn !== conn) return null
  return (
    <AccountProvider session={reader}>
      {view.id ? <GuestPost view={view} /> : <LinkedProfile author={view.author} />}
    </AccountProvider>
  )
}

export default function GuestLink({ origin, view }: { origin: string; view: View }) {
  const load = useRequest(signal => guestDestination(origin, signal), [origin])
  return (
    <Loaded load={load} what="this link">
      {destination =>
        destination ? (
          <Reader {...destination} view={view} />
        ) : (
          <p role="status">This link is unavailable.</p>
        )
      }
    </Loaded>
  )
}
