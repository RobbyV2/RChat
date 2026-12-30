'use client'

import { useEffect, useId, useMemo, useState, type ReactNode } from 'react'
import { Ellipsis, ExternalLink, Star } from 'lucide-react'
import { useAccount } from '../../lib/client/react'
import { openActionMenu } from '../../lib/actions/menu'
import {
  INSTANCE_INBOX,
  FOLLOWS_INBOX,
  inboxAction,
  inboxPreview,
  type InboxAdapter,
  type InboxEntry,
} from '../../lib/inbox'
import type { InboxLoads } from '../../lib/inbox_list'
import { foldersOf, isPeer, type Letter } from '../../lib/inbox/mailbox'
import { folderName, isolatedFolder } from '../../lib/inbox/prefs'
import { useStable } from '../../lib/stable_key'
import { Covered } from '../covered'
import { Masked } from '../ui'
import { p2pName, personName } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import { useStore } from '../../lib/store'
import { isAutomationAuthor, isKeyedAuthor, isWebhookAuthor } from '../../lib/webhooks'
import { longPress } from '../context_menu'
import { IconButton, ListRow } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { PanelRows } from '../layout/panel_list'
import { Name } from '../name'
import { PreviewFilename, PreviewRow, RevealChannelPreview } from '../preview_reveal'
import { SpoilerLine } from '../replies'
import { useShownOrNull } from '../shown_user'
import { asAccount } from '../../lib/people'
import { MessageTime } from '../timestamp'
import { UserAvatar } from '../user_avatar'
import { AutomationBadge, WebhookBadge } from '../webhooks'
import { MovePicker } from './filters'
import { Rules } from './rules'
import { dragScope } from '../drag'
import { FilingTargets, type useMailRows } from '../mail_rows'
type Selection = ReturnType<typeof useMailRows>
import { Identity, LocalText, PeerMark, Place } from './shared'

// The words after the actor's name; a role name is blurred in streamer mode like other names.
export function InboxAction({ entry }: { entry: Pick<InboxEntry, 'kind' | 'emoji' | 'role'> }) {
  if (entry.kind === 'role' && entry.role)
    return (
      <span className="text-on-surface-variant">
        mentioned @
        <Covered what="role">
          <Masked text={entry.role} />
        </Covered>
      </span>
    )
  return <span className="text-on-surface-variant">{inboxAction(entry)}</span>
}

// The hosted server an entry's actor acted in; null for DMs, friends and P2P entries.
const entryServer = (entry: InboxEntry) =>
  (entry.adapter === INSTANCE_INBOX || entry.adapter === FOLLOWS_INBOX) &&
  entry.where.kind === 'channel'
    ? entry.where.server
    : null

// Asks once per server for the member rows of the actors listed, so rows show server names.
function EntryLooks({ letters }: { letters: readonly Letter[] }) {
  const ensureMembers = useStore(s => s.ensureMembers)
  const key = useMemo(() => {
    const by = new Map<string, Set<string>>()
    // Local searches should never determine which profiles are requested.
    for (const { entry: e, facts, folder } of letters) {
      if (!facts || isolatedFolder(folder)) continue
      const server = entryServer(e)
      if (server === null || isKeyedAuthor(e.actor.username)) continue
      by.set(server, (by.get(server) ?? new Set()).add(e.actor.username))
    }
    return [...by].map(([server, names]): [string, string[]] => [server, [...names].sort()])
  }, [letters])
  const wanted = useStable(key)
  useEffect(() => {
    for (const [server, names] of wanted) void ensureMembers(server, names)
  }, [wanted, ensureMembers])
  return null
}

interface RowActions {
  selection?: Selection
  onOpen(entry: InboxEntry): void
  onRead(entry: InboxEntry): void
  from?(entry: InboxEntry): void
  edit?(letter: Letter, mode: 'move' | 'rule'): void
}

function EntryRow({
  letter,
  adapter,
  onOpen,
  onRead,
  edit,
  from,
  selection,
}: RowActions & {
  letter: Letter
  adapter: InboxAdapter
}) {
  const acct = useAccount()
  const streamer = useStore(s => s.streamer)
  const description = useId()
  const { entry, star, folder, reason } = letter
  const visible = adapter.canPreview?.(entry) !== false
  const name =
    adapter.actorName?.(entry) ?? (isPeer(entry) ? p2pName(entry.actor.display_name) : null)
  const shown = useShownOrNull(visible && !name ? entry.actor : null, entryServer(entry))
  if (adapter.canList?.(entry) === false) return null
  if (!visible) {
    const target = adapter.previewTarget?.(entry)
    if (!target) return null
    return (
      <Row as="li" gap="2xs" wrap place="min-w-0">
        <ListRow
          onClick={() => onOpen(entry)}
          icon={ExternalLink}
          label={<Place entry={entry} />}
          description="Open channel"
          place="flex-1"
        />
        <RevealChannelPreview target={target} />
      </Row>
    )
  }
  const archived = folder === 'archive' || folder === 'trash'
  const spam = folder === 'spam'
  const snippet = inboxPreview(entry, streamer || spam)
  const identity = adapter.identityLabel?.()
  const open = () => onOpen(entry)
  const organize = edit && {
    starred: star,
    archived,
    spam,
    star: () => {
      acct.mailbox.mark(entry, { star: !star })
    },
    archive: () => {
      acct.mailbox.mark(entry, { folder: archived ? 'inbox' : 'archive' })
    },
    trash:
      folder === 'trash'
        ? undefined
        : () => {
            acct.mailbox.mark(entry, { folder: 'trash' })
          },
    quarantine: () => {
      acct.mailbox.mark(entry, { folder: spam ? 'inbox' : 'spam' })
    },
    file: () => edit(letter, 'move'),
    from: from ? () => from(entry) : undefined,
    rule:
      isKeyedAuthor(entry.actor.username) || (name && !entry.peerSender)
        ? undefined
        : () => edit(letter, 'rule'),
  }
  const show = (x: number, y: number) =>
    openActionMenu(
      x,
      y,
      { kind: 'inbox', entry, open, read: () => onRead(entry), organize },
      {},
      acct
    )
  const handle = selection?.row(entry.key, open, show)
  const actor = shown ?? asAccount(entry.actor, 'notice')
  return (
    <Row as="li" gap="none" align="center" place="min-w-0" {...selection?.item(entry.key)}>
      {selection?.check(entry.key)}
      <PreviewRow
        {...(handle ?? longPress(show))}
        data-inbox-item={entry.key}
        data-unread={entry.unread ? 'true' : undefined}
        onOpen={handle?.onClick ?? open}
        className="min-w-0 max-w-full flex-1 rounded-xl text-left hover:bg-surface-container-high"
        onKeyDown={e => {
          if (e.key !== 'ContextMenu' && !(e.shiftKey && e.key === 'F10')) return
          e.preventDefault()
          const pos = e.currentTarget.getBoundingClientRect()
          show(pos.left, pos.bottom)
        }}
      >
        <Inset row pad="sm" gap="sm" align="start">
          <span aria-hidden className="shrink-0 @max-2xs:hidden">
            {name ? (
              <PeerMark actor={entry.actor} size={32} />
            ) : (
              <UserAvatar person={actor} size={32} covered />
            )}
          </span>
          <Stack as="span" id={description} gap="2xs" place="min-w-0 flex-1">
            <Row as="span" gap="xs" align="baseline" wrap justify="between">
              <Row as="span" gap="xs" place="min-w-0 max-w-full grow basis-24">
                {entry.unread && (
                  <span className="size-2 shrink-0 rounded-full bg-primary">
                    <span className="sr-only">Unread</span>
                  </span>
                )}
                <Name
                  of={name ?? personName(actor)}
                  withUsername={!name}
                  fit
                  place="min-w-0"
                  look={
                    entry.unread ? 'truncate text-sm font-semibold' : 'truncate text-sm font-medium'
                  }
                />
                {isWebhookAuthor(entry.actor.username) && <WebhookBadge />}
                {isAutomationAuthor(entry.actor.username) && (
                  <AutomationBadge name={entry.actor.display_name} />
                )}
              </Row>
              <MessageTime
                ts={entry.created_at}
                className="max-w-full text-xs wrap-anywhere text-on-surface-variant"
              />
            </Row>
            <Row
              as="span"
              gap="xs"
              wrap
              lineGap="3xs"
              look="text-xs wrap-anywhere text-on-surface-variant"
            >
              {entry.kind === 'following' && entry.unread && entry.newReplies ? (
                <span>
                  {entry.newReplies} {entry.newReplies === 1 ? 'new reply' : 'new replies'}
                </span>
              ) : (
                <InboxAction entry={entry} />
              )}
              <Place entry={entry} />
            </Row>
            {snippet && (
              <span className="line-clamp-2 text-sm break-words">
                {snippet.kind === 'text' ? (
                  <SpoilerLine parts={snippet.parts} />
                ) : (
                  <PreviewFilename name={snippet.name} spoiler={snippet.spoiler} />
                )}
              </span>
            )}
            {(identity || folder !== 'inbox') && (
              <Row as="span" gap="xs" wrap look="text-xs text-on-surface-variant">
                {identity && <Identity peer label={identity} />}
                {folder !== 'inbox' && (
                  <LocalText>
                    {folderName(folder)}
                    {reason && ' · ' + reason}
                  </LocalText>
                )}
              </Row>
            )}
          </Stack>
        </Inset>
      </PreviewRow>
      {!selection?.picking && (
        <Row gap="none" place="ml-auto shrink-0" justify="end">
          {organize && (
            <IconButton
              icon={Star}
              place="@max-sm:hidden"
              size="sm"
              label={star ? 'Remove star' : 'Star'}
              pressed={star}
              tone={star ? 'primary' : 'plain'}
              onClick={organize.star}
            />
          )}
          <IconButton
            icon={Ellipsis}
            label="Notification actions"
            size="sm"
            aria-haspopup="menu"
            onClick={e => {
              const pos = e.currentTarget.getBoundingClientRect()
              show(pos.left, pos.bottom)
            }}
          />
        </Row>
      )}
    </Row>
  )
}

export function InboxRows({
  inbox,
  letters,
  shown,
  onOpen,
  label,
  empty,
  contained,
  from,
  selection,
}: {
  selection?: Selection
  inbox: InboxLoads
  letters: Letter[]
  shown: Letter[]
  onOpen(entry: InboxEntry): void
  from?(entry: InboxEntry): void
  label: string
  empty: ReactNode
  contained?: boolean
}) {
  const { mailbox } = useAccount()
  const { owner, prefs } = useLive(mailbox)
  const streamer = useStore(s => s.streamer)
  const editable = !!owner && !streamer
  const [editing, setEditing] = useState<{ key: string; mode: 'move' | 'rule' } | null>(null)
  const active =
    editable && editing ? letters.find(l => l.entry.key === editing.key && l.facts) : null
  const close = () => setEditing(null)
  return (
    <>
      <EntryLooks letters={letters} />
      {shown.length ? (
        <Stack
          ref={selection ? dragScope : undefined}
          gap="none"
          place="min-w-0"
          onKeyDownCapture={selection?.keyDown}
        >
          {selection && <FilingTargets group={selection.group} operations={selection.forRow} />}
          <PanelRows label={label} contained={contained} divided>
            {shown.map(letter => {
              const adapter = inbox.adapterOf(letter.entry.adapter)
              return (
                adapter && (
                  <EntryRow
                    key={letter.entry.key}
                    letter={letter}
                    adapter={adapter}
                    onRead={inbox.read}
                    onOpen={onOpen}
                    from={from}
                    selection={selection}
                    edit={
                      editable ? (l, mode) => setEditing({ key: l.entry.key, mode }) : undefined
                    }
                  />
                )
              )
            })}
          </PanelRows>
        </Stack>
      ) : (
        empty
      )}
      {active && editing?.mode === 'move' && (
        <MovePicker custom={foldersOf(prefs)} letters={[active]} close={close} />
      )}
      {active && editing?.mode === 'rule' && (
        <Rules letters={letters} from={active} close={close} />
      )}
    </>
  )
}
