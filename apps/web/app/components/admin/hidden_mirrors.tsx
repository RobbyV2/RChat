'use client'

import { useState } from 'react'
import type { HiddenMirror } from '../../lib/api/gen'
import { useConn, useClock } from '../../lib/client/react'
import { mirrorInventory, verifyMirror } from '../../lib/admin/hidden_mirrors'
import { Button, CheckRow } from '../controls'
import { Covered } from '../covered'
import { Stack, Surface } from '../layout'
import { FieldError } from '../ui'
import { useOperatorAction } from './infrastructure'

export function MirrorConsent({
  mirror,
  disabled,
  approve,
}: {
  mirror: HiddenMirror
  disabled: boolean
  approve: () => void
}) {
  const [agreed, setAgreed] = useState(false)
  const clock = useClock()
  const until = mirror.verified_until
  return (
    <Surface gap="sm" radius="lg" pad="md">
      <h4 className="font-medium">{mirror.network === 'tor' ? 'Tor' : 'I2P'} mirror</h4>
      <Covered what="address" as="code" look="wrap-anywhere">
        {mirror.origin}
      </Covered>
      <p className="text-sm" role="status">
        {until && until * 1000 > clock.now()
          ? 'Last verified for use until ' + new Date(until * 1000).toLocaleString()
          : 'No current verification.'}
      </p>
      <p className="text-sm">
        {mirror.network === 'tor'
          ? 'Tor can be slow. The check waits up to 45 seconds for the service.'
          : 'I2P can take several minutes to start. The check waits up to 90 seconds.'}{' '}
        A new check withdraws the previous approval, even if the check fails.
      </p>
      <CheckRow
        label="I agree to publicly link this address to this site's HTTPS identity on the live signed card."
        checked={agreed}
        disabled={disabled}
        onChange={setAgreed}
      />
      <Button
        place="self-start"
        disabled={!agreed || disabled}
        onClick={() => {
          if (!agreed || disabled) return
          setAgreed(false)
          approve()
        }}
      >
        Verify and publish
      </Button>
    </Surface>
  )
}

export function HiddenMirrors({ enabled, refresh }: { enabled: boolean; refresh: () => void }) {
  const conn = useConn()
  const [mirrors, setMirrors] = useState<HiddenMirror[] | null>(null)
  const { busy, error, submit } = useOperatorAction()
  const local =
    typeof window !== 'undefined' &&
    window.location.protocol === 'https:' &&
    window.location.origin === conn.origin
  return (
    <Stack gap="sm">
      <h3 className="font-medium">Tor and I2P mirrors</h3>
      <p className="text-sm">
        Offer a read-only page for public channel text. Sign-in, attachments and calls stay off. Run
        the tunnel yourself and forward port 80 to this server on loopback, preserving Host. Use
        TOR_MIRROR with TOR_CLIENT_SOCKS or I2P_MIRROR with I2P_HTTP_PROXY.
      </p>
      <p className="text-sm">
        Verification asks only the configured hidden address for its signed card through its
        dedicated local proxy. Approval lasts up to 24 hours or until restart. Copies of an issued
        card may remain public. This does not hide your public server.
      </p>
      {!local || !enabled ? (
        <p className="text-sm">
          Use the primary HTTPS site with signed cards enabled on a single server.
        </p>
      ) : (
        <>
          <Button
            place="self-start"
            busy={busy}
            onClick={() => {
              setMirrors(null)
              submit(mirrorInventory(), setMirrors)
            }}
          >
            {mirrors ? 'Refresh mirror status' : 'Show configured mirrors'}
          </Button>
          {mirrors?.length === 0 && <p className="text-sm">No mirrors configured.</p>}
          {mirrors?.map(mirror => (
            <MirrorConsent
              key={mirror.origin}
              mirror={mirror}
              disabled={busy}
              approve={() => {
                setMirrors(null)
                submit(verifyMirror(mirror), verified => {
                  setMirrors(
                    mirrors.map(item => (item.origin === verified.origin ? verified : item))
                  )
                  refresh()
                })
              }}
            />
          ))}
        </>
      )}
      <FieldError message={error} />
    </Stack>
  )
}
