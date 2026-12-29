'use client'
import { FollowChannelButton } from './channel_follows'
import { ChannelRss } from './profile_posts/channel_rss'
import { Button, LinkButton } from './controls'
import { useId, useRef, useState, type ReactNode } from 'react'
import { Hash, Megaphone, Volume2 } from 'lucide-react'
import { useStore } from '../lib/store'
import { charCount } from '../lib/rules'
import { TOPIC_MAX, cleanTopic, topicAnnouncement, topicLine, topicParts } from '../lib/topic'
import { MessageLink } from './markdown_message'
import { Anchored, CloseButton, FieldError, Masked, useOwnServer } from './ui'
import { fieldEdge, fieldShapeLook } from '../lib/controls'
import { Row, Surface, Stack, Inset } from './layout'
import { Covered } from './covered'

export function AnnouncementIcon({ size, className }: { size: number; className: string }) {
  return (
    <span
      role="img"
      title="Announcement channel"
      aria-label="Announcement channel"
      className={className}
    >
      <Megaphone size={size} aria-hidden />
    </span>
  )
}

export function TopicText({ topic }: { topic: string }) {
  return (
    <p className="text-sm break-words whitespace-pre-wrap text-on-surface">
      {topicParts(topic).map((part, i) =>
        part.href === undefined ? (
          <span key={i}>
            <Masked text={part.text} />
          </span>
        ) : (
          <MessageLink key={i} href={part.href}>
            <Masked text={part.text} />
          </MessageLink>
        )
      )}
    </p>
  )
}

type TopicChannel = {
  id: number | string
  kind: string
  name: string
  topic?: string | null
  announcement?: boolean
}

// The same title and description for a hosted channel and an encrypted room channel.
export function ChannelHeading({
  channel,
  fallback = null,
  own,
  children,
}: {
  channel?: TopicChannel
  // What stands in while no channel is open: the server's name.
  fallback?: ReactNode
  own: boolean
  children?: ReactNode
}) {
  const hiding = useStore(s => s.streamer)
  const topic = hiding ? '' : (channel?.topic ?? '')
  const line = topicLine(topic)
  const Icon = channel?.kind === 'voice' ? Volume2 : Hash
  const name = (
    <Row
      as="span"
      data-channel-title=""
      gap="2xs"
      look="font-medium text-on-surface"
      place="min-w-0 max-w-full"
    >
      {channel?.announcement ? (
        <AnnouncementIcon size={18} className="inline-flex shrink-0 text-on-surface-variant" />
      ) : (
        <Icon size={18} className="shrink-0 text-on-surface-variant" />
      )}
      {channel ? (
        <Covered what="channel" look="vt-title truncate">
          <Masked text={channel.name} own={own} />
        </Covered>
      ) : (
        <span className="vt-title truncate">{fallback}</span>
      )}
    </Row>
  )
  // The title and topic form one centered touch target. Keep independent
  // actions beside it so their hit areas never cover either line.
  return (
    <Row gap="2xs" place="min-w-0 grow basis-16">
      {channel && line ? (
        <TopicPreview
          key={channel.id}
          channel={channel}
          own={own}
          variant="header"
          topic={topic}
          line={line}
          heading={name}
        />
      ) : (
        name
      )}
      {channel?.announcement && (
        <FollowChannelButton channel={String(channel.id)} name={channel.name} />
      )}
      {channel?.kind === 'text' && typeof channel.id === 'number' && <ChannelRss id={channel.id} />}
      {children}
    </Row>
  )
}

// One line in the header or two lines in a standalone voice stage. The full topic opens on press.
export function ChannelTopic({
  channel,
  own,
  variant = 'header',
}: {
  channel: TopicChannel
  own?: boolean
  variant?: 'header' | 'voice'
}) {
  const hiding = useStore(s => s.streamer)
  const topic = channel.topic ?? ''
  const line = topicLine(topic)
  if (hiding || !line) return null
  return (
    <TopicPreview
      key={channel.id}
      channel={channel}
      own={own}
      variant={variant}
      topic={topic}
      line={line}
    />
  )
}

function TopicPreview({
  channel,
  own,
  variant,
  topic,
  line,
  heading,
}: {
  channel: TopicChannel
  own?: boolean
  variant: 'header' | 'voice'
  topic: string
  line: string
  heading?: ReactNode
}) {
  const [open, setOpen] = useState(false)
  const trigger = useRef<HTMLButtonElement>(null)
  return (
    <>
      <LinkButton
        ref={trigger}
        data-topic
        data-channel-summary={heading ? true : undefined}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        tone="muted"
        place={
          heading ? 'min-w-0 max-w-full' : variant === 'header' ? 'w-full lg:w-fit' : undefined
        }
      >
        {heading}
        {heading && (
          <span aria-hidden className="hidden h-4 w-px shrink-0 bg-outline-variant lg:block" />
        )}
        <span
          data-topic-text=""
          className={
            variant === 'header'
              ? 'max-w-full min-w-0 truncate text-xs lg:text-sm'
              : 'line-clamp-2 text-sm'
          }
        >
          <Masked text={line} />
        </span>
      </LinkButton>
      {open && (
        <TopicWindow
          channel={channel}
          own={own}
          topic={topic}
          anchor={trigger}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  )
}

function TopicWindow({
  channel,
  own,
  topic,
  anchor,
  onClose,
}: {
  channel: TopicChannel
  own?: boolean
  topic: string
  anchor: React.RefObject<HTMLButtonElement | null>
  onClose: () => void
}) {
  const ownerOfView = useOwnServer(
    useStore(s => (s.view?.kind === 'channel' ? s.view.server : null))
  )
  const titleId = useId()
  const Icon = channel.kind === 'voice' ? Volume2 : Hash
  return (
    <Anchored anchor={{ el: anchor }} size="text" labelledBy={titleId} onClose={onClose}>
      {sheet => (
        <>
          <Inset row pad="lg" inset="bar" gap="sm" place="shrink-0">
            <Icon size={18} className="shrink-0 text-on-surface-variant" />
            <h2
              id={titleId}
              className="min-w-0 flex-1 truncate text-base font-medium text-on-surface"
            >
              <Masked text={channel.name} own={own ?? ownerOfView} />
            </h2>
            {!sheet && <CloseButton onClick={onClose} />}
          </Inset>
          <Surface
            tone="plain"
            radius="none"
            border="top"
            inset="bar"
            pad="lg"
            place="min-h-0 flex-auto overflow-y-auto overscroll-contain"
            onClickCapture={e => {
              if (e.target instanceof Element && e.target.closest('a')) onClose()
            }}
          >
            <TopicText topic={topic} />
          </Surface>
        </>
      )}
    </Anchored>
  )
}

// The topic of a channel as it is edited: `save` keeps it and gives what went wrong, if anything.
export function TopicEditor({
  saved,
  max = TOPIC_MAX,
  save: keep,
}: {
  saved: string
  max?: number
  save: (topic: string) => Promise<string | null>
}) {
  const [text, setText] = useState(saved)
  const [seen, setSeen] = useState(saved)
  if (seen !== saved) {
    setSeen(saved)
    if (text === seen) setText(saved)
  }
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const [busy, setBusy] = useState(false)
  const id = useId()

  const count = charCount(cleanTopic(text))
  const over = count > max
  const changed = cleanTopic(text) !== saved

  const save = async () => {
    if (over) {
      setError(`Topic must be at most ${max} characters`)
      return
    }
    setBusy(true)
    const err = await keep(text)
    setBusy(false)
    setError(err)
    if (err) return
    setDone(true)
    setText(cleanTopic(text))
  }

  return (
    <Stack gap="sm">
      <label htmlFor={id} className="text-xs text-on-surface-variant">
        Topic
      </label>
      <textarea
        id={id}
        rows={3}
        value={text}
        onChange={e => {
          setText(e.target.value)
          setError(null)
          setDone(false)
        }}
        placeholder="What is this channel about?"
        aria-invalid={over || error !== null}
        aria-describedby={error ? `${id}-count ${id}-error` : `${id}-count`}
        className={`${fieldShapeLook} resize-y ${fieldEdge(over || error !== null)}`}
      />
      <Row gap="md" align="start" justify="between">
        <div className="min-w-0">
          <FieldError id={`${id}-error`} message={error} />
          {done && !error && <p className="text-xs text-on-surface-variant">Saved</p>}
        </div>
        <span aria-live="polite" className="sr-only">
          {topicAnnouncement(count, done && !error)}
        </span>
        <span
          id={`${id}-count`}
          className={`shrink-0 text-xs tabular-nums ${over ? 'text-error' : 'text-on-surface-variant'}`}
        >
          {count}/{max}
        </span>
      </Row>
      <Row gap="sm" justify="end">
        <Button
          size="md"
          onClick={() => {
            setText(saved)
            setError(null)
            setDone(false)
          }}
          disabled={text === saved}
        >
          Cancel
        </Button>
        <Button
          variant="filled"
          size="md"
          onClick={() => void save()}
          disabled={busy || over || !changed}
        >
          Save
        </Button>
      </Row>
    </Stack>
  )
}
