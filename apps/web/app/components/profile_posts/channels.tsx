'use client'

import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { ArrowDown, ArrowUp, Hash, RefreshCw } from 'lucide-react'
import { channelChoices } from '../../lib/channel_feed/choices'
import { channelPage, visibleEntry, type Source, type Filter } from '../../lib/channel_feed/history'
import { channelAccess, channelChange, prepareSources } from '../../lib/channel_feed/updates'
import { canReadChannels } from '../../lib/channel_feed/sources'
import { serverName } from '../../lib/names'
import { useLive, useWatch } from '../../lib/place/react'
import type { FeedReader } from '../../lib/profile_posts/readers'
import { available } from '../../lib/profile_posts/timeline'
import { Button, IconButton, Select } from '../controls'
import { Grid, Row, Stack } from '../layout'
import { Loaded, useRefreshOn, useSource } from '../loaded'
import { useNameLabels } from '../name'
import { ChannelPicker } from './channel_picker'
import { ChannelEntry } from './channel_entry'
import { Scope } from './identities'

const kinds = [
  ['all', 'All updates'],
  ['announcements', 'Announcements'],
  ['mirrors', 'Mirrored posts'],
  ['messages', 'Regular messages'],
] as const

type Props = {
  reader: FeedReader
  close: () => void
  // Following shows a short preview only for a single, explicitly selected account.
  expand?: () => void
}

type Selected = Props & { choices: readonly Source[] }

function Messages({ reader, close, choices, expand }: Selected) {
  const { account } = reader
  const say = useNameLabels()
  const [kind, filter] = useState<Filter>('all')
  const [channel, choose] = useState('')
  const [history, move] = useState<number[]>([])
  const before = history.at(-1) ?? null
  const [changed, invalidate] = useState(0)
  const [newer, showNew] = useState(false)
  const heading = useRef<HTMLHeadingElement>(null)
  const access = useWatch(() => channelAccess(account, choices), [account, choices])
  const selected = useMemo(
    () => choices.filter(s => !channel || String(s.channel) === channel),
    [choices, channel]
  )
  const [load, source] = useSource(
    signal => channelPage(account, selected, kind, before, signal),
    [reader, selected, kind, before, access, changed],
    { delayMs: 120, deadlineMs: 30000 }
  )
  useRefreshOn(source, { front: true })
  // Do not reorder the page under someone reading it. Edits, removals and
  // visibility changes must instead withdraw stale rows immediately.
  useEffect(() => {
    const ids = new Set(selected.map(s => s.channel))
    return account.store.tapWs(event => {
      const change = channelChange(event, ids)
      if (change === 'new') showNew(true)
      if (change === 'invalidate') invalidate(n => n + 1)
    })
  }, [account, selected])
  if (!available(reader, 'channels') || !canReadChannels(account)) return null

  const latest = () => {
    showNew(false)
    if (before === null) source.retry()
    else move([])
  }
  const turn = (next: number[]) => {
    heading.current?.focus()
    move(next)
  }
  return (
    <Stack gap="sm">
      {expand ? (
        <Row gap="sm" justify="between" wrap>
          <h2 className="font-medium">From your channels</h2>
          <Button onClick={expand}>{newer ? 'View new updates' : 'All channels'}</Button>
        </Row>
      ) : (
        <>
          <h2 className="sr-only" tabIndex={-1} ref={heading}>
            Channel updates, page {history.length + 1}
          </h2>
          <Row gap="xs" align="start">
            <Grid cols="phrase" gap="xs" place="flex-1">
              <Select
                label="Show updates"
                labelShown={false}
                fill
                value={kind}
                onChange={e => {
                  const choice = kinds.find(([key]) => key === e.target.value)
                  if (choice) filter(choice[0])
                  move([])
                  showNew(false)
                }}
              >
                {kinds.map(([key, label]) => (
                  <option key={key} value={key}>
                    {label}
                  </option>
                ))}
              </Select>
              {choices.length > 1 && (
                <Select
                  label="Filter channels"
                  labelShown={false}
                  fill
                  value={channel}
                  onChange={e => {
                    choose(e.target.value)
                    move([])
                    showNew(false)
                  }}
                >
                  <option value="">All channels</option>
                  {access.map(({ source: s, channel: detail }, i) => {
                    const server = account.store
                      .getState()
                      .me?.servers.find(m => m.name === s.server)
                    const label =
                      detail && server
                        ? say(serverName(server)) + ' / #' + say.covered(detail.name, 'Channel')
                        : 'Unavailable channel ' + (i + 1)
                    return (
                      <option key={s.channel} value={String(s.channel)}>
                        {label}
                      </option>
                    )
                  })}
                </Select>
              )}
            </Grid>
            {!newer && !before && (
              <IconButton
                icon={RefreshCw}
                label="Refresh channels"
                onClick={latest}
                disabled={load.status === 'loading'}
              />
            )}
          </Row>
          {(newer || before !== null) && (
            <Button icon={ArrowUp} onClick={latest}>
              {newer ? 'Show new updates' : 'Back to latest'}
            </Button>
          )}
        </>
      )}
      <Loaded load={load} hold={false} what="channel updates">
        {page => {
          const visible = page.entries.filter(e => visibleEntry(account, e.source, e.message, kind))
          const cursor = page.before
          return (
            <>
              {!!page.unavailable.length && (
                <p role="status" className="text-sm text-on-surface-variant">
                  Some channels are unavailable. Check your selection or refresh.
                </p>
              )}
              {!visible.length && !page.unavailable.length && (
                <p role="status" className="text-sm text-on-surface-variant">
                  {cursor
                    ? 'No matching updates on this page.'
                    : 'No matching updates. Muted channels and people are hidden.'}
                </p>
              )}
              {visible.slice(0, expand ? 2 : undefined).map(entry => (
                <ChannelEntry key={entry.message.id} reader={reader} entry={entry} close={close} />
              ))}
              {!expand && (before !== null || cursor !== null) && (
                <Row as="nav" aria-label="Channel update pages" gap="sm" wrap>
                  {before !== null && (
                    <Button icon={ArrowUp} onClick={() => turn(history.slice(0, -1))}>
                      Newer
                    </Button>
                  )}
                  {cursor !== null && (
                    <Button
                      icon={ArrowDown}
                      place="ml-auto"
                      onClick={() => turn([...history, cursor])}
                    >
                      Older
                    </Button>
                  )}
                </Row>
              )}
            </>
          )
        }}
      </Loaded>
    </Stack>
  )
}

function Selection(props: Selected) {
  const { reader, choices } = props
  const [load] = useSource(
    async signal => {
      await prepareSources(reader.account, choices, signal)
      return true
    },
    [reader.account, choices],
    { deadlineMs: 30000 }
  )
  return (
    <Loaded load={load} what="your channels">
      {() => <Messages {...props} />}
    </Loaded>
  )
}

function Content(props: Props) {
  const { reader, expand } = props
  const [picking, setPicking] = useState(false)
  const choices = useLive(channelChoices(reader.account))
  const title = useId()
  if (!available(reader, 'channels') || !canReadChannels(reader.account)) return null
  if (!choices.length && expand) return null
  return (
    <Stack as="section" aria-labelledby={title} gap="sm">
      <h2 id={title} className="sr-only">
        Channels
      </h2>
      {!expand && (
        <Row gap="sm" wrap justify="between">
          <span className="text-sm text-on-surface-variant">
            {choices.length ? 'Newest first' : 'Only you can see your selection.'}
          </span>
          <Button icon={Hash} variant="tonal" onClick={() => setPicking(true)}>
            Choose channels
          </Button>
        </Row>
      )}
      {picking && <ChannelPicker account={reader.account} close={() => setPicking(false)} />}
      {!choices.length ? (
        <Stack gap="2xs" look="text-center wrap-anywhere">
          <h3 className="font-semibold">Keep up with your servers</h3>
          <p className="text-sm text-on-surface-variant">
            Choose text channels to see messages, announcements and mirrored posts here and in
            Following. Previews leave your unread markers in place.
          </p>
        </Stack>
      ) : (
        !picking && <Selection key={JSON.stringify(choices)} {...props} choices={choices} />
      )}
    </Stack>
  )
}

export function ChannelFeed(props: Props) {
  if (!available(props.reader, 'channels')) return null
  return (
    <Scope reader={props.reader}>
      <Content key={props.reader.key} {...props} />
    </Scope>
  )
}
