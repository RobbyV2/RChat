'use client'

import { useState } from 'react'
import { readAnchor } from '../lib/address_card'
import { Button, TextField } from './controls'
import { Covered } from './covered'
import { SettingNotes } from './settings_fields'
import { FieldError } from './ui'

export function AddressCardCheck() {
  const [cid, setCid] = useState('')
  const [file, setFile] = useState<File | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [card, setCard] = useState<Awaited<ReturnType<typeof readAnchor>> | null>(null)
  const clear = () => {
    setCard(null)
    setError(null)
  }
  const verify = async () => {
    if (!file || busy) return
    setBusy(true)
    clear()
    try {
      setCard(await readAnchor(cid, file))
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Could not read the address card.')
    } finally {
      setBusy(false)
    }
  }
  return (
    <SettingNotes>
      <p className="text-sm text-on-surface-variant">
        Compare a signed anchor file with the CID from a name record you verified separately. The
        file stays on this device. Checking it does not connect to the site or change your account.
      </p>
      <TextField
        label="Expected anchor CID"
        value={cid}
        disabled={busy}
        spellCheck={false}
        autoComplete="off"
        maxLength={128}
        onChange={e => {
          clear()
          setCid(e.target.value)
        }}
      />
      <TextField
        label="Signed anchor file"
        type="file"
        disabled={busy}
        onChange={e => {
          clear()
          setFile(e.target.files?.[0] ?? null)
        }}
      />
      <Button
        place="self-start"
        busy={busy}
        disabled={!file || !cid.trim()}
        onClick={() => void verify()}
      >
        Check anchor
      </Button>
      <FieldError message={error} />
      {card && (
        <div role="status" className="text-sm wrap-anywhere">
          <p>The signature is valid and the CID matches.</p>
          <p>
            Primary address · <Covered what="address">{card.primary}</Covered>
          </p>
          <p>
            Instance · <Covered what="value">{card.instance}</Covered>
          </p>
          <p>
            Signing key · <Covered what="value">{card.signer}</Covered>
          </p>
          <p>
            Web client CID · <Covered what="value">{card.client}</Covered>
          </p>
          <p>
            Sequence {card.sequence} · {card.release}
          </p>
          {card.selfBuilt && <p>This build has no verified official release manifest.</p>}
        </div>
      )}
    </SettingNotes>
  )
}
