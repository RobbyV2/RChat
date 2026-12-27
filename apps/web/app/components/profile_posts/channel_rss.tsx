'use client'

import { Rss } from 'lucide-react'
import { useEffect, useMemo, useRef } from 'react'
import type { RoomChannel } from '../../lib/api/gen'
import { useAccount, useStore } from '../../lib/client/react'
import { copyText } from '../../lib/clipboard'
import {
  profileRssCandidate,
  publicRss,
  rssCandidate,
  roomRssCandidate,
  type RssTarget,
} from '../../lib/profile_posts/channel_rss'
import { Button, IconButton } from '../controls'
import { Refreshed, useAccountWork, useAction, useRefreshOn } from '../loaded'

export function ChannelRss({ id }: { id: number }) {
  const channel = useStore(s => rssCandidate(s, id))
  return channel ? <PublicRss key={id} target={id} /> : null
}

export function ProfileRss({ author }: { author: string }) {
  const target = useMemo(() => ({ author }), [author])
  const shown = useStore(s => profileRssCandidate(s, author))
  return shown ? <PublicRss key={author} target={target} /> : null
}

export function RoomRss({ publication, channel }: { publication: string; channel: RoomChannel }) {
  const target = useMemo(() => ({ publication, channel }), [publication, channel])
  const shown = useStore(s => roomRssCandidate(s, channel))
  return shown ? <PublicRss key={channel.id} target={target} /> : null
}

function PublicRss({ target }: { target: RssTarget }) {
  const account = useAccount()
  const label =
    typeof target !== 'number' && 'author' in target ? 'Public RSS link' : 'Public channel RSS link'
  const action = useAction()
  const pending = useRef<AbortController | null>(null)
  useEffect(() => () => pending.current?.abort(), [target, account])
  const [load, source] = useAccountWork(
    (owner, signal) => publicRss(owner, target, signal),
    [target]
  )
  useRefreshOn(source, { front: true })
  const copy = (url: string) =>
    void action.run(async () => {
      const stop = new AbortController()
      pending.current = stop
      const current = await publicRss(account, target, stop.signal)
      if (stop.signal.aborted) return
      if (current === url) await copyText(url, label + ' copied', account)
      else source.change(() => null)
    })
  return (
    <Refreshed load={load} known={null}>
      {url =>
        url &&
        (typeof target === 'number' ? (
          <IconButton
            icon={Rss}
            size="sm"
            label="Copy public channel RSS link"
            disabled={action.busy}
            onClick={() => copy(url)}
          />
        ) : (
          <Button icon={Rss} place="self-start" busy={action.busy} onClick={() => copy(url)}>
            {'author' in target ? 'Copy public RSS link' : 'Copy public channel RSS link'}
          </Button>
        ))
      }
    </Refreshed>
  )
}
