'use client'

import { useEffect, useMemo, useState } from 'react'
import { handleName, personName } from '../lib/names'
import { notesOf, type StaffNote, type StaffChannel } from '../lib/place/member_notes'
import { moderationOf } from '../lib/place/moderation'
import { useWatch } from '../lib/place/react'
import { errorText, useStore } from '../lib/store'
import type { ModerationTarget } from '../lib/store_types'
import { Button, Select, TextArea } from './controls'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'
import { Dialog, DialogActions, FieldError } from './ui'

export default function MemberNotesHost() {
  const dialog = useStore(s => s.activeDialog)
  return dialog?.kind === 'member_notes' ? (
    <MemberNotes key={JSON.stringify([dialog.place.id, dialog.who, dialog.warn])} {...dialog} />
  ) : null
}

export function MemberNotes({ place, who, warn }: ModerationTarget & { warn: boolean }) {
  const close = useStore(s => s.closeDialog)
  const { member } = moderationOf(place)
  const { name, user } = useWatch(() => member(who), [member, who])
  const notes = useMemo(() => notesOf(place, who), [place, who])
  const [channels, setChannels] = useState<StaffChannel[] | null>(null)
  const [channel, setChannel] = useState('')
  const [text, setText] = useState('')
  const [rows, setRows] = useState<StaffNote[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [reload, setReload] = useState(0)
  const [deleting, setDeleting] = useState<StaffNote['id'] | null>(null)
  const limit = warn ? 300 : 1000
  const valid = text.trim().length > 0 && [...text.trim()].length <= limit
  const ready = warn || ((!notes.channels || !!channel) && rows !== null)
  useEffect(() => {
    if (warn) return
    let here = true
    const load = async () => {
      try {
        if (notes.channels && !channel) {
          const options = await notes.channels()
          if (here) setChannels(options)
        } else {
          const list = await notes.read(channel)
          if (here) setRows(list)
        }
      } catch (e) {
        if (here) setError(errorText(e))
      }
    }
    void load()
    return () => {
      here = false
    }
  }, [warn, notes, channel, reload])
  const save = async (remove?: StaffNote['id']) => {
    if (busy || !ready || (remove === undefined && !valid)) return
    setBusy(true)
    setError(null)
    try {
      if (warn) {
        await notes.warn(text.trim())
        const s = place.account.store.getState()
        if (
          s.activeDialog?.kind === 'member_notes' &&
          s.activeDialog.place === place &&
          s.activeDialog.who === who &&
          s.activeDialog.warn
        )
          s.closeDialog()
        return
      }
      if (remove === undefined) {
        await notes.write(channel, text.trim())
        setText('')
      } else {
        await notes.remove(channel, remove)
        setDeleting(null)
      }
      setRows(null)
      setReload(n => n + 1)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title={warn ? 'Warn member' : 'Staff notes'} onClose={close}>
      <Stack gap="lg">
        <Stack gap="xs">
          <Name
            of={user ? personName(user) : handleName(name)}
            withUsername
            look="font-medium break-words"
          />
          <p className="text-sm text-on-surface-variant">
            {warn
              ? notes.channels
                ? 'The server records the warning. The reason goes directly to the member when you’re both online, for up to seven days.'
                : 'The member receives the reason in a private notice. Moderators can also read it in the audit log.'
              : notes.channels
                ? 'Choose a restricted staff channel. Anyone with access to its history may read the signed notes. Deleting a note hides it from the list, but copies can remain on other devices.'
                : 'Only moderators with Kick can read these notes. The member receives no notice.'}
          </p>
        </Stack>
        {!warn &&
          notes.channels &&
          (channels?.length === 0 ? (
            <p role="status" className="text-sm">
              Create a restricted text channel for staff before adding notes.
            </p>
          ) : (
            <Select
              label="Staff channel"
              value={channel}
              disabled={busy || !channels}
              onChange={e => {
                setChannel(e.target.value)
                setRows(null)
                setDeleting(null)
                setText('')
                setError(null)
              }}
            >
              <option value="">Choose a channel</option>
              {channels?.map(c => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </Select>
          ))}
        {!warn && !ready && !error && (!notes.channels || channel) && (
          <p role="status">Loading notes…</p>
        )}
        {ready && (
          <Stack gap="xs">
            <TextArea
              label={warn ? 'Reason' : 'New note'}
              rows={3}
              resize="y"
              autoFocus
              value={text}
              disabled={busy}
              onChange={e => setText(e.target.value)}
            />
            <p className="text-xs text-on-surface-variant">
              {[...text.trim()].length.toLocaleString()} / {limit.toLocaleString()}
            </p>
          </Stack>
        )}
        <FieldError message={error} />
        <DialogActions onCancel={close} size="md">
          <Button
            size="md"
            variant={warn ? 'filled-danger' : 'filled'}
            disabled={!valid || busy || !ready || (rows?.length ?? 0) >= 100}
            onClick={() => void save()}
          >
            {warn ? 'Send warning' : 'Add note'}
          </Button>
        </DialogActions>
        {rows && (
          <Stack gap="sm">
            <h3 className="text-sm font-medium">{rows.length} of 100 notes</h3>
            {rows.map(row => (
              <Surface key={row.id} pad="md" gap="sm" text="sm" tone="low">
                <p className="whitespace-pre-wrap break-words">{row.note}</p>
                <Row gap="sm" justify="between" wrap>
                  <span className="text-xs text-on-surface-variant">
                    {row.author ? <Name of={handleName(row.author)} /> : 'Staff'} ·{' '}
                    {new Date(row.created_at * 1000).toLocaleString()}
                  </span>
                  {deleting === row.id ? (
                    <Row gap="sm">
                      <Button disabled={busy} onClick={() => setDeleting(null)}>
                        Keep
                      </Button>
                      <Button
                        variant="filled-danger"
                        disabled={busy}
                        onClick={() => void save(row.id)}
                      >
                        Delete note
                      </Button>
                    </Row>
                  ) : (
                    <Button variant="danger" disabled={busy} onClick={() => setDeleting(row.id)}>
                      Delete
                    </Button>
                  )}
                </Row>
              </Surface>
            ))}
          </Stack>
        )}
      </Stack>
    </Dialog>
  )
}
