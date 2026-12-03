'use client'
import { useEffect, useMemo, useState } from 'react'
import { MoreHorizontal } from 'lucide-react'
import type { Device, UserRef } from '../../lib/api/gen'
import { openActionMenu } from '../../lib/actions/menu'
import { useAccount, useStore } from '../../lib/client/react'
import { unb64u } from '../../lib/e2ee/bytes'
import { MISMATCH_TEXT, checkVerifyQr, safetyNumber, verifyQr } from '../../lib/e2ee/safety'
import { stateOf } from '../../lib/e2ee/trust'
import { personName } from '../../lib/names'
import { asAccount } from '../../lib/people'
import type { PeerView, VerifyTab, VerifyView } from '../../lib/slices/e2ee'
import { accountMark, markText } from '../../lib/trust_marks'
import { Button, IconButton } from '../controls'
import { DeviceRows } from '../device_list'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { TrustShield } from '../trust_mark'
import { Dialog, Masked } from '../ui'
import { EmojiPanel, VerifyPanels, type VerifyMode, type VerifyResult } from '../verify_dialog'
import { markOf, metaOf } from './e2ee_settings'

const MODES: readonly VerifyMode[] = ['number', 'show', 'scan', 'emoji']

function EmojiCheck({ user, view }: { user: UserRef; view: VerifyView | null }) {
  const start = useStore(s => s.e2eeVerifyStart)
  const accept = useStore(s => s.e2eeVerifyAccept)
  const confirm = useStore(s => s.e2eeVerifyConfirm)
  const cancel = useStore(s => s.e2eeVerifyCancel)
  const dismiss = useStore(s => s.e2eeVerifyDismiss)
  return (
    <EmojiPanel
      name={<Name of={personName(asAccount(user, 'dm'))} />}
      view={view && view.peer === user.username ? view : null}
      onStart={() => start(user.username)}
      onAccept={accept}
      onConfirm={confirm}
      onCancel={cancel}
      onRetry={dismiss}
    />
  )
}

// Verifying another account's encryption key, and the devices it lists.
export function VerifyPerson({
  user,
  tab,
  onClose,
}: {
  user: UserRef
  tab?: VerifyTab
  onClose: () => void
}) {
  const acct = useAccount()
  const loadPeer = useStore(s => s.e2eePeer)
  const markVerified = useStore(s => s.e2eeMarkVerified)
  const me = useStore(s => s.me?.username ?? null)
  const ownAek = useStore(s => s.e2ee.ownAek)
  const active = useStore(s => s.e2ee.device?.state === 'active')
  const record = useStore(s => s.e2ee.trust[user.username])
  const view = useStore(s => s.e2ee.verify)
  const streamer = useStore(s => s.streamer)
  const [peer, setPeer] = useState<PeerView | null | 'loading'>('loading')
  const [mode, setMode] = useState<VerifyMode>(tab ?? 'number')
  const [result, setResult] = useState<VerifyResult | null>(null)
  useEffect(() => {
    let live = true
    loadPeer(user.username)
      .then(p => live && setPeer(p))
      .catch(() => live && setPeer(null))
    return () => {
      live = false
    }
  }, [loadPeer, user.username])
  const parties = useMemo(() => {
    const mine = ownAek ? unb64u(ownAek) : null
    const theirs = peer && peer !== 'loading' ? unb64u(peer.aek) : null
    return me && mine && theirs
      ? { me: { username: me, aek: mine }, them: { username: user.username, aek: theirs } }
      : null
  }, [me, ownAek, peer, user.username])
  const groups = useMemo(() => (parties ? safetyNumber(parties.me, parties.them) : []), [parties])
  const name = <Name of={personName(asAccount(user, 'dm'))} />
  const state = peer && peer !== 'loading' ? stateOf(record, peer.aek) : null
  const mark = accountMark(state)

  const scanned = (text: string) => {
    if (!parties || !peer || peer === 'loading') return
    const r = checkVerifyQr(text, parties.me, parties.them)
    if (r === 'match') {
      void markVerified(user.username, peer.aek)
      setResult({ ok: true, text: 'Verified. Now let them scan yours.' })
    } else
      setResult({ ok: false, text: r === null ? "That isn't a verification code" : MISMATCH_TEXT })
  }

  const menu = (d: Device) => (x: number, y: number) =>
    openActionMenu(
      x,
      y,
      {
        kind: 'e2ee_peer_device',
        username: user.username,
        id: d.id,
        label: d.label,
        blocked: record?.blocked_devices.includes(d.id) ?? false,
      },
      {},
      acct
    )

  return (
    <Dialog title="Verify" onClose={onClose} full layer="confirm">
      <Stack gap="lg" data-e2ee-verify>
        <Row gap="sm">
          {mark && <TrustShield kind={mark} size={20} />}
          <Name of={personName(asAccount(user, 'dm'))} look="min-w-0 truncate font-medium" />
          <span className="text-sm text-on-surface-variant">{markText(mark ?? 'unverified')}</span>
        </Row>
        {state === 'changed' && (
          <Surface role="alert" pad="md" tone="error" radius="lg">
            <p className="text-sm">
              {name}&apos;s encryption key changed. Verify again before sending sensitive messages.
            </p>
          </Surface>
        )}
        {peer === 'loading' ? (
          <p className="text-sm text-on-surface-variant">Loading</p>
        ) : !peer ? (
          <p className="text-sm text-on-surface-variant">{name} hasn&apos;t set up encryption.</p>
        ) : !active || !parties ? (
          <p className="text-sm text-on-surface-variant">
            Set up encryption on this device to verify people.
          </p>
        ) : (
          <>
            <VerifyPanels
              modes={MODES}
              mode={mode}
              onMode={m => {
                setMode(m)
                setResult(null)
              }}
              groups={groups}
              numberNote={
                <>
                  Compare these numbers with {name}, in person or on a call. If they match, nobody
                  is in between.
                </>
              }
              showNote={<>Let {name} scan this to verify you.</>}
              code={verifyQr(parties.me, parties.them)}
              pastePlaceholder="Or paste their code (rchat-verify:…)"
              onScan={scanned}
              emoji={<EmojiCheck user={user} view={view} />}
              hidden={streamer}
              result={result}
            />
            <Stack gap="sm">
              <h3 className="text-sm font-medium">Their devices</h3>
              <DeviceRows
                rows={peer.devices
                  .filter(d => d.kind === 'device' && d.state !== 'revoked')
                  .map(d => {
                    const blocked = record?.blocked_devices.includes(d.id) ?? false
                    return {
                      key: d.id,
                      label: <Masked text={d.label ?? 'Unnamed device'} />,
                      mine: false,
                      meta: metaOf(d),
                      ...(blocked ? { mark: 'Blocked' } : markOf(d) ? { mark: markOf(d) } : {}),
                      data: { 'data-e2ee-peer-device': blocked ? 'blocked' : d.state },
                      menu: menu(d),
                      action: (
                        <IconButton
                          icon={MoreHorizontal}
                          label="Device actions"
                          onClick={e => {
                            const r = e.currentTarget.getBoundingClientRect()
                            menu(d)(r.left, r.bottom)
                          }}
                        />
                      ),
                    }
                  })}
              />
            </Stack>
          </>
        )}
        <Row gap="sm" justify="end" wrap>
          <Button onClick={onClose}>Close</Button>
          {peer &&
            peer !== 'loading' &&
            active &&
            parties &&
            state !== 'verified' &&
            mode === 'number' && (
              <Button
                variant="filled"
                size="md"
                onClick={() => {
                  void markVerified(user.username, peer.aek)
                  setResult({ ok: true, text: 'Verified' })
                }}
              >
                Mark as verified
              </Button>
            )}
        </Row>
      </Stack>
    </Dialog>
  )
}
