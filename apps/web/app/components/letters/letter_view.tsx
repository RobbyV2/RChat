'use client'

import { useId, useRef, useState } from 'react'
import {
  ChevronDown,
  Download,
  Forward,
  LockKeyhole,
  Reply,
  ReplyAll,
  TextQuote,
} from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { canReplyAll, forwardText, type ReplyMode } from '../../lib/letters/compose'
import { canForward, selectForward, type ForwardSelection } from '../../lib/letters/forward'
import { mixedLabel, useCarriers, type Carriers } from '../../lib/letters/mixed_contacts'
import { downloadMixed } from '../../lib/letters/mixed_files'
import type { SealedMail } from '../../lib/letters/sealed_mail'
import type { ConversationView, LetterNode } from '../../lib/letters/types'
import { sharing } from '../../lib/platform'
import { STAMP_MAX } from '../../lib/timestamps'
import { sizeText } from '../../lib/upload_expiry'
import { audioCandidate } from '../../lib/voice_note/playback'
import { Button, LinkButton } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { LetterAddress } from '../remote_profile'
import { LetterReport } from '../reports/remote'
import { MessageTime } from '../timestamp'
import { Anchored, Masked, FieldError, PanelHeader } from '../ui'
import { AudioAttachment } from '../voice_note/player'
import { ForwardedMessages } from './forward'
import { LetterTimeline } from './letter_timeline'
import { CarrierReceipts, useCarrierReceipts } from './mixed_receipts'
import { SealedActions } from './sealed'

function MixedFiles({
  node,
  cid,
  files = node.mixedFiles,
  author = node.author,
  offset = 0,
}: {
  node: LetterNode
  cid: string
  files?: LetterNode['mixedFiles']
  author?: string
  offset?: number
}) {
  const account = useAccount()
  const previews = useStore(s => s.settings.asset_previews)
  const filesId = useId()
  const { busy, error, run } = useAction()
  if (!files?.length || node.request || node.removed || node.hidden || node.opened !== undefined)
    return null
  return (
    <Stack as="section" aria-label="Attachments" gap="xs">
      {files.map((f, ord) => {
        const load = (signal?: AbortSignal) =>
          downloadMixed(account, cid, node.id, offset + ord, f, signal)
        const save = () =>
          void run(async () => {
            const file = await load()
            if (!sharing().saveBlob(f.name, file)) throw new Error('Could not save this file.')
          })
        if (previews && audioCandidate(f.name, null, f.size))
          return (
            <AudioAttachment
              key={JSON.stringify([cid, node.id, offset + ord, f.root])}
              name={f.name}
              size={f.size}
              own={node.via === 'author' && node.author === author}
              busy={busy}
              load={load}
              save={save}
            />
          )
        return (
          <Row key={ord} gap="sm" wrap justify="between">
            <Stack as="span" id={filesId + ord} gap="3xs" place="max-w-full grow basis-40">
              <span dir="auto" className="text-sm font-medium wrap-anywhere">
                <Masked text={f.name} by={author} file />
              </span>
              <span className="text-xs text-on-surface-variant">{sizeText(f.size)}</span>
            </Stack>
            <Button
              icon={Download}
              variant="tonal"
              aria-describedby={filesId + ord}
              disabled={busy}
              onClick={save}
            >
              Download
            </Button>
          </Row>
        )
      })}
      <FieldError message={error} />
    </Stack>
  )
}

function Person({
  address,
  node,
  carriers,
  author,
}: {
  address: string
  node: LetterNode
  carriers: Carriers
  author?: boolean
}) {
  const local = mixedLabel(address, node.author, node.mixedSalt, carriers)
  return local ? (
    <Name of={local} look="wrap-anywhere" />
  ) : (
    <LetterAddress address={address} author={author} />
  )
}

function People({
  label,
  names,
  node,
  carriers,
}: {
  label: 'To' | 'Cc' | 'Bcc' | 'Added' | 'Removed'
  names: string[]
  node: LetterNode
  carriers: Carriers
}) {
  const [expanded, setExpanded] = useState(false)
  const id = useId()
  if (!names.length) return null
  // Only the author can inspect the blind envelope, and even then names
  // stay out of the initial reading pane until the author asks for them.
  const blind = label === 'Bcc'
  const limit = blind ? 0 : 2
  const shown = expanded ? names : names.slice(0, limit)
  return (
    <Row gap="xs" lineGap="3xs" align="baseline" wrap text="sm" ink="muted">
      <span id={id} className="min-w-0 wrap-anywhere empty:hidden">
        {(!blind || expanded) && <span className="font-medium">{label} </span>}
        {shown.map((person, index) => (
          <span key={person}>
            {index > 0 && ', '}
            <Person address={person} node={node} carriers={carriers} />
          </span>
        ))}
      </span>
      {names.length > limit && (
        <LinkButton
          aria-expanded={expanded}
          aria-controls={id}
          aria-describedby={blind ? undefined : id}
          onClick={() => setExpanded(!expanded)}
        >
          {blind
            ? expanded
              ? 'Hide Bcc'
              : `Show Bcc (${names.length})`
            : expanded
              ? 'Show fewer'
              : `Show ${names.length - limit} more`}
        </LinkButton>
      )}
    </Row>
  )
}

interface LetterViewProps {
  conversation: ConversationView
  mail?: SealedMail
  retry?: () => void
  onReply?: (id: string, mode: ReplyMode | 'forward') => void
  onForward?: (node: LetterNode, selection: ForwardSelection) => void
  onSnooze?: () => void
}

// Buttons and reader shortcuts must offer precisely the same operations.
// The panel withholds onReply in Trash, Requests and while moving a thread.
export function messageActions(
  { conversation, onReply, onForward, mail }: LetterViewProps,
  node: LetterNode
) {
  if (
    !onReply ||
    node.opened === null ||
    node.hidden ||
    node.request ||
    node.removed ||
    conversation.youLeft
  )
    return null
  const reply = () => onReply(node.id, 'reply')
  const all = canReplyAll(node) ? () => onReply(node.id, 'all') : undefined
  const text = forwardText(node) ? () => onReply(node.id, 'forward') : undefined
  let forward: (() => void) | undefined
  if (node.opened && mail) forward = () => onReply(node.id, 'forward')
  else if (onForward && canForward(node))
    forward = () => {
      const selected = selectForward(conversation.cid, conversation.nodes, node.id)
      if (selected) onForward(node, selected)
    }
  return { reply, all, forward, text }
}

function Actions({ actions }: { actions: NonNullable<ReturnType<typeof messageActions>> }) {
  const trigger = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  const close = () => setOpen(false)
  return (
    <Row as="footer" gap="xs" role="group" aria-label="Message actions" wrap>
      <Button
        variant="tonal"
        icon={Reply}
        title="Reply (R)"
        aria-keyshortcuts="R"
        onClick={actions.reply}
      >
        Reply
      </Button>
      {actions.all && (
        <Button icon={ReplyAll} title="Reply all (A)" aria-keyshortcuts="A" onClick={actions.all}>
          Reply all
        </Button>
      )}
      {actions.forward && actions.text ? (
        <>
          <Button
            ref={trigger}
            icon={Forward}
            title="Forward a copy (F) or as text"
            aria-keyshortcuts="F"
            aria-expanded={open}
            aria-haspopup="dialog"
            onClick={() => setOpen(!open)}
          >
            Forward <ChevronDown size={14} aria-hidden />
          </Button>
          {open && (
            <Anchored
              anchor={{ el: trigger }}
              label="Forward message"
              onClose={close}
              isolated
              raised
            >
              <PanelHeader
                icon={Forward}
                title="Forward message"
                closeTitle="Close"
                onClose={close}
              />
              <Inset gap="2xs" pad="sm">
                <Button
                  align="start"
                  icon={Forward}
                  onClick={() => {
                    close()
                    actions.forward?.()
                  }}
                >
                  Forward a copy
                </Button>
                <Button
                  align="start"
                  icon={TextQuote}
                  onClick={() => {
                    close()
                    actions.text?.()
                  }}
                >
                  Forward as text
                </Button>
              </Inset>
            </Anchored>
          )}
        </>
      ) : actions.forward ? (
        <Button icon={Forward} title="Forward (F)" aria-keyshortcuts="F" onClick={actions.forward}>
          Forward
        </Button>
      ) : actions.text ? (
        <Button
          icon={Forward}
          title="Start a new letter with just this message’s text"
          aria-keyshortcuts="F"
          onClick={actions.text}
        >
          Forward as text
        </Button>
      ) : null}
    </Row>
  )
}

export function LetterView(props: LetterViewProps) {
  const { conversation, mail, retry, onSnooze } = props
  const carriers = useCarriers()
  const authored = conversation.nodes.some(
    n => n.via === 'author' && n.mixedSalt && !n.hidden && !n.removed && !n.request
  )
  const receipts = useCarrierReceipts(authored ? carriers : [], conversation.cid)
  return (
    <LetterTimeline
      key={conversation.cid}
      conversation={conversation}
      snooze={onSnooze}
      shortcut={(node, key) => {
        const actions = messageActions(props, node)
        if (key === 'r') return actions?.reply
        if (key === 'a') return actions?.all
        return actions?.forward ?? actions?.text
      }}
    >
      {(node, parent) => {
        const actions = messageActions(props, node)
        const plain = !node.request && !node.removed && node.opened === undefined
        const locked = node.opened === null
        return (
          <>
            <Stack as="header" gap="2xs">
              <Row gap="xs" lineGap="3xs" align="baseline" wrap text="sm">
                <h3 className="min-w-0 font-semibold wrap-anywhere">
                  <span className="font-normal text-on-surface-variant">From </span>
                  <Person address={node.author} node={node} carriers={carriers} author />
                </h3>
                {Math.abs(node.at) <= STAMP_MAX && (
                  <MessageTime
                    ts={node.at}
                    className="ml-auto tabular-nums wrap-anywhere text-on-surface-variant"
                  />
                )}
              </Row>
              {node.opened !== undefined && (
                <Row as="span" gap="2xs" text="sm" ink="primary" look="font-medium">
                  <LockKeyhole size={16} aria-hidden className="shrink-0" />
                  {locked ? 'Sealed letter · locked' : 'Sealed letter'}
                </Row>
              )}
              {node.via === 'bcc' && (
                <span className="text-sm font-medium text-primary">Bcc to you</span>
              )}
              {node.via === 'chain' && (
                <span className="text-sm text-on-surface-variant">Shared earlier message</span>
              )}
              <People node={node} carriers={carriers} label="To" names={node.to} />
              <People node={node} carriers={carriers} label="Cc" names={node.cc} />
              {node.via === 'author' && node.bcc && (
                <People node={node} carriers={carriers} label="Bcc" names={node.bcc} />
              )}
              <People node={node} carriers={carriers} label="Added" names={node.added} />
              <People node={node} carriers={carriers} label="Removed" names={node.dropped} />
              <CarrierReceipts node={node} carriers={carriers} receipts={receipts} />
              {parent && (
                <span className="text-sm wrap-anywhere text-on-surface-variant">
                  In reply to <Person address={parent.author} node={parent} carriers={carriers} />
                </span>
              )}
              {node.mixedGap && plain && (
                <span role="status" className="text-sm text-on-surface-variant">
                  {node.mixedGap === 'unchecked'
                    ? 'An earlier message couldn’t be checked.'
                    : 'An earlier message isn’t available.'}
                </span>
              )}
            </Stack>
            {!locked &&
              !node.removed &&
              !node.request &&
              node.subject.trim() &&
              node.subject !== conversation.subject && (
                <h4 dir="auto" className="font-medium wrap-anywhere">
                  <Masked text={node.subject} by={node.author} />
                </h4>
              )}
            {(node.body || node.removed || locked) && (
              <p dir="auto" className="text-base leading-relaxed wrap-anywhere whitespace-pre-wrap">
                {node.removed ? (
                  'This message is no longer available.'
                ) : locked ? (
                  "This message can't be opened."
                ) : (
                  <Masked text={node.body} by={node.author} />
                )}
              </p>
            )}
            {plain && !!node.snapshots?.length && (
              <Stack gap="sm">
                <strong className="text-sm wrap-anywhere">
                  Forwarded by <Person address={node.author} node={node} carriers={carriers} />
                </strong>
                <ForwardedMessages
                  quotes={node.snapshots}
                  forwarder={node.author}
                  downloads={quote =>
                    quote.files?.length && quote.file_start !== undefined ? (
                      <MixedFiles
                        node={node}
                        cid={conversation.cid}
                        files={quote.files}
                        author={quote.author}
                        offset={quote.file_start}
                      />
                    ) : null
                  }
                />
              </Stack>
            )}
            {plain && !node.snapshots?.length && !!node.mixedFiles?.length && (
              <MixedFiles node={node} cid={conversation.cid} />
            )}
            {mail && node.opened !== undefined && !node.removed && (
              <SealedActions key={node.id} node={node} mail={mail} retry={retry} />
            )}
            {actions && <Actions actions={actions} />}
            <LetterReport cid={conversation.cid} node={node} />
          </>
        )
      }}
    </LetterTimeline>
  )
}
