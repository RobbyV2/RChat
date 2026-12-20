'use client'

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { Leaderboard, LeaderboardEntry, MemberCounter } from '../lib/api/gen'
import { useAccount } from '../lib/client/react'
import type { AutomationsPlace } from '../lib/place/automations'
import { leaderboardOf, type LeaderboardAt } from '../lib/place/leaderboard'
import { HostedServer } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { errorText, useStore } from '../lib/store'
import { Button, CheckRow, Select, TextField } from './controls'
import { Name } from './name'
import { Dialog, FieldError } from './ui'
import { Inset, Row, Stack, Surface } from './layout'

export function HostedLeaderboard() {
  const account = useAccount()
  const dialog = useStore(s => s.activeDialog)
  return dialog?.kind === 'leaderboard' ? (
    <LeaderboardDialog key={dialog.server} place={HostedServer.open(account, dialog.server)} />
  ) : null
}

const unit = (counter: string) => (counter === 'xp' ? 'XP' : counter)
const score = (counter: string, entry: LeaderboardEntry) =>
  entry.value.toLocaleString() + ' ' + unit(counter)
const level = (entry: LeaderboardEntry) => (entry.level === null ? '' : 'Level ' + entry.level)

export function Standings({
  at,
  page,
  busy,
  read,
  hide,
}: {
  at: LeaderboardAt
  page: Leaderboard
  busy: boolean
  read: (counter: string, cursor: string | null) => void
  hide: (hidden: boolean) => void
}) {
  return (
    <>
      <Row gap="md" wrap justify="between">
        <div className="min-w-0">
          <h3 className="break-words font-medium">{at.server}</h3>
          {at.local && (
            <p className="text-xs text-on-surface-variant">From messages this device has</p>
          )}
        </div>
        <Select
          label="Counter"
          labelShown={false}
          value={page.counter}
          disabled={busy}
          onChange={e => read(e.target.value, null)}
        >
          {page.counters.map(c => (
            <option key={c} value={c}>
              {unit(c)}
            </option>
          ))}
        </Select>
      </Row>
      <Surface pad="md" tone="low" text="sm">
        <Row gap="md" justify="between" wrap>
          <p>
            {page.me ? (
              <>
                <strong>You · #{page.me.rank}</strong>
                {page.me.level !== null && <> · {level(page.me)}</>} ·{' '}
                {score(page.counter, page.me)}
                {page.hidden && (
                  <span className="block text-xs text-on-surface-variant">
                    Only you see this rank
                  </span>
                )}
              </>
            ) : (
              'You haven’t earned points yet'
            )}
          </p>
          <CheckRow label="Hide me" checked={page.hidden} onChange={hide} disabled={busy} />
        </Row>
      </Surface>
      <Stack
        gap="none"
        as="ol"
        aria-label="Ranked members"
        text="sm"
        look="divide-y divide-outline-variant"
      >
        {page.entries.map(row => (
          <Inset key={row.username} as="li" row gap="sm" pad="sm" look="tabular-nums">
            <span className="w-8 shrink-0 text-right text-on-surface-variant">{row.rank}</span>
            <div className="min-w-0 flex-1 break-words">
              <Name of={at.name(row.username)} />
              {row.level !== null && (
                <span className="block text-xs text-on-surface-variant">{level(row)}</span>
              )}
            </div>
            <span className="font-medium">{score(page.counter, row)}</span>
          </Inset>
        ))}
      </Stack>
      {!page.entries.length && (
        <p className="text-sm text-on-surface-variant">No public scores yet.</p>
      )}
      {page.next && (
        <Button
          variant="tonal"
          size="md"
          disabled={busy}
          onClick={() => read(page.counter, page.next)}
        >
          Load more
        </Button>
      )}
    </>
  )
}

export function CounterLookup({ at }: { at: LeaderboardAt }) {
  const [who, setWho] = useState('')
  const [rows, setRows] = useState<{ who: string; values: MemberCounter[] } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const lookup = async () => {
    const key = at.member(who)
    if (!key || busy) return
    setBusy(true)
    setRows(null)
    setError(null)
    try {
      setRows({ who: key, values: await at.counters(key) })
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <details className="border-t border-outline-variant">
      <summary className="cursor-pointer font-medium">Member counters</summary>
      <Inset pad="md" gap="sm">
        <Row
          as="form"
          gap="sm"
          align="end"
          onSubmit={e => {
            e.preventDefault()
            void lookup()
          }}
        >
          <TextField
            label="Member"
            disabled={busy}
            value={who}
            onChange={e => {
              setWho(e.target.value)
              setRows(null)
            }}
          />
          <Button type="submit" variant="tonal" size="md" disabled={busy || !who.trim()}>
            View
          </Button>
        </Row>
        <FieldError message={error} />
        {rows && (
          <Stack gap="sm" aria-live="polite">
            <Name of={at.name(rows.who)} />
            {!rows.values.length && <p>No counters for this member.</p>}
            <Stack gap="xs" as="dl">
              {rows.values.map(v => (
                <Row key={v.name} gap="md" justify="between">
                  <dt>{unit(v.name)}</dt>
                  <dd>{v.value.toLocaleString()}</dd>
                </Row>
              ))}
            </Stack>
          </Stack>
        )}
      </Inset>
    </details>
  )
}

export function LeaderboardDialog({ place }: { place: AutomationsPlace }) {
  const at = useMemo(() => leaderboardOf(place), [place])
  const manages = useLive(at.manages)
  const [page, setPage] = useState<Leaderboard | null>(null)
  const [busy, setBusy] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const request = useRef(0)
  const read = useCallback(
    async (counter: string, cursor: string | null, hide?: boolean) => {
      const id = ++request.current
      setBusy(true)
      setError(null)
      try {
        if (hide !== undefined) await at.hide(hide)
        const result = await at.read(counter, cursor)
        if (id === request.current)
          setPage(prev => {
            if (!cursor || !prev || prev.counter !== counter) return result
            const seen = new Set(prev.entries.map(e => e.username))
            return {
              ...result,
              entries: [...prev.entries, ...result.entries.filter(e => !seen.has(e.username))],
            }
          })
      } catch (e) {
        if (id === request.current) {
          setError(errorText(e))
          setPage(null)
        }
      } finally {
        if (id === request.current) setBusy(false)
      }
    },
    [at]
  )
  useEffect(() => {
    void read('xp', null)
    return () => {
      request.current++
    }
  }, [read])
  return (
    <Dialog full size="lg" title="Leaderboard" onClose={at.close}>
      <Stack gap="lg" aria-busy={busy}>
        <FieldError message={error} />
        {error && (
          <Button variant="tonal" size="md" onClick={() => read('xp', null)}>
            Try again
          </Button>
        )}
        {busy && !page && <p role="status">Loading leaderboard…</p>}
        {page && (
          <Standings
            at={at}
            page={page}
            busy={busy}
            read={read}
            hide={hidden => read(page.counter, null, hidden)}
          />
        )}
        {manages && <CounterLookup at={at} />}
      </Stack>
    </Dialog>
  )
}
