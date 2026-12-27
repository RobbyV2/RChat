'use client'

import { useEffect, useMemo, useRef, useState } from 'react'
import { Crown, RotateCcw, SearchX } from 'lucide-react'
import { NO_FILTERS, allowedFilters, filtering, type MemberFilters } from '../lib/member_filters'
import { handleName, personName } from '../lib/names'
import { featureAt, isUnsupported } from '../lib/place/feature'
import {
  memberSearch as searchFeature,
  type MemberSearch,
  type SearchChoices,
  type SearchRow,
} from '../lib/place/member_search'
import { moderation, type Moderation } from '../lib/place/moderation'
import type { Place } from '../lib/place/place'
import { useLive, useWatch } from '../lib/place/react'
import { Button } from './controls'
import { Loaded, More } from './loaded'
import { Inset, Row, Stack } from './layout'
import { MemberFilterBar, MemberTable, MemberTableRow } from './member_table'
import { Name } from './name'
import { MemberAvatar } from './p2p/p2p_badge'
import { MemberCard } from './p2p/p2p_server_roles'
import { Badge } from './profile_card'
import { TimeoutBadge, useNow } from './timeout_dialog'
import { UserAvatar } from './user_avatar'
import { time } from '../lib/platform/time'

function RowTimeout({ moderated, who }: { moderated: Moderation; who: string }) {
  const { timeout } = useWatch(() => moderated.member(who), [moderated, who])
  const now = useNow(timeout !== null && timeout.ends > time().now())
  return timeout && timeout.ends > now ? <TimeoutBadge t={timeout} compact /> : null
}

function MemberResult({
  row,
  choices,
  search,
  moderated,
  room,
}: {
  row: SearchRow
  choices: SearchChoices
  search: MemberSearch
  moderated: Moderation | null
  room: string | null
}) {
  const { face } = row
  const handle = face.kind === 'account' ? personName(face.user).username : null
  return (
    <MemberTableRow
      rowKey={row.who}
      avatar={
        face.kind === 'account' ? (
          <UserAvatar person={face.user} size={28} />
        ) : (
          <MemberAvatar members={face.of} ik={face.ik} size={28} />
        )
      }
      name={
        <Stack gap="3xs" place="flex-1">
          <Row gap="xs" wrap lineGap="3xs">
            <Name
              data-member-row={row.who}
              of={row.name}
              color={row.color ?? undefined}
              fit
              place="max-w-full min-w-0"
              look="truncate text-sm font-medium"
            />
            {row.owner && (
              <span
                title="Owner"
                aria-label="Owner"
                role="img"
                className="flex shrink-0 text-tertiary"
              >
                <Crown size={14} aria-hidden />
              </span>
            )}
            {row.creator && <Badge tone="tertiary">Creator</Badge>}
            {row.admin && <Badge tone="primary">Admin</Badge>}
            {moderated && <RowTimeout moderated={moderated} who={row.who} />}
          </Row>
          {handle && (
            <Name
              of={handleName(handle)}
              before="@"
              fit
              look="truncate text-xs text-on-surface-variant"
            />
          )}
          {row.invited && (
            <span className="text-xs wrap-anywhere text-on-surface-variant">{row.invited}</span>
          )}
        </Stack>
      }
      facts={
        row.invitedBy ? (
          <>
            {row.facts ? `${row.facts} · ` : ''}Joined with{' '}
            <Name of={row.invitedBy} look="text-xs" />
            ’s invite
          </>
        ) : (
          row.facts
        )
      }
      joinedAt={row.joinedAt}
      createdAt={row.createdAt}
      created={choices.created}
      joined={choices.joined}
      menu={(x, y) =>
        search.menu(
          row.who,
          x,
          y,
          choices.cards && room !== null ? <MemberCard room={room} ik={row.who} /> : undefined
        )
      }
    />
  )
}

function List({
  search,
  choices,
  filters,
  moderated,
  room,
  reset,
}: {
  search: MemberSearch
  choices: SearchChoices
  filters: MemberFilters
  moderated: Moderation | null
  room: string | null
  reset: () => void
}) {
  const source = useMemo(() => search.search(filters), [search, filters])
  const load = useLive(source)
  return (
    <Loaded
      load={load}
      what="members"
      empty={
        filtering(filters) ? (
          <Inset pad="lg" gap="sm" align="center" data-load-empty>
            <SearchX size={24} aria-hidden className="text-on-surface-variant" />
            <p role="status" className="text-center text-sm font-medium wrap-anywhere">
              No matching members.
            </p>
            <Button icon={RotateCcw} onClick={reset} variant="tonal">
              Reset search
            </Button>
          </Inset>
        ) : (
          'No members to show.'
        )
      }
    >
      {found => (
        <Stack gap="xs">
          <Row gap="sm" justify="between" wrap>
            <p role="status" className="text-xs text-on-surface-variant tabular-nums">
              Showing {found.items.length} {found.items.length === 1 ? 'member' : 'members'}
            </p>
            {filtering(filters) && (
              <Button icon={RotateCcw} onClick={reset}>
                Reset search
              </Button>
            )}
          </Row>
          <MemberTable created={choices.created} joined={choices.joined} label="Members">
            {found.items.map(row => (
              <MemberResult
                key={row.who}
                row={row}
                choices={choices}
                search={search}
                moderated={moderated}
                room={room}
              />
            ))}
          </MemberTable>
          <More pages={found} auto />
        </Stack>
      )}
    </Loaded>
  )
}

function Body({ search, place }: { search: MemberSearch; place: Place }) {
  const choices = useLive(search.choices)
  useEffect(() => search.watch(), [search])
  const [filters, setFilters] = useState<MemberFilters>(NO_FILTERS)
  const controls = useRef<HTMLDivElement>(null)
  const created = !!choices?.created
  const via = !!choices?.via
  const shown = useMemo(() => allowedFilters(filters, { created, via }), [filters, created, via])
  const moderating = featureAt(moderation, place)
  const moderated = isUnsupported(moderating) ? null : moderating
  if (!choices) return null
  const reset = () => {
    setFilters({ ...NO_FILTERS, sort: shown.sort })
    // The reset button disappears along with the old results.
    controls.current?.querySelector<HTMLInputElement>('input[type="search"]')?.focus()
  }
  return (
    <Stack as="section" aria-label="Member directory" data-member-search gap="md">
      {choices.filters && (
        <div ref={controls} role="search" aria-label="Members" className="min-w-0">
          <MemberFilterBar
            value={shown}
            onChange={setFilters}
            choices={{ roles: choices.roles, via: choices.via, created: choices.created }}
          />
        </div>
      )}
      <List
        search={search}
        choices={choices}
        filters={choices.filters ? shown : NO_FILTERS}
        reset={reset}
        moderated={moderated}
        room={place.kind === 'p2pRoom' ? place.room : null}
      />
      {choices.notes.length > 0 && (
        <Stack as="aside" aria-label="Member permissions" gap="xs">
          {choices.notes.map(n => (
            <p key={n} className="text-xs wrap-anywhere text-on-surface-variant">
              {n}
            </p>
          ))}
        </Stack>
      )}
    </Stack>
  )
}

// The members of a server or a room in its settings: filters, the list 50 at a time, and each
// member's menu.
export function MemberSearchSection({ place }: { place: Place }) {
  const here = featureAt(searchFeature, place)
  return isUnsupported(here) ? null : <Body search={here} place={place} />
}
