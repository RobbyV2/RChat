'use client'

import { useId, useMemo } from 'react'
import { visibleEntry, type Entry } from '../../lib/channel_feed/history'
import { client } from '../../lib/client/client'
import { useClock, useStore } from '../../lib/client/react'
import { currentServer } from '../../lib/current_server'
import { feedAvailable } from '../../lib/feed_navigation'
import { forwardPill } from '../../lib/forward_pill'
import { serverName } from '../../lib/names'
import { alertBody } from '../../lib/notices'
import { useLive } from '../../lib/place/react'
import { mutedAuthors } from '../../lib/profile_posts/mutes'
import type { FeedReader } from '../../lib/profile_posts/readers'
import { useMask } from '../../lib/store'
import { fullTimeOf, STAMP_MAX } from '../../lib/timestamps'
import { isAutomationAuthor, isWebhookAuthor } from '../../lib/webhooks'
import { Button } from '../controls'
import { Covered } from '../covered'
import { ForwardSourcePill } from '../forwards'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { useElapsed } from '../notices'
import { ShownName } from '../shown_user'
import { MessageTime } from '../timestamp'
import { Masked, useOwnServer } from '../ui'
import { AutomationBadge, WebhookBadge } from '../webhooks'
import { Scope } from './identities'

interface Props {
  reader: FeedReader
  entry: Entry
  close: () => void
}

function readable(reader: FeedReader, { source, message, kind }: Entry) {
  return (
    !reader.app &&
    reader.source.kind === 'hosted' &&
    !!reader.source.viewer &&
    reader.current() &&
    reader.visible(message.author.username) &&
    feedAvailable(reader.account.store.getState()) &&
    Math.abs(message.created_at) <= STAMP_MAX &&
    visibleEntry(reader.account, source, message, kind)
  )
}

// Switching accounts and closing the feed can each invalidate the reader.
// Bind the lookup to the local copy, including its place and thread.
export function openChannelEntry({ reader, entry, close }: Props) {
  const { account } = reader
  const current = () => client.shown() === account && readable(reader, entry)
  if (!readable(reader, entry) || !client.show(account) || !current()) return
  close()
  if (!current()) return
  const { source, message } = entry
  void account.store
    .getState()
    .openMessage(
      message.id,
      'push',
      { kind: 'channel', server: source.server, channelId: source.channel },
      message.thread_root_id
    )
}

function useExpired(expires: number | null | undefined) {
  const time = useClock()
  const deadline = useMemo(
    () => (expires == null ? null : time.elapsed() + expires * 1000 - time.now()),
    [time, expires]
  )
  const now = useElapsed(deadline)
  return deadline !== null && now >= deadline
}

function Excerpt({ message, own }: { message: Entry['message']; own: boolean }) {
  const mask = useMask(own)
  const streamer = useStore(s => s.streamer)
  // Mask the complete text before clipping, including spoilers crossing the cut.
  const text = message.forward
    ? 'Forwarded message'
    : message.no_previews
      ? ''
      : mask(alertBody(message.content, streamer))
  const chars = Array.from(text)
  const line = chars.length > 280 ? chars.slice(0, 279).join('') + '…' : text
  return (
    <Covered as="p" what="preview" dir="auto" look="text-sm wrap-anywhere">
      {line ||
        (message.poll ? 'Poll' : message.media ? 'Attachment' : 'Message preview unavailable')}
    </Covered>
  )
}

function Article(props: Props) {
  const { reader, entry } = props
  const { source, message, kind } = entry
  const title = useId()
  const expired = useExpired(message.expires_at)
  const fileExpired = useExpired(message.media?.expires_at)
  reader.account.viewing.useViewing(s => s.revision)
  useLive(mutedAuthors(reader.account))
  const visible = useStore(() => readable(reader, entry))
  const server = useStore(s => currentServer(s, source.server))
  const own = useOwnServer(source.server)
  const mask = useMask()
  const channel = server?.channels.find(c => c.id === source.channel)
  if (!visible || !server || !channel || expired) return null
  const { follow } = message
  return (
    <Surface
      as="article"
      data-feed-message={message.id}
      aria-labelledby={title}
      gap="sm"
      tone="low"
      radius="lg"
      pad="md"
    >
      <Row as="header" gap="sm" justify="between" wrap>
        <Stack gap="2xs" place="min-w-0 grow basis-40">
          <Row as="h3" id={title} gap="xs" text="sm" look="font-semibold wrap-anywhere" wrap>
            <Name of={serverName(server)} dir="auto" />
            <Covered what="channel" dir="auto">
              #<Masked text={channel.name} own={own} />
            </Covered>
          </Row>
          <Row gap="xs" text="xs" ink="muted" look="wrap-anywhere" wrap>
            <ShownName user={message.author} server={source.server} dir="auto" />
            {!follow && isWebhookAuthor(message.author.username) && <WebhookBadge />}
            {!follow && isAutomationAuthor(message.author.username) && (
              <AutomationBadge name={mask(message.author.display_name)} />
            )}
            <MessageTime ts={message.created_at} />
            {kind === 'announcements' && <span>Announcement</span>}
          </Row>
        </Stack>
        <Button aria-describedby={title} place="max-w-full" onClick={() => openChannelEntry(props)}>
          Open message
        </Button>
      </Row>
      <Excerpt
        message={fileExpired || message.media?.removed ? { ...message, media: null } : message}
        own={message.author.username === reader.source.viewer}
      />
      {/* Use only the delivered labels. Looking up the original could expose a second route. */}
      {follow && (
        <ForwardSourcePill
          frame
          lead="Followed from"
          when={Math.abs(follow.published_at) <= STAMP_MAX ? fullTimeOf(follow.published_at) : ''}
          pill={forwardPill(
            { server: follow.server, channel: follow.channel || null, dm: false },
            { kind: 'none' },
            () => null
          )}
        />
      )}
    </Surface>
  )
}

export function ChannelEntry(props: Props) {
  const { reader } = props
  if (reader.app || reader.source.kind !== 'hosted' || !reader.source.viewer) return null
  return (
    <Scope key={reader.key} reader={reader}>
      <Article {...props} />
    </Scope>
  )
}
