'use client'

import { FaceAvatar } from './face_avatar'
import { personName, p2pKey, p2pName, type Said } from '../lib/names'
import { Name, useNameLabels } from './name'
import { useState, type ReactNode } from 'react'
import { Forward, Image as ImageIcon, X } from 'lucide-react'
import { BlockedQuote } from './blocking'
import { PreviewRow, PreviewSpoiler, RevealChannelPreview } from './preview_reveal'
import { useStore } from '../lib/store'
import { useForwardAccess } from '../lib/forward_access'
import { snippetParts, type SnippetPart } from '../lib/replies'
import { PLACEHOLDER } from '../lib/e2ee/content'
import { plainStamps } from '../lib/timestamps'
import type { ReplyRef } from '../lib/types'
import { useShownOrNull } from './shown_user'
import { IconButton, Chip } from './controls'
import { Masked, useOwn } from './ui'
import { WebhookBadge } from './webhooks'
import { isWebhookAuthor } from '../lib/webhooks'
import { Row, Stack, Surface } from './layout'
import { compactGutterCls, gutterCls } from './grouped_row'
import type { ComposerList, Replying } from '../lib/place/composer'
import { useLive } from '../lib/place/react'
import { useCompose } from '../lib/place/use_composer'
import { inlineRowLook } from '../lib/controls'
import { OVERRIDE_LINES, type ReplyPreference } from '../lib/reply_preference'

// A small marker for forwarded messages where only a line of them is shown (search, quotes).
export function ForwardedTag() {
  return (
    <Row as="span" data-forwarded-tag gap="3xs" ink="muted" look="italic" place="shrink-0">
      <Forward size={11} className="shrink-0" />
      Forwarded
    </Row>
  )
}

export function Snippet({
  quote,
  own = false,
}: {
  quote: Pick<ReplyRef, 'content' | 'has_media'>
  own?: boolean
}) {
  if (!quote.content)
    return (
      <Row as="span" gap="2xs">
        <span className="truncate italic">
          {quote.has_media ? 'Click to see attachment' : 'Click to see message'}
        </span>
        {quote.has_media && <ImageIcon size={14} className="shrink-0" />}
      </Row>
    )
  const parts = snippetParts(plainStamps(quote.content))
  return (
    <Row as="span" gap="2xs">
      <span className={parts.some(p => p.spoiler) ? 'min-w-0 break-words' : 'truncate'}>
        <SpoilerLine parts={parts} own={own} />
      </span>
      {quote.has_media && <ImageIcon size={14} className="shrink-0" />}
    </Row>
  )
}

// Each spoiler in the excerpt opens independently. The personal word filter still applies.
export function SpoilerLine({ parts, own = false }: { parts: SnippetPart[]; own?: boolean }) {
  return (
    <>
      {parts.map((part, i) =>
        part.spoiler ? (
          <PreviewSpoiler key={i + ':' + part.text}>
            <Masked text={part.text} code own={own} />
          </PreviewSpoiler>
        ) : (
          <Masked key={i} text={part.text} code own={own} />
        )
      )}
    </>
  )
}

// The quoted message above a reply. Click it to go to the original. `local`: a P2P quote, whose
// author carries a P2P key where an account carries its username; it shows the P2P name alone.
export function ReplyPreview({
  quote,
  avatar,
  color,
  local = false,
  onJump,
}: {
  quote: ReplyRef
  avatar: number | 'time'
  color?: string
  local?: boolean
  onJump: (id: number) => void
}) {
  const blocked = useStore(s => (quote.author ? s.blocked[quote.author.username] === true : false))
  const server = useStore(s => (!local && s.view?.kind === 'channel' ? s.view.server : null))
  const author = useShownOrNull(quote.author, server)
  const say = useNameLabels()
  const [shown, setShown] = useState<string | null>(null)
  const viewer = useStore(s => s.me?.username)
  const authorKey = JSON.stringify([viewer, quote.id, quote.author?.username])
  const own = useOwn(quote.author?.username)
  // A quoted encrypted message reads from what this device opened of it.
  const opened = useStore(s => {
    const x = s.e2ee.shown[quote.id]
    return x?.kind === 'ok' ? x.text : null
  })
  const copy = useForwardAccess(
    quote.forward ? { forward: quote.forward, channel_id: null } : null,
    {
      active: !local && !quote.partial && !quote.deleted && (!blocked || shown === authorKey),
    }
  )
  // Match the column below even when zoom changes the timestamp width. Blocked
  // quotes must also leave room for the full height of the Show button.
  const preview = (content: ReactNode) => (
    <Row
      data-reply-to={quote.id}
      data-reply-loading={quote.partial || undefined}
      gap={avatar === 'time' ? 'sm' : 'md'}
      text="xs"
      ink="muted"
      look="min-h-5"
    >
      <span
        aria-hidden
        className={
          avatar === 'time'
            ? `relative self-stretch ${compactGutterCls}`
            : `self-stretch ${gutterCls}`
        }
        style={avatar === 'time' ? undefined : { width: avatar }}
      >
        <span
          className="pointer-events-none absolute top-1/2 left-1/2 w-1/2 rounded-tl-md border-t-2 border-l-2 border-outline-variant"
          style={{ height: 'calc(50% + 4px)' }}
        />
      </span>
      {content}
    </Row>
  )
  if (quote.partial)
    return preview(<span className="h-2 w-32 rounded-full bg-surface-container-highest" />)
  if (quote.deleted || !author)
    return preview(<span className="truncate italic">Original message was deleted</span>)
  if (blocked && shown !== authorKey)
    return preview(<BlockedQuote onShow={() => setShown(authorKey)} />)
  return preview(
    <PreviewRow
      title="Jump to message"
      onOpen={() => onJump(quote.id)}
      className="min-w-0 rounded-sm text-xs text-on-surface-variant hover:text-on-surface"
      contentClassName={`${inlineRowLook} flex-wrap`}
    >
      <FaceAvatar peer={!!local} person={author} size={16} />
      <span
        style={{ color }}
        className="flex max-w-2/5 min-w-0 shrink-0 font-medium text-on-surface"
      >
        {local ? (
          <Name
            of={p2pName(author.display_name, own)}
            titled={say(p2pKey(author.username))}
            color={color}
            before={quote.mention ? '@' : ''}
            look="min-w-0 truncate font-medium text-on-surface"
          />
        ) : (
          <Name
            of={personName(author, own)}
            withUsername
            fit="line"
            before={quote.mention ? '@' : null}
            place="flex min-w-0"
          />
        )}
      </span>
      {isWebhookAuthor(author.username) && <WebhookBadge />}
      {quote.forwarded && <ForwardedTag />}
      {copy.access === 'open' ? (
        <span className="min-w-0 grow basis-14">
          <Snippet
            key={authorKey}
            quote={
              opened !== null
                ? { ...quote, content: opened }
                : quote.content.startsWith(PLACEHOLDER)
                  ? { ...quote, content: 'Encrypted message' }
                  : quote
            }
            own={own && !quote.forwarded}
          />
        </span>
      ) : (
        copy.target && <RevealChannelPreview target={copy.target} />
      )}
    </PreviewRow>
  )
}

// Context for the current draft, with its actions and dismissal.
export function ComposerBar<const L extends string>({
  children,
  actions,
  layout = 'line',
  onClose,
  closeLabel,
}: {
  children: ReactNode
  actions?: ReactNode
  layout?: 'line' | 'wrap' | 'compact'
  onClose: () => void
  closeLabel: Said<L>
}) {
  const wrapActions = layout === 'wrap'
  const dismiss = <IconButton icon={X} label={closeLabel} size="sm" onClick={onClose} />
  return (
    <Surface
      data-composer-bar
      row
      pad="sm"
      inset="line"
      gap="xs"
      tone="base"
      radius="hero"
      text="sm"
      ink="muted"
      look="@container min-h-9 rounded-b-none"
    >
      <Row
        gap="xs"
        justify="end"
        wrap={wrapActions}
        place="w-full"
        look={layout === 'compact' ? 'forward-preview-layout' : undefined}
      >
        <div
          className={
            wrapActions
              ? 'min-w-0 grow basis-56 truncate @max-sm:basis-full'
              : 'min-w-0 flex-1 truncate'
          }
        >
          {children}
        </div>
        {wrapActions ? (
          <Row gap="xs" justify="end" wrap place="max-w-full">
            {actions}
            {dismiss}
          </Row>
        ) : (
          <>
            {actions}
            {dismiss}
          </>
        )}
      </Row>
    </Surface>
  )
}

// The name of who a draft answers, as its place shows them; null with nobody answered.
export function useAnswered(to: Replying['to'] | null) {
  const shown = useShownOrNull(
    to?.kind === 'account' ? to.user : null,
    to?.kind === 'account' ? to.server : null
  )
  return to?.kind === 'named' ? to.name : shown ? personName(shown) : null
}

function Answered({ to }: { to: Replying['to'] }) {
  const name = useAnswered(to)
  return name && <Name of={name} withUsername look="font-semibold text-on-surface" />
}

// Shown while the answer goes against what its author asked for.
function Overridden({ to, asked }: { to: Replying['to']; asked: ReplyPreference }) {
  const name = useAnswered(to)
  return (
    <span data-reply-override={asked} role="status" className="text-xs whitespace-normal">
      {name && <Name of={name} look="font-medium" />} {OVERRIDE_LINES[asked]}
    </span>
  )
}

// Above a composer while its draft answers a message, whichever place it is in: who is answered,
// whether the answer pings them, and the way out.
export function ReplyBar({ list }: { list: ComposerList }) {
  const compose = useCompose(list)
  const { replying } = useLive(compose.state)
  if (!replying) return null
  const { mention, against } = replying
  return (
    <ComposerBar
      onClose={compose.cancelReply}
      closeLabel="Cancel reply"
      actions={
        mention !== null && (
          <Chip
            title={
              mention ? 'The author will be pinged. Click to turn off' : 'Click to ping the author'
            }
            onClick={compose.toggleReplyMention}
            place="shrink-0"
            on={mention}
          >
            @ {mention ? 'ON' : 'OFF'}
          </Chip>
        )
      }
    >
      <Stack gap="none">
        <span className="truncate">
          Replying to <Answered to={replying.to} />
        </span>
        {against && <Overridden to={replying.to} asked={against} />}
      </Stack>
    </ComposerBar>
  )
}
