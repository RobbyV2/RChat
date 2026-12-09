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
import { ready as cryptoReady } from '../../lib/crypto/load'
import { Cancelled, whileSlow } from '../../lib/p2p/transfer'
import { sharing } from '../../lib/platform'
import { time } from '../../lib/platform/time'
import { Button, CheckRow, TextField } from '../controls'
import { useAction } from '../loaded'
import { Row, Stack } from '../layout'
import { PassphrasePair, SlowNote, passPairProblem, type PassPair } from '../passphrase_fields'
import { Chips, Dialog, DialogActions, DialogDone, FieldError } from '../ui'

// Saving this device's encryption keys to a file under a passphrase, opening such a file again,
// and forgetting old keys.

// A derivation the person stopped is not an error to show.
const STOPPED = { ignore: (e: unknown) => e instanceof Cancelled }

// The key derivation runs while the dialog is open; `stop` cancels it.
const useKdf = () => {
  const ctl = useRef<AbortController | null>(null)
  const [late, setLate] = useState(false)
  useEffect(() => {
    void cryptoReady().catch(() => {})
    return () => ctl.current?.abort()
  }, [])
  const run = async <T,>(work: (w: { signal: AbortSignal }) => Promise<T>) => {
    const c = new AbortController()
    ctl.current = c
    return whileSlow(work({ signal: c.signal }), setLate)
  }
  return { run, stop: () => ctl.current?.abort(), slow: late ? <SlowNote /> : null }
}

export function ExportKeys({ onClose }: { onClose: () => void }) {
  const exportKeys = useStore(s => s.e2eeExportKeys)
  const holdsKey = useStore(s => s.e2ee.holdsKey)
  const username = useStore(s => s.me?.username ?? '')
  const limits = useStore(s => s.e2eeKeysLimits)()
  const [pass, setPass] = useState<PassPair>({ pass: '', again: '' })
  const [withKey, setWithKey] = useState(false)
  const { busy, error, run } = useAction()
  const [saved, setSaved] = useState(false)
  const kdf = useKdf()
  const save = () =>
    run(async () => {
      const blob = await kdf.run(w => exportKeys(pass.pass, withKey && holdsKey, w))
      if (!sharing().saveBlob(keysFileName(username, time().now()), blob))
        throw new Error('This device can’t save files')
      setSaved(true)
      setPass({ pass: '', again: '' })
    }, STOPPED)
  return (
    <Dialog title="Export encryption keys" onClose={onClose} layer="confirm">
      <Stack gap="lg" data-e2ee-export-keys>
        {saved ? (
          <DialogDone onClose={onClose}>
            Keys file saved. Keep it and its passphrase somewhere safe.
          </DialogDone>
        ) : (
          <>
            <p className="text-sm text-on-surface">
              The file holds the keys this device keeps to read your encrypted messages. Anyone with
              the file and its passphrase can read them.
            </p>
            <PassphrasePair value={pass} onChange={setPass} limits={limits} />
            {holdsKey && (
              <CheckRow checked={withKey} onChange={setWithKey} label="Include my account key" />
            )}
            {kdf.slow}
            <FieldError message={error} />
            <DialogActions onCancel={onClose} onStop={kdf.stop} busy={busy}>
              <Button
                variant="filled"
                onClick={() => void save()}
                disabled={busy || passPairProblem(pass, limits) !== null}
                busy={busy}
              >
                Export
              </Button>
            </DialogActions>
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
  const { busy, error, run, fail } = useAction()
  const [done, setDone] = useState<string | null>(null)
  const kdf = useKdf()
  const pick = async () => {
    fail(null)
    const text = await sharing().openFile(KEYS_ACCEPT, KEYS_FILE_MAX, () =>
      fail('This file is too large')
    )
    if (text !== null) setFile(text)
  }
  const open = () =>
    file !== null &&
    run(async () => {
      const out = await kdf.run(w => importKeys(file, pass, w))
      setDone(importedText(out))
      setPass('')
    }, STOPPED)
  return (
    <Dialog title="Import encryption keys" onClose={onClose} layer="confirm">
      <Stack gap="lg" data-e2ee-import-keys>
        {done ? (
          <DialogDone onClose={onClose}>{done}</DialogDone>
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
            <TextField
              label="Passphrase"
              labelShown={false}
              type="password"
              autoComplete="current-password"
              value={pass}
              onChange={e => setPass(e.target.value)}
              placeholder="Passphrase"
            />
            {kdf.slow}
            <FieldError message={error} />
            <DialogActions onCancel={onClose} onStop={kdf.stop} busy={busy}>
              <Button
                variant="filled"
                onClick={() => void open()}
                disabled={busy || file === null || !pass}
                busy={busy}
              >
                Import
              </Button>
            </DialogActions>
          </>
        )}
      </Stack>
    </Dialog>
  )
}

export function ForgetKeys({ onClose }: { onClose: () => void }) {
  const forget = useStore(s => s.e2eeForgetKeys)
  const [age, setAge] = useState<number>(FORGET_AGES[3].secs)
  const { busy, error, run } = useAction()
  const [done, setDone] = useState<string | null>(null)
  const forgetNow = () => run(async () => setDone(forgotText(await forget(age))))
  return (
    <Dialog title="Forget old keys" onClose={onClose} layer="confirm">
      <Stack gap="lg" data-e2ee-forget-keys>
        {done ? (
          <DialogDone onClose={onClose}>{done}</DialogDone>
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
            <DialogActions onCancel={onClose} busy={busy}>
              <Button variant="filled-danger" onClick={() => void forgetNow()} disabled={busy}>
                Forget keys
              </Button>
            </DialogActions>
          </>
        )}
      </Stack>
    </Dialog>
  )
}
