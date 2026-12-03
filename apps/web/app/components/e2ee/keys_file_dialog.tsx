'use client'
import { useEffect, useRef, useState } from 'react'
import { useStore } from '../../lib/client/react'
import {
  FORGET_AGES,
  KEYS_ACCEPT,
  KEYS_FILE_MAX,
  forgotText,
  importedText,
  keysFileName,
} from '../../lib/e2ee/keys_file'
import { Cancelled, fastKdf, percent, whileSlow } from '../../lib/p2p/transfer'
import { sharing } from '../../lib/platform'
import { time } from '../../lib/platform/time'
import { errorText } from '../../lib/slices/ctx'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { PassphrasePair, SlowNote, passPairProblem, type PassPair } from '../passphrase_fields'
import { Chips, Dialog, FieldError, fieldCls } from '../ui'

// Saving this device's encryption keys to a file under a passphrase, opening such a file again,
// and forgetting old keys.

// The key derivation runs while the dialog is open; `stop` cancels it.
const useKdf = () => {
  const ctl = useRef<AbortController | null>(null)
  const [part, setPart] = useState<number | null>(null)
  const [late, setLate] = useState(false)
  useEffect(() => {
    void fastKdf()
    return () => ctl.current?.abort()
  }, [])
  const run = async <T,>(
    work: (w: { progress: (p: number) => void; signal: AbortSignal }) => Promise<T>
  ) => {
    const c = new AbortController()
    ctl.current = c
    setPart(null)
    try {
      return await whileSlow(work({ progress: setPart, signal: c.signal }), setLate)
    } finally {
      setPart(null)
    }
  }
  const progress =
    part !== null ? (
      <p role="status" className="text-xs text-on-surface-variant tabular-nums">
        {percent(part)}
      </p>
    ) : null
  return { run, stop: () => ctl.current?.abort(), slow: late ? <SlowNote /> : null, progress }
}

export function ExportKeys({ onClose }: { onClose: () => void }) {
  const exportKeys = useStore(s => s.e2eeExportKeys)
  const holdsKey = useStore(s => s.e2ee.holdsKey)
  const username = useStore(s => s.me?.username ?? '')
  const limits = useStore(s => s.e2eeKeysLimits)()
  const [pass, setPass] = useState<PassPair>({ pass: '', again: '' })
  const [withKey, setWithKey] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)
  const kdf = useKdf()
  const save = async () => {
    setBusy(true)
    setError(null)
    try {
      const blob = await kdf.run(w => exportKeys(pass.pass, withKey && holdsKey, w))
      if (!sharing().saveBlob(keysFileName(username, time().now()), blob))
        throw new Error('This device can’t save files')
      setSaved(true)
      setPass({ pass: '', again: '' })
    } catch (e) {
      if (!(e instanceof Cancelled)) setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Export encryption keys" onClose={onClose} layer="confirm">
      <Stack gap="lg" data-e2ee-export-keys>
        {saved ? (
          <>
            <p role="status" className="text-sm text-on-surface">
              Keys file saved. Keep it and its passphrase somewhere safe.
            </p>
            <Row gap="sm" justify="end">
              <Button onClick={onClose}>Done</Button>
            </Row>
          </>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              The file holds the keys this device keeps to read your encrypted messages. Anyone with
              the file and its passphrase can read them.
            </p>
            <PassphrasePair value={pass} onChange={setPass} limits={limits} />
            {holdsKey && (
              <Row
                as="label"
                gap="md"
                text="sm"
                ink="strong"
                look="min-h-11 cursor-pointer"
                place="md:min-h-0"
              >
                <input
                  type="checkbox"
                  checked={withKey}
                  onChange={e => setWithKey(e.target.checked)}
                />
                Include my account key
              </Row>
            )}
            {kdf.progress}
            {kdf.slow}
            <FieldError message={error} />
            <Row gap="sm" justify="end">
              <Button onClick={busy ? kdf.stop : onClose}>Cancel</Button>
              <Button
                variant="filled"
                onClick={() => void save()}
                disabled={busy || passPairProblem(pass, limits) !== null}
                busy={busy}
              >
                Export
              </Button>
            </Row>
          </>
        )}
      </Stack>
    </Dialog>
  )
}

export function ImportKeys({ onClose }: { onClose: () => void }) {
  const importKeys = useStore(s => s.e2eeImportKeys)
  const [file, setFile] = useState<string | null>(null)
  const [pass, setPass] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  const kdf = useKdf()
  const pick = async () => {
    setError(null)
    const text = await sharing().openFile(KEYS_ACCEPT, KEYS_FILE_MAX, () =>
      setError('This file is too large')
    )
    if (text !== null) setFile(text)
  }
  const run = async () => {
    if (file === null) return
    setBusy(true)
    setError(null)
    try {
      const out = await kdf.run(w => importKeys(file, pass, w))
      setDone(importedText(out))
      setPass('')
    } catch (e) {
      if (!(e instanceof Cancelled)) setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Import encryption keys" onClose={onClose} layer="confirm">
      <Stack gap="lg" data-e2ee-import-keys>
        {done ? (
          <>
            <p role="status" className="text-sm text-on-surface">
              {done}
            </p>
            <Row gap="sm" justify="end">
              <Button onClick={onClose}>Done</Button>
            </Row>
          </>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              Open a keys file you exported to read earlier encrypted messages on this device.
            </p>
            <Row gap="md" wrap>
              <Button onClick={() => void pick()} disabled={busy}>
                {file === null ? 'Choose file' : 'Choose another file'}
              </Button>
              {file !== null && (
                <span className="text-sm text-on-surface-variant">File chosen</span>
              )}
            </Row>
            <input
              type="password"
              autoComplete="current-password"
              value={pass}
              onChange={e => setPass(e.target.value)}
              placeholder="Passphrase"
              aria-label="Passphrase"
              className={fieldCls}
            />
            {kdf.progress}
            {kdf.slow}
            <FieldError message={error} />
            <Row gap="sm" justify="end">
              <Button onClick={busy ? kdf.stop : onClose}>Cancel</Button>
              <Button
                variant="filled"
                onClick={() => void run()}
                disabled={busy || file === null || !pass}
                busy={busy}
              >
                Import
              </Button>
            </Row>
          </>
        )}
      </Stack>
    </Dialog>
  )
}

export function ForgetKeys({ onClose }: { onClose: () => void }) {
  const forget = useStore(s => s.e2eeForgetKeys)
  const [age, setAge] = useState<number>(FORGET_AGES[3].secs)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  const run = async () => {
    setBusy(true)
    setError(null)
    try {
      setDone(forgotText(await forget(age)))
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title="Forget old keys" onClose={onClose} layer="confirm">
      <Stack gap="lg" data-e2ee-forget-keys>
        {done ? (
          <>
            <p role="status" className="text-sm text-on-surface">
              {done}
            </p>
            <Row gap="sm" justify="end">
              <Button onClick={onClose}>Done</Button>
            </Row>
          </>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              Encrypted messages older than this can’t be read on this device afterwards, unless you
              import a keys file or restore your key backup.
            </p>
            <Chips
              label="Forget keys older than"
              value={age}
              options={FORGET_AGES.map(a => ({ value: a.secs, label: a.label }))}
              onChange={setAge}
            />
            <FieldError message={error} />
            <Row gap="sm" justify="end">
              <Button onClick={onClose} disabled={busy}>
                Cancel
              </Button>
              <Button variant="filled-danger" onClick={() => void run()} disabled={busy}>
                Forget keys
              </Button>
            </Row>
          </>
        )}
      </Stack>
    </Dialog>
  )
}
