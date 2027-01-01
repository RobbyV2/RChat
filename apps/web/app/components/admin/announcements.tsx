'use client'
import type { Announcement } from '../../lib/announcements'
import { ask, asked, sendTo } from '../../lib/asks'
import { useAccount, useConn } from '../../lib/client/react'
import { useEffect, useRef, useState } from 'react'
import { orMissing } from '../../lib/api_errors'
import { errorText, useStore } from '../../lib/store'
import { PageRow, type PageGroupOf } from '../settings_page'
import { Button, TextField } from '../controls'
import { ROW_INSET } from '../../lib/layout'
import { Grid, Inset, Row, Stack } from '../layout'
import { Loaded, useAccountSource, useRefreshOn } from '../loaded'
import { ops } from '../../lib/asks'
import { useAdminDraft } from './config_state'

const REFRESH = ['rchat-announcements', 'online']
const EMPTY = { message: '', start: '', end: '' }

function AnnouncementEditor() {
  const conn = useConn()
  const scope = useStore(s => JSON.stringify([conn.origin, s.me?.username]))
  return <Editor key={scope} />
}

export const ANNOUNCEMENTS: PageGroupOf = { label: 'Announcements', body: <AnnouncementEditor /> }

function Editor() {
  const ownerSession = useAccount()
  const { draft, setDraft, clearDraft } = useAdminDraft<typeof EMPTY>()
  const { message, start, end } = draft ?? EMPTY
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const brand = useStore(s => s.brand)
  const mounted = useRef(false)
  const [load, source] = useAccountSource(
    () => asked(ask.adminAnnouncements(), rows => rows as Announcement[] | null, orMissing(null)),
    [brand],
    { everyMs: 30000 }
  )
  useRefreshOn(source, { events: REFRESH })
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  async function save(id?: string) {
    if (busy) return
    const mark = ownerSession.lifetime.sessionMark()
    const current = () => mounted.current && mark === ownerSession.lifetime.sessionMark()
    setBusy(true)
    setError('')
    try {
      if (id) await sendTo(ownerSession, ask.call(ops.admin_remove_announcement, { path: { id } }))
      else {
        const starts_at = start ? new Date(start).getTime() / 1000 : 0
        const ends_at = new Date(end).getTime() / 1000
        if (!Number.isFinite(ends_at) || ends_at <= starts_at)
          throw new Error('Choose an end time after the start.')
        await sendTo(
          ownerSession,
          ask.call(ops.admin_schedule_announcement, { body: { message, starts_at, ends_at } })
        )
        if (current()) clearDraft()
      }
      if (current()) window.dispatchEvent(new Event('rchat-announcements'))
    } catch (e) {
      if (current()) setError(errorText(e))
    } finally {
      if (current()) setBusy(false)
    }
  }
  const form = (
    <>
      <Stack
        as="form"
        gap="sm"
        onSubmit={e => {
          e.preventDefault()
          void save()
        }}
      >
        <label className="text-sm font-medium">
          <Stack as="span" gap="2xs">
            Announcement
            <TextField
              required
              maxLength={500}
              value={message}
              onChange={e => setDraft({ message: e.target.value, start, end })}
              named="outside"
            />
          </Stack>
        </label>
        <Grid cols="cards" align="end" gap="sm">
          <label className="min-w-0 text-sm">
            <Stack as="span" gap="2xs">
              Start (leave blank for now)
              <TextField
                type="datetime-local"
                value={start}
                onChange={e => setDraft({ message, start: e.target.value, end })}
                named="outside"
              />
            </Stack>
          </label>
          <label className="min-w-0 text-sm">
            <Stack as="span" gap="2xs">
              End
              <TextField
                type="datetime-local"
                required
                value={end}
                onChange={e => setDraft({ message, start, end: e.target.value })}
                named="outside"
              />
            </Stack>
          </label>
        </Grid>
        <Row gap="sm" wrap justify="between">
          <p className="text-xs text-on-surface-variant">Dates use your local time.</p>
          <Button type="submit" variant="filled" size="md" disabled={busy}>
            {start ? 'Schedule announcement' : 'Publish now'}
          </Button>
        </Row>
      </Stack>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
    </>
  )
  return (
    <PageRow id="announcements">
      <Loaded load={load} what="the announcements">
        {rows =>
          rows === null ? (
            <p>Announcements are unavailable on this server version.</p>
          ) : (
            <Inset {...ROW_INSET} gap="md">
              {form}
              <Stack gap="sm">
                <h3 className="text-sm font-medium">Active and upcoming</h3>
                {!rows.length && (
                  <p className="text-sm text-on-surface-variant">No announcements.</p>
                )}
                {rows.map(a => (
                  <Inset key={a.id} border="top" pad="xs" inset="ends">
                    <Row gap="sm" wrap>
                      <div className="min-w-0 grow basis-48">
                        <p className="break-words text-sm">{a.message}</p>
                        <p className="text-xs text-on-surface-variant">
                          {new Date(a.starts_at * 1000).toLocaleString()} to{' '}
                          {new Date(a.ends_at * 1000).toLocaleString()}
                        </p>
                      </div>
                      <Button variant="danger" disabled={busy} onClick={() => void save(a.id)}>
                        Remove
                      </Button>
                    </Row>
                  </Inset>
                ))}
              </Stack>
            </Inset>
          )
        }
      </Loaded>
    </PageRow>
  )
}
