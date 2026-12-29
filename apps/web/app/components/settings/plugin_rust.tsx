'use client'

import { useEffect, useRef, useState } from 'react'
import { inShell, pausesHidden } from '../../lib/platform'
import { probeRustBuilder } from '../../lib/plugins/build/builder'
import { MAX_RUST_SOURCE } from '../../lib/plugins/build/planner'
import { prepareRustPlugin, type RustProject } from '../../lib/plugins/build/rust'
import {
  hasRustToolchain,
  installedRustBytes,
  installRustToolchain,
  loadRustToolchain,
  restoreRustToolchain,
  uninstallRustToolchain,
  type RustToolchain,
} from '../../lib/plugins/build/toolchain'
import { validSha256 } from '../../lib/sha256'
import { Button, Select, TextArea, TextField } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { SettingSwitch } from '../settings_fields'

interface Details {
  id: string
  name: string
  version: string
  license: string
}
interface RustProps {
  details: Details
  download: (bytes: Uint8Array, id: string, version: string) => void
}

export function RustSourceBuilder(props: RustProps) {
  const [enabled, setEnabled] = useState(false)
  const [reason, setReason] = useState('')
  useEffect(() => {
    if (inShell() || pausesHidden()) setReason('Rust builds need a desktop web browser.')
    else if (
      !window.isSecureContext ||
      !navigator.storage?.getDirectory ||
      !navigator.locks ||
      typeof WebAssembly === 'undefined' ||
      !window.crypto?.subtle ||
      typeof Worker === 'undefined' ||
      typeof BroadcastChannel === 'undefined' ||
      typeof DecompressionStream === 'undefined'
    )
      setReason('This browser cannot run the isolated Rust compiler.')
  }, [])
  if (reason)
    return (
      <Inset as="p" pad="md" inset="sides" text="sm" ink="muted">
        {reason}
      </Inset>
    )
  return (
    <Stack gap="sm">
      <SettingSwitch
        label={hasRustToolchain ? 'Build a Rust plugin' : 'Developer mode for Rust builds'}
        value={enabled}
        onChange={setEnabled}
        hint={
          hasRustToolchain
            ? 'Install a local Rust toolchain and review the source first.'
            : 'This release has no approved Rust toolchain. Developers can explicitly choose an unverified local toolchain.'
        }
      />
      {enabled && <LocalRustBuilder {...props} />}
    </Stack>
  )
}

function LocalRustBuilder({ details, download }: RustProps) {
  const [pin, setPin] = useState('')
  const [files, setFiles] = useState<File[]>([])
  const [stored, setStored] = useState<number | null>(null)
  const [toolchain, setToolchain] = useState<RustToolchain>()
  const [project, setProject] = useState<RustProject>()
  const [path, setPath] = useState('')
  const [result, setResult] = useState<{ bytes: Uint8Array; name: string; version: string }>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const running = useRef<AbortController | null>(null)
  useEffect(() => {
    void installedRustBytes().then(setStored)
    return () => running.current?.abort()
  }, [])
  const run = async (job: (signal: AbortSignal) => Promise<void>) => {
    if (running.current) return
    const controller = new AbortController()
    running.current = controller
    setBusy(true)
    setStatus('')
    setError('')
    setResult(undefined)
    try {
      await job(controller.signal)
    } catch (cause) {
      setStatus('')
      setError(
        controller.signal.aborted
          ? 'Cancelled.'
          : cause instanceof Error
            ? cause.message
            : 'Rust build failed.'
      )
    } finally {
      running.current = null
      setBusy(false)
      setStored(await installedRustBytes())
    }
  }
  const load = () =>
    run(async signal => {
      setStatus('Checking whether the browser can isolate the compiler…')
      await probeRustBuilder(signal)
      setStatus('Checking the toolchain…')
      const developerPin = hasRustToolchain ? undefined : pin
      const selected = stored
        ? await restoreRustToolchain(developerPin, signal)
        : await loadRustToolchain(files, developerPin, signal, setStatus)
      if (!stored) {
        setStatus('Saving verified files to browser storage…')
        await installRustToolchain(selected, signal)
      }
      signal.throwIfAborted()
      setToolchain(selected)
      setFiles([])
      setStatus('')
    })
  const remove = () =>
    run(async () => {
      await uninstallRustToolchain()
      setToolchain(undefined)
      setProject(undefined)
      setFiles([])
      setPin('')
      setStatus('Rust toolchain removed.')
    })
  const review = (file: File) =>
    run(async signal => {
      setProject(undefined)
      if (
        !toolchain ||
        file.size > MAX_RUST_SOURCE ||
        (file.name.endsWith('.rs') && file.size > 8 * 1024 * 1024)
      )
        throw new Error('Choose a Rust file up to 8 MiB or a source archive up to 64 MiB.')
      const bytes = new Uint8Array(await file.arrayBuffer())
      const source = file.name.endsWith('.rs')
        ? new TextDecoder('utf-8', { fatal: true }).decode(bytes)
        : bytes
      const prepared = await prepareRustPlugin(source, toolchain)
      signal.throwIfAborted()
      setProject(prepared)
      setPath(prepared.files.includes('src/lib.rs') ? 'src/lib.rs' : prepared.files[0])
    })
  const build = () =>
    run(async signal => {
      if (!project) return
      setStatus('Opening the isolated Rust builder…')
      const built = await project.build(details, signal, setStatus)
      setResult({ bytes: built.package, name: details.id, version: details.version })
      setStatus('Built locally. The package is unsigned and has no verified release comparison.')
    })
  return (
    <Inset pad="md" inset="sides" gap="sm">
      {!toolchain && (
        <>
          <p className="text-sm text-on-surface-variant">
            Use a toolchain you trust. Check its manifest hash independently. The compiler runs in
            an isolated tab and may use over 1 GB of memory. Source files stay on this device.
          </p>
          {!stored && (
            <TextField
              label="Toolchain files (manifest.json, rustc.wasm.gz and sysroot.tar.gz)"
              type="file"
              multiple
              disabled={busy}
              onChange={event => setFiles(Array.from(event.target.files ?? []))}
            />
          )}
          {!hasRustToolchain && (
            <TextField
              label="Expected manifest SHA-256"
              value={pin}
              disabled={busy}
              maxLength={64}
              onChange={event => setPin(event.target.value.trim().toLowerCase())}
            />
          )}
          <Button
            disabled={
              busy || (!stored && files.length !== 3) || (!hasRustToolchain && !validSha256(pin))
            }
            onClick={load}
          >
            {stored ? 'Verify and load toolchain' : 'Verify and install toolchain'}
          </Button>
        </>
      )}
      {!!stored && (
        <Row gap="sm" align="center" wrap>
          <span className="min-w-0 grow basis-40 text-sm wrap-anywhere">
            {toolchain?.developer ? 'Unverified developer toolchain' : 'Installed Rust toolchain'}{' '}
            {toolchain?.id} · {Math.ceil(stored / 1048576)} MiB
          </span>
          <Button variant="tonal" disabled={busy} onClick={remove}>
            Remove toolchain
          </Button>
        </Row>
      )}
      {toolchain && (
        <TextField
          label="Rust source (.rs or a ZIP with rchat-build.json)"
          type="file"
          accept=".rs,.zip"
          disabled={busy}
          onChange={event => {
            const file = event.target.files?.[0]
            event.target.value = ''
            if (file) void review(file)
          }}
        />
      )}
      {project && (
        <>
          <p className="text-xs wrap-anywhere text-on-surface-variant">
            {project.crates.length} {project.crates.length === 1 ? 'crate' : 'crates'} · Source
            SHA-256 {project.sourceHash}
          </p>
          {project.frozen && <p>Build script outputs were frozen by the author.</p>}
          <Select
            label="Review source file"
            value={path}
            onChange={event => setPath(event.target.value)}
          >
            {project.files.map(file => (
              <option key={file} value={file}>
                {file}
              </option>
            ))}
          </Select>
          <TextArea
            label="Rust source preview"
            value={project.read(path)}
            readOnly
            code
            resize="y"
            rows={10}
          />
          <Button variant="filled" disabled={busy} onClick={build}>
            Build Rust plugin
          </Button>
        </>
      )}
      {busy && (
        <Button variant="tonal" onClick={() => running.current?.abort()}>
          Cancel
        </Button>
      )}
      {status && (
        <p role="status" className="text-sm">
          {status}
        </p>
      )}
      {error && (
        <p role="alert" className="whitespace-pre-wrap wrap-anywhere text-sm text-error">
          {error}
        </p>
      )}
      {result && (
        <Button
          variant="filled"
          onClick={() => download(result.bytes, result.name, result.version)}
        >
          Export {result.name} {result.version}
        </Button>
      )}
    </Inset>
  )
}
