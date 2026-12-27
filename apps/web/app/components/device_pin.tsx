'use client'

import { useEffect, useRef, useState } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { devicePin, pinFile } from '../lib/device_pins'
import { ownerOf } from '../lib/offline/owner'
import { sharing } from '../lib/platform'
import { downloadName } from '../lib/sniff'
import type { Message } from '../lib/types'
import { LinkButton } from './controls'

// Expanding this control inspects local storage only. Keeping, opening and
// revoking the copy are separate, explicit operations on the user's session.
export function DevicePin({ message }: { message: Message }) {
  const account = useAccount()
  const user = useStore(s =>
    s.token && !s.authExpired && !s.guest && !s.streamer ? s.me?.username : undefined
  )
  const enabled = useStore(s => s.settings.asset_uploads && s.settings.bulk)
  const signal = account.lifetime.sessionMark()
  const pending = useRef(false)
  const [busy, setBusy] = useState(false)
  const [expanded, setExpanded] = useState(false)
  const [until, setUntil] = useState<number | null>(null)
  const [problem, setProblem] = useState('')
  const mounted = useRef(false)
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [account, signal])
  useEffect(() => {
    if (until === null) return
    return account.time.after(Math.max(0, until - account.time.now()), () => setUntil(null))
  }, [account, until])
  const file = user && pinFile(message, user, account.time.now())
  if (!file || !message.media || !ownerOf(account)) return null
  const filename = message.media.filename
  const run = async (action: 'inspect' | 'save' | 'open' | 'remove') => {
    if (pending.current) return
    const here = () =>
      mounted.current &&
      !signal.aborted &&
      account.lifetime.sessionMark() === signal &&
      account.mode === 'shown'
    pending.current = true
    setBusy(true)
    setProblem('')
    setExpanded(true)
    try {
      const copy = devicePin(account, file)
      switch (action) {
        case 'inspect': {
          const deadline = await copy.deadline()
          if (here()) setUntil(deadline)
          break
        }
        case 'save': {
          const deadline = await copy.save(true)
          if (here()) setUntil(deadline)
          break
        }
        case 'open': {
          const data = await copy.open()
          if (here() && !sharing(account).saveBlob(downloadName(filename), data))
            throw new Error('Could not save the file.')
          break
        }
        case 'remove':
          await copy.remove()
          if (here()) setUntil(null)
          break
      }
    } catch (e) {
      if (here()) {
        setProblem(e instanceof Error ? e.message : 'The device copy is unavailable.')
        setExpanded(false)
      }
    } finally {
      pending.current = false
      if (mounted.current) setBusy(false)
    }
  }
  return (
    <div className="msg-part max-w-sm text-xs text-on-surface-variant">
      <LinkButton
        disabled={busy}
        aria-expanded={expanded}
        onClick={() => (expanded ? setExpanded(false) : void run('inspect'))}
      >
        {busy ? 'Working...' : expanded ? 'Close device copy' : 'Device copy'}
      </LinkButton>
      {problem && <p role="alert">{problem}</p>}
      {expanded &&
        !busy &&
        (!enabled ? (
          <>
            <p>Device copies are turned off.</p>
            {until !== null && (
              <LinkButton onClick={() => void run('remove')}>Remove device copy</LinkButton>
            )}
          </>
        ) : until === null ? (
          <>
            <p>
              Keep an encrypted copy here for up to 12 hours. The original stays on this site.
              Opening the copy sends it back to this site to check access. Signing out or losing the
              original ends access.
            </p>
            <LinkButton onClick={() => void run('save')}>Keep on this device</LinkButton>
          </>
        ) : (
          <>
            <p>
              Encrypted here until {new Date(until).toLocaleString()} at the latest. Download sends
              the copy to this site for verification and saves a separate, unencrypted file.
            </p>
            <LinkButton onClick={() => void run('open')}>Download from copy</LinkButton>
            {' / '}
            <LinkButton onClick={() => void run('remove')}>Remove device copy</LinkButton>
          </>
        ))}
    </div>
  )
}
