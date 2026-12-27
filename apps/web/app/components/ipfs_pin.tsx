'use client'

import { useEffect, useRef, useState } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { pinFile } from '../lib/device_pins'
import { ipfsPins, type PinView } from '../lib/ipfs_pins'
import { ownerOf } from '../lib/offline/owner'
import { sharing } from '../lib/platform'
import { downloadName } from '../lib/sniff'
import type { Message } from '../lib/types'
import { CheckRow, LinkButton } from './controls'

type Action = 'inspect' | 'publish' | 'download' | 'remove' | 'stage'

// Checking availability contacts the site only. Each publication needs a
// fresh acknowledgment and a separate, deliberate press for this attachment.
export function IpfsPin({ message }: { message: Message }) {
  const account = useAccount()
  const user = useStore(s =>
    s.token && !s.authExpired && !s.guest && !s.streamer ? s.me?.username : undefined
  )
  const enabled = useStore(s => s.settings.asset_uploads && s.settings.bulk)
  const channel = message.channel_id
  const staff = useStore(s => channel !== null && s.staffOpen.includes(channel))
  const signal = account.lifetime.sessionMark()
  const pending = useRef(false)
  const mounted = useRef(false)
  const [busy, setBusy] = useState(false)
  const [view, setView] = useState<{
    signal: AbortSignal
    copy: PinView | boolean
    staging?: boolean
  } | null>(null)
  const [accepted, setAccepted] = useState(false)
  const [approvedCid, approve] = useState('')
  const [piece, setPiece] = useState('')
  const [problem, setProblem] = useState('')
  const copy = view?.signal === signal ? view.copy : null
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [account, signal])
  useEffect(() => {
    if (!copy || copy === true) return
    const delay = Math.max(0, copy.expires_at * 1000 - account.time.now())
    return account.time.after(delay, () => setView(null))
  }, [account, copy])
  const file = user && pinFile(message, user, account.time.now())
  if (!channel || staff || message.dm_id != null || !file || !message.media || !ownerOf(account))
    return null
  const filename = message.media.filename
  async function run(action: Action) {
    if (pending.current || !file || !channel) return
    if (action === 'publish' && (!enabled || copy !== true || !accepted)) return
    if (
      action === 'stage' &&
      (!enabled || !view?.staging || !copy || copy === true || approvedCid !== copy.cid)
    )
      return
    const here = () =>
      mounted.current &&
      !signal.aborted &&
      account.lifetime.sessionMark() === signal &&
      account.mode === 'shown'
    pending.current = true
    setBusy(true)
    setAccepted(false)
    approve('')
    setPiece('')
    setProblem('')
    try {
      const pins = ipfsPins(account, file, channel)
      switch (action) {
        case 'inspect':
        case 'publish': {
          const result =
            action === 'inspect' ? await pins.inspect() : await pins.publish(true, accepted)
          if (!here()) break
          setView({ signal, copy: result })
          if (enabled && typeof result === 'object') {
            // An unavailable offer must never prevent a download or an unpin.
            void pins
              .canStage()
              .then(allowed => {
                if (here() && allowed)
                  setView(v => (v?.copy === result ? { ...v, staging: true } : v))
              })
              .catch(() => {})
          }
          break
        }
        case 'stage': {
          const result = await pins.stage(approvedCid, true, true)
          if (here()) setPiece(result.piece_cid)
          break
        }
        case 'download': {
          const data = await pins.download()
          if (here() && !sharing(account).saveBlob(downloadName(filename), data))
            throw new Error('Could not save the file.')
          break
        }
        case 'remove':
          await pins.remove()
          if (here()) setView(null)
          break
      }
    } catch {
      if (here()) {
        if (action !== 'stage') setView(null)
        setProblem(
          action === 'stage'
            ? 'Could not verify the temporary piece. The local provider may already have the encrypted copy.'
            : action === 'publish'
              ? 'Could not confirm the pin. Encrypted bytes may already have reached IPFS.'
              : action === 'remove'
                ? 'Could not confirm removal. Reopen the IPFS copy to try again.'
                : 'This IPFS copy is unavailable. Check your access and try again.'
        )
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
        aria-expanded={copy !== null}
        onClick={() => {
          if (copy === null) void run('inspect')
          else {
            setView(null)
            setAccepted(false)
            approve('')
            setPiece('')
            setProblem('')
          }
        }}
      >
        {busy ? 'Working...' : copy !== null ? 'Close IPFS copy' : 'IPFS copy'}
      </LinkButton>
      {problem && <p role="alert">{problem}</p>}
      {!busy &&
        copy !== null &&
        (typeof copy === 'object' ? (
          <>
            <p>
              This site pins the encrypted file until{' '}
              {new Date(copy.expires_at * 1000).toLocaleString()} at the latest. Other nodes can
              keep it after unpinning. Downloading saves an unencrypted file.
            </p>
            <p className="break-all">
              Public ciphertext CID <code>{copy.cid}</code>
            </p>
            {enabled && (
              <>
                <LinkButton onClick={() => void run('download')}>Download IPFS copy</LinkButton>
                {' / '}
              </>
            )}
            <LinkButton onClick={() => void run('remove')}>Unpin from this site</LinkButton>
            {enabled && view?.staging && (
              <div>
                <p>
                  Check a temporary Filecoin copy on this site’s local calibration provider. Anyone
                  with the PieceCID may fetch the encrypted block. No payment or storage deal is
                  made. The provider can discard it or keep it after you unpin.
                </p>
                <CheckRow
                  label="I understand that the provider may keep this encrypted copy."
                  checked={approvedCid === copy.cid}
                  onChange={on => approve(on ? copy.cid : '')}
                />
                <LinkButton disabled={approvedCid !== copy.cid} onClick={() => void run('stage')}>
                  Stage and verify this copy
                </LinkButton>
                {piece && (
                  <p role="status" className="break-all">
                    Temporary copy verified · PieceCID <code>{piece}</code>
                  </p>
                )}
              </div>
            )}
          </>
        ) : !copy || !enabled ? (
          <p>IPFS copies are off for this attachment.</p>
        ) : (
          <>
            <p>
              This site will encrypt and pad this attachment, then pin the copy on public IPFS.
              Other nodes can see the public content ID, padded size, timing and the site's node
              address. The original stays here.
            </p>
            <p>
              Opening this copy requires this site, the same session and a private receipt kept on
              this device. Access ends when you sign out, lose access to the original or reach 12
              hours, whichever comes first.
            </p>
            <CheckRow
              checked={accepted}
              onChange={setAccepted}
              label="I understand other nodes may keep encrypted copies forever, even after I unpin."
            />
            <LinkButton disabled={!accepted} onClick={() => void run('publish')}>
              Pin encrypted copy on public IPFS
            </LinkButton>
          </>
        ))}
    </div>
  )
}
