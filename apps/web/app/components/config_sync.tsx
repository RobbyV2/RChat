'use client'

import { useFx } from './fx/fx_layer'
import { ask, asked, sendTo } from '../lib/asks'
import { instanceName, accountLabel } from '../lib/names'
import { Name } from './name'
import { Loaded, useAccountRequest, useAccountSource } from './loaded'
import { RowsSkeleton } from './skeletons'
import { orMissing } from '../lib/api_errors'
import { routeOwnerFor } from '../lib/client/account_paths'
import { accountPath } from '../lib/view'
import { P2pProvider, useP2pApp, useP2p } from '../lib/client/p2p_react'
import type { P2pApp } from '../lib/p2p/app/runtime'

import {
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import { useRouter } from 'next/navigation'
import { useShallow } from 'zustand/react/shallow'
import { QrCode as QrIcon, Share2, Trash2 } from 'lucide-react'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
import { errorText, useStore } from '../lib/store'
import { accountPrompt } from '../lib/features'
import { sharing } from '../lib/platform'
import {
  dismissConfigFile,
  previewConfigFile,
  watchConfigFile,
} from '../lib/platform/desktop_files'
import { shellError } from '../lib/platform/desktop'
import { CommandLog } from '../lib/command_log/session'
import { SettingsSectionVisible } from './settings_section_visible'
import { untilText } from '../lib/notify'
import type { ConfigShare } from '../lib/api'
import {
  EXPIRY_CHOICES,
  FILE_EXT,
  FILE_LIMITS,
  FILE_MAX,
  LINK_MAX,
  SECTIONS,
  TEXT_MAX,
  splitFile,
  buildConfig,
  configUrl,
  configPath,
  decodeConfig,
  decodeLink,
  describeChanges,
  encodeConfig,
  hasStashedConfig,
  linkDoc,
  parseConfigLink,
  presentSections,
  sectionOf,
  type ConfigDoc,
  type ConfigSource,
  type SectionKey,
} from '../lib/config_transfer'
import { Button, Cover, IconButton, CheckRow, Select, TextField, TextArea } from './controls'
import { Grid, Row, RowText, Stack, Surface } from './layout'
import { DialogActions, FieldError, LinkPage, sectionCls } from './ui'
import { CopyButton, QrCode } from './share_code'
import { fmtSize } from '../lib/bytes'
import { type FilesPart } from '../lib/p2p/app'
import { Cancelled, filesHead, passProblem, whileSlow, type FilesKey } from '../lib/p2p/transfer'
import { IdentityEnrollment } from './p2p/identity_enrollment'
import { p2pTrustText } from '../lib/add_instance'
import { shellInfo } from '../lib/platform'
import { P2pExportOption, P2pImport, type PassState } from './p2p/p2p_transfer'
import { SlowNote } from './passphrase_fields'
import { useInstanceLabel } from './instance_badge'
import { time } from '../lib/platform/time'
import { exportPersonalNotes, noteBook } from '../lib/personal_notes'
import { ops } from '../lib/asks'
import { useAction } from './loaded'

// A secret stays covered until pressed, so it never shows by accident: in streamer mode always,
// and outside it too when `always`. Copy and share buttons next to it still work.
function StreamerCover({
  what,
  always = false,
  children,
}: {
  what: string
  always?: boolean
  children: ReactNode
}) {
  const streamer = useStore(s => s.streamer)
  const [open, setOpen] = useState(false)
  if ((!streamer && !always) || open) return <>{children}</>
  return (
    <Cover data-streamer-cover aria-label={`Show ${what}`} onClick={() => setOpen(true)}>
      {streamer ? `Hidden in streamer mode. Show ${what}` : `Show ${what}`}
    </Cover>
  )
}

// The P2P rail's order and folders go along with the layout (their own store).
const useConfigSource = (): ConfigSource => {
  const src = useInstanceSource()
  const p2pRail = useP2p(s => s.layout.servers)
  const account = useAccount()
  const username = useStore(s => (!s.guest ? s.me?.username : null))
  const ik = useP2p(s => s.ik)
  const [notesRevision, setNotesRevision] = useState(0)
  useEffect(() => {
    if (!username) return
    const changed = () => setNotesRevision(version => version + 1)
    const stopAccount = noteBook(account.conn, username).subscribe(changed)
    const stopPeer = ik ? noteBook(account.conn, username, ik).subscribe(changed) : undefined
    return () => {
      stopAccount()
      stopPeer?.()
    }
  }, [account, username, ik])
  const notes = useMemo(
    () => (username ? exportPersonalNotes(account.conn, username, ik) : undefined),
    [account, username, ik, notesRevision]
  )
  const fx = useFx()
  const profile = fx?.profile ?? null
  const tab = fx?.tab ?? null
  const revision = tab?.revision() ?? 0
  const fun = useMemo(
    () => (revision >= 0 && profile ? profile.shared() : null),
    [profile, revision]
  )
  const style = useMemo(() => (revision >= 0 && tab ? tab.style.shared() : null), [tab, revision])
  return useMemo(
    () => ({
      ...src,
      commandLog: CommandLog.current(account)?.preferences(),
      fun,
      style,
      ...(notes && { notes }),
      ...(src.layout && p2pRail.length ? { layout: { ...src.layout, p2p: p2pRail } } : {}),
    }),
    [src, p2pRail, notes, fun, style, account]
  )
}

const useInstanceSource = (): ConfigSource =>
  useStore(
    useShallow(s => ({
      theme: s.theme,
      streamer: s.streamer,
      appearOffline: s.me ? s.me.appear_offline : null,
      layout: s.me || s.guest ? s.layout : null,
      notify: s.me || s.guest ? s.notifyPrefs : null,
      emoji: s.me ? s.emoji : null,
      calls: s.me ? s.callRoute : null,
      typing: s.me || s.guest ? s.typingOn : null,
      animations: s.me || s.guest ? s.anim : null,
      profanity: s.me || s.guest ? s.profanityOn : null,
      spoilers: s.me || s.guest ? s.showSpoilers : null,
      relays: s.me ? s.relayPrefs : null,
    }))
  )

const useAvailable = () => {
  const me = useStore(s => s.me !== null)
  const guest = useStore(s => s.guest)
  return (key: SectionKey) => {
    const section = sectionOf(key)
    if (section.account) return me
    return section.device || me || guest
  }
}

// One checkbox row per section in `doc`, showing what changes, and Apply.
function ImportPreview({
  doc,
  onDone,
  identity,
  loggedOut = false,
}: {
  doc: ConfigDoc
  onDone: (applied: boolean, error: string | null) => void
  identity: P2pApp | null
  loggedOut?: boolean
}) {
  const source = useConfigSource()
  const available = useAvailable()
  const applyConfig = useStore(s => s.applyConfig)
  const changes = useMemo(() => describeChanges(doc, source), [doc, source])
  const usable = (key: SectionKey) => available(key) || (loggedOut && !sectionOf(key).device)
  const [picked, setPicked] = useState<Set<SectionKey>>(
    () => new Set(changes.filter(c => !c.same && usable(c.key)).map(c => c.key))
  )
  const [busy, setBusy] = useState(false)
  const later = [...picked].some(k => loggedOut && !sectionOf(k).device)
  const toggle = (key: SectionKey) =>
    setPicked(cur => {
      const next = new Set(cur)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  const apply = async () => {
    setBusy(true)
    const error = await applyConfig(doc, [...picked], identity)
    setBusy(false)
    onDone(error === null, error)
  }
  if (!changes.length) return <p className="text-sm text-on-surface-variant">Nothing to import.</p>
  return (
    <Stack gap="md">
      <Stack as="ul" gap="2xs" aria-label="What will change">
        {changes.map(c => {
          const ok = usable(c.key)
          const note = !ok
            ? 'Needs an account'
            : loggedOut && !sectionOf(c.key).device
              ? 'Applies after you log in'
              : c.same
                ? 'Same as now'
                : null
          return (
            <li key={c.key}>
              <CheckRow
                checked={picked.has(c.key)}
                disabled={!ok}
                onChange={() => toggle(c.key)}
                label={c.label}
                line={
                  <>
                    {c.same || c.now === null ? c.next : `${c.now} → ${c.next}`}
                    {note && ` · ${note}`}
                  </>
                }
              />
            </li>
          )
        })}
      </Stack>
      <p className="text-xs text-on-surface-variant">
        Servers and DMs this account isn&apos;t in are skipped.
      </p>
      <Row gap="sm" wrap>
        <Button
          variant="filled"
          size="md"
          disabled={busy || picked.size === 0}
          onClick={() => void apply()}
        >
          {later ? 'Apply and log in' : 'Apply'}
        </Button>
      </Row>
    </Stack>
  )
}

function IncludeList({
  include,
  onToggle,
}: {
  include: Set<SectionKey>
  onToggle: (key: SectionKey) => void
}) {
  const available = useAvailable()
  return (
    <Stack as="fieldset" gap="2xs">
      <legend className="text-sm text-on-surface-variant">Include</legend>
      <Grid cols="cards" gap="2xs">
        {SECTIONS.map(s => {
          const ok = available(s.key)
          return (
            <CheckRow
              key={s.key}
              title={ok ? undefined : 'Needs an account'}
              checked={ok && include.has(s.key)}
              disabled={!ok}
              onChange={() => onToggle(s.key)}
              label={s.label}
            />
          )
        })}
      </Grid>
    </Stack>
  )
}

const useExport = (include: Set<SectionKey>) => {
  const source = useConfigSource()
  return useMemo(() => buildConfig(source, include), [source, include])
}

const FILE_NAME = `rchat-config${FILE_EXT}`

type SavePicker = (opts: { suggestedName: string }) => Promise<{
  createWritable: () => Promise<{
    write: (data: BufferSource | Blob | string) => Promise<void>
    close: () => Promise<void>
    abort: () => Promise<void>
  }>
}>

// The config text, then the P2P files, one block at a time: straight to disk where the browser
// lets the page write a file, otherwise into a Blob made of per-block Blobs (which the browser
// keeps in its own storage, not the page's memory). False when the user cancelled.
const downloadWithFiles =
  (identity: P2pApp, valid: () => boolean) =>
  async (text: string, fk: FilesKey, progress: (n: number) => void): Promise<boolean> => {
    const { p2pTransfer } = identity

    const check = () => {
      if (!valid()) throw new Cancelled()
    }
    check()
    const onBytes = (done: number, total: number) => {
      if (valid()) progress(total ? done / total : 1)
    }
    const picker = (globalThis as { showSaveFilePicker?: SavePicker }).showSaveFilePicker
    if (typeof picker === 'function') {
      let handle: Awaited<ReturnType<SavePicker>> | null = null
      try {
        handle = await picker({ suggestedName: FILE_NAME })
      } catch (e) {
        if ((e as { name?: unknown })?.name === 'AbortError') return false
      }
      check()
      if (handle) {
        const w = await handle.createWritable()
        try {
          check()
          await w.write(`${text}\n`)
          check()
          await p2pTransfer.writeFiles(
            fk,
            part => {
              check()
              return w.write(part as BufferSource)
            },
            onBytes
          )
          check()
          await w.close()
          return true
        } catch (e) {
          await w.abort().catch(() => {})
          throw e
        }
      }
    }
    const parts: BlobPart[] = [`${text}\n`]
    await p2pTransfer.writeFiles(
      fk,
      async part => {
        check()
        parts.push(new Blob([part as BlobPart]))
      },
      onBytes
    )
    check()
    sharing(identity.owner, valid).saveBlob(
      FILE_NAME,
      new Blob(parts, { type: 'application/octet-stream' })
    )
    return true
  }

// `p2p`: the passphrase when the P2P identity goes in too. That export is made on request (the
// key derivation takes a moment), the plain one whenever the choice changes.
function ExportBlock({
  doc,
  p2p,
  files = false,
}: {
  doc: ConfigDoc
  p2p: string | null | false
  files?: boolean
}) {
  const identity = useP2pApp()

  const acct = useAccount()
  const [result, setResult] = useState<{
    text: string
    attachments?: { identity: P2pApp; key: FilesKey; valid: () => boolean }
  } | null>(null)
  const text = result?.text ?? ''
  const attachments = result?.attachments
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [writing, setWriting] = useState<{ progress: number; cancel: () => void } | null>(null)
  const [late, setLate] = useState(false)
  const stop = useRef<AbortController | null>(null)
  useLayoutEffect(() => {
    let live = true
    setResult(null)
    setBusy(false)
    setWriting(null)
    setError(null)
    if (p2p === false) void encodeConfig(doc).then(t => live && setResult({ text: t }))
    return () => {
      live = false
      stop.current?.abort()
    }
  }, [doc, p2p, files, identity])
  const create = async (pass: string) => {
    if (!identity) return
    const ctl = new AbortController()
    stop.current?.abort()
    stop.current = ctl
    const mark = acct.lifetime.sessionMark()
    const valid = () =>
      !ctl.signal.aborted &&
      acct.lifetime.sessionMark() === mark &&
      acct.identities.get(identity.localId) === identity
    setBusy(true)
    setError(null)
    setLate(false)
    try {
      const watch = { signal: ctl.signal }
      const made = await whileSlow(
        identity.p2pTransfer.exportSection(pass, undefined, files, watch),
        on => valid() && setLate(on)
      )
      if (!valid()) return
      const t = await encodeConfig({ ...doc, p2p: made.section })
      if (!valid()) return
      if (t.length > FILE_MAX) setError(`Too large to export (over ${fmtSize(FILE_MAX)})`)
      else {
        setResult({
          text: t,
          attachments: made.files ? { identity, key: made.files, valid } : undefined,
        })
      }
    } catch (e) {
      if (valid() && !(e instanceof Cancelled)) setError(errorText(e))
    } finally {
      if (stop.current === ctl) setBusy(false)
    }
  }
  const fileOnly = text.length > TEXT_MAX || !!attachments
  const save = async () => {
    if (!attachments)
      return sharing(acct).saveFile(FILE_NAME, `${text}\n`, 'application/octet-stream')
    if (!attachments.valid()) return
    setError(null)
    let cancelled = false
    const cancel = () => {
      cancelled = true
    }
    const valid = () => !cancelled && attachments.valid()
    const progress = (value: number) => setWriting({ progress: value, cancel })
    progress(0)
    try {
      await downloadWithFiles(attachments.identity, valid)(text, attachments.key, progress)
    } catch (e) {
      if (valid()) setError(errorText(e))
    } finally {
      if (attachments.valid()) setWriting(null)
    }
  }
  return (
    <Stack gap="sm">
      {p2p !== false && !text && (
        <Row gap="sm" wrap>
          <Button
            variant="filled"
            size="md"
            disabled={p2p === null || busy}
            onClick={() => p2p && void create(p2p)}
          >
            {busy ? 'Encrypting…' : 'Create export'}
          </Button>
          {busy && (
            <Button size="md" onClick={() => stop.current?.abort()}>
              Cancel
            </Button>
          )}
          {busy && late && (
            <div className="w-full">
              <SlowNote />
            </div>
          )}
        </Row>
      )}
      {attachments && text ? (
        <p className="text-xs text-on-surface-variant">
          With attachments, the export is a file only. Copying it as text or a QR code leaves them
          out.
        </p>
      ) : fileOnly ? (
        <p className="text-xs text-on-surface-variant">
          This export is {fmtSize(text.length)}, too large to copy as text. Download the file
          instead.
        </p>
      ) : (
        (p2p === false || text) && (
          <Row gap="xs" justify="end" wrap>
            <Stack gap="none" place="grow basis-48">
              <StreamerCover what="config string" always>
                <TextArea
                  readOnly
                  rows={3}
                  grow={false}
                  value={text}
                  label="Config string"
                  labelShown={false}
                  onFocus={e => e.currentTarget.select()}
                  code
                />
              </StreamerCover>
            </Stack>
            <CopyButton text={text} label="Copy config string" />
          </Row>
        )
      )}
      <FieldError message={error} />
      {writing ? (
        <Row gap="sm" wrap>
          <span role="status" className="text-sm tabular-nums">
            Writing files {Math.floor(writing.progress * 100)}%
          </span>
          <Button size="md" onClick={writing.cancel}>
            Cancel
          </Button>
        </Row>
      ) : (
        (p2p === false || text) && (
          <Button
            variant={fileOnly ? 'filled' : 'text'}
            size="md"
            place="self-start"
            disabled={!text}
            onClick={() => void save()}
          >
            Download file
          </Button>
        )
      )}
    </Stack>
  )
}

function ShareBlock({ doc }: { doc: ConfigDoc }) {
  const account = useAccount()
  const { shareOrigin } = account
  const { label } = useInstanceLabel()
  const [links, source] = useAccountSource(() => ask.call(ops.list_shares, {}), [], {
    empty: (list: ConfigShare[]) => list.length === 0,
  })
  const [expiry, setExpiry] = useState(EXPIRY_CHOICES[2].seconds)
  const [shown, setShown] = useState<string | null>(null)
  const { busy, error, run: act, fail } = useAction()
  const streamer = useStore(s => s.streamer)

  const create = async () => {
    await act(async () => {
      const blob = await encodeConfig(linkDoc(doc))
      if (blob.length > LINK_MAX)
        throw new Error('Too large for a link. Leave out some sections or use the text below')
      const made = await sendTo(
        account,
        ask.call(ops.create_share, { body: { blob, expires_in: expiry } })
      )
      setShown(made.id)
      source.refresh()
    })
  }

  const revoke = async (id: string) => {
    fail(null)
    try {
      await sendTo(account, ask.call(ops.delete_share, { path: { id } }))
      if (shown === id) setShown(null)
    } catch (e) {
      fail(errorText(e))
    }
    source.refresh()
  }

  const shownUrl = shown ? configUrl(shown, shareOrigin) : null
  const empty = presentSections(linkDoc(doc)).length === 0

  return (
    <Stack gap="md">
      <Row gap="sm" align="end" wrap>
        <Stack gap="none" place="grow basis-40">
          <Select
            surface="high"
            label="Expires after"
            value={expiry}
            onChange={e => setExpiry(Number(e.target.value))}
            fill
          >
            {EXPIRY_CHOICES.map(c => (
              <option key={c.seconds} value={c.seconds}>
                {c.label}
              </option>
            ))}
          </Select>
        </Stack>
        <Button variant="filled" size="md" disabled={busy || empty} onClick={() => void create()}>
          Create link
        </Button>
      </Row>
      <p className="text-xs text-on-surface-variant">
        Anyone with the link can see the included settings, like the servers you are in and who you
        message, until it expires. <Name of={instanceName(label)} /> stores them as readable text.
        Links never include P2P servers or P2P settings.
      </p>
      {empty && <p className="text-xs text-on-surface-variant">Include at least one section.</p>}
      <FieldError message={error} />
      {shownUrl && (
        <Surface pad="md" gap="sm" align="center">
          <StreamerCover key={shownUrl} what="QR code and link">
            <QrCode text={shownUrl} label="QR code of the config link" />
            <p className="text-center text-xs text-on-surface-variant">
              Scan to open on your phone
            </p>
          </StreamerCover>
          <Row gap="xs" wrap place="w-full">
            {streamer ? (
              <span className="grow text-sm text-on-surface-variant">Config link</span>
            ) : (
              <TextField
                basis={48}
                mono
                textSize="xs"
                readOnly
                value={shownUrl}
                label="Config link"
                labelShown={false}
                onFocus={e => e.currentTarget.select()}
              />
            )}
            <Row gap="2xs" wrap justify="end" place="ml-auto">
              <CopyButton text={shownUrl} label="Copy link" />
              {sharing().canShare() && (
                <IconButton
                  icon={Share2}
                  label="Share link"
                  size="sm"
                  onClick={() => void sharing().share({ title: 'Config', url: shownUrl })}
                />
              )}
            </Row>
          </Row>
        </Surface>
      )}
      <Loaded load={links} skeleton={null} empty={null} what="your links">
        {list => (
          <Stack gap="2xs">
            <p className="text-sm text-on-surface-variant">Active links</p>
            <Stack as="ul" gap="2xs">
              {list.map((l, i) => (
                <Surface as="li" key={l.id} pad="md" tone="low" radius="lg">
                  <Row gap="sm" wrap>
                    <RowText
                      layout="wrap"
                      label={
                        <span className="font-mono text-xs text-on-surface">
                          {streamer ? `Link ${i + 1}` : l.id}
                        </span>
                      }
                      line={`Active ${untilText(l.expires_at * 1000, time().now())}`}
                    />
                    <Row gap="2xs" wrap justify="end" place="ml-auto">
                      <IconButton
                        icon={QrIcon}
                        label={shown === l.id ? 'Hide QR code' : 'Show QR code'}
                        size="sm"
                        pressed={shown === l.id}
                        onClick={() => setShown(shown === l.id ? null : l.id)}
                      />
                      <CopyButton text={configUrl(l.id, shareOrigin)} label="Copy link" />
                      <IconButton
                        icon={Trash2}
                        label="Revoke link"
                        size="sm"
                        tone="danger"
                        onClick={() => void revoke(l.id)}
                      />
                    </Row>
                  </Row>
                </Surface>
              ))}
            </Stack>
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}

function ImportBlock({ p2pOnly = false }: { p2pOnly?: boolean }) {
  const identity = useP2pApp()
  const p2p = identity?.p2p

  const account = useAccount()
  const { shareOrigin, lifetime } = account
  const mark = lifetime.sessionMark()
  const [text, setText] = useState('')
  const [result, setResult] = useState<{
    doc: ConfigDoc
    identity: P2pApp | null
    files: FilesPart | null
    request: number
    mark: object
  } | null>(null)
  const latest = useRef(0)
  const [incoming, setIncoming] = useState<number | null>(null)
  const [readingFrom, setReadingFrom] = useState<'picker' | number | null>(null)
  const reading = readingFrom !== null
  const previewButton = useRef<HTMLButtonElement>(null)
  const streamer = useStore(s => s.streamer)
  const visible = useContext(SettingsSectionVisible)

  // A system activation is an offer. It may supersede another open file but must
  // never interrupt a paste, a manual picker or a preview the user is reviewing.
  useEffect(() => {
    const stop = p2pOnly ? undefined : watchConfigFile(setIncoming)
    return () => {
      ++latest.current
      stop?.()
    }
  }, [p2pOnly])
  useLayoutEffect(() => {
    if (typeof readingFrom !== 'number') return
    if (visible && !streamer && readingFrom === incoming) return
    ++latest.current
    void dismissConfigFile(readingFrom)
    setIncoming(pending => (pending === readingFrom ? null : pending))
    setReadingFrom(null)
  }, [visible, streamer, incoming, readingFrom])
  const offered = useRef<number | null>(null)
  useEffect(() => {
    if (!visible || streamer || incoming === null || offered.current === incoming) return
    offered.current = incoming
    if (text || result || reading || client.shown() !== account) return
    const button = previewButton.current
    const dialogs = document.querySelectorAll('[aria-modal="true"]')
    if (!button || !dialogs[dialogs.length - 1]?.contains(button)) return
    if (document.activeElement?.matches('input, textarea, [contenteditable="true"]')) return
    button.focus()
  }, [account, incoming, visible, streamer, text, result, reading])
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  const current = (request: number) => request === latest.current && mark === lifetime.sessionMark()
  const preview = async (
    raw: string,
    request: number,
    file = false,
    files: FilesPart | null = null,
    valid = () => current(request)
  ) => {
    setError(null)
    setDone(null)
    setResult(null)
    if (!file && raw.length > TEXT_MAX) {
      setError('Too long to paste. Use Import file instead')
      return
    }
    const id = file || p2pOnly ? null : parseConfigLink(raw, shareOrigin)
    let input = raw
    if (id) {
      try {
        input = (await sendTo(account, ask.call(ops.get_share, { path: { id } }))).blob
      } catch {
        if (valid()) setError('This link has expired or was revoked')
        return
      }
    }
    const decoded = await (id
      ? decodeLink(input)
      : decodeConfig(input, time().now(), file ? FILE_LIMITS : undefined))
    if (!valid()) return
    if (!decoded.ok) setError(decoded.error)
    else if (p2pOnly && !decoded.doc.p2p) setError('This export contains no P2P identity.')
    else setResult({ identity, files, request, mark, doc: decoded.doc })
  }

  // The system file and the picker both use the existing limited decoder and preview.
  // Only the picker can stream attachments from an export larger than the IPC limit.
  const openFile = async (id?: number) => {
    if (reading || (id !== undefined && (!visible || streamer))) return
    const request = ++latest.current
    const shown = client.shownVersion()
    const active = () =>
      current(request) &&
      (id === undefined ||
        (client.shown() === account &&
          client.shownVersion() === shown &&
          !account.store.getState().streamer))
    setError(null)
    setReadingFrom(id ?? 'picker')
    setResult(null)
    setDone(null)
    try {
      const file =
        id === undefined
          ? await sharing().openBlob(`${FILE_EXT},.txt,text/plain,application/octet-stream`)
          : await previewConfigFile(id, active)
      if (file === null || !active()) return
      const split = await splitFile(file).catch(() => null)
      if (!active()) return
      if (!split) return setError(`Choose a file under ${fmtSize(FILE_MAX)}`)
      const content = split.text.trim()
      const head = await filesHead(split.rest, p2p?.limits().transfer).catch(() => null)
      if (!active()) return
      // Keep a system-opened export out of the clipboard and the editable text field.
      if (id === undefined && !p2pOnly) setText(content.length > TEXT_MAX || head ? '' : content)
      await preview(content, request, true, head ? { blob: split.rest, head } : null, active)
    } catch (e) {
      if (active()) setError(shellError(e))
    } finally {
      if (id !== undefined) setIncoming(pending => (pending === id ? null : pending))
      if (current(request)) setReadingFrom(null)
    }
  }

  if (
    p2pOnly &&
    result?.mark === mark &&
    result.doc.p2p &&
    identity &&
    identity === result.identity
  )
    return (
      <IdentityEnrollment
        account={account}
        fixedAccount
        pad="none"
        imported={{ section: result.doc.p2p, files: result.files }}
        cancel={identity.p2p.closeDialog}
      />
    )
  return (
    <Stack gap="sm">
      {incoming !== null && (
        <Stack gap="sm">
          <p className="text-sm text-on-surface">
            {streamer
              ? 'Turn off streamer mode to preview this file.'
              : 'Review the settings file you opened.'}
          </p>
          <Row gap="sm" wrap>
            <Button
              ref={previewButton}
              variant="tonal"
              size="md"
              busy={readingFrom === incoming}
              disabled={streamer || reading}
              onClick={() => void openFile(incoming)}
            >
              Preview file
            </Button>
            <Button
              size="md"
              onClick={() => {
                if (readingFrom !== incoming) void dismissConfigFile(incoming)
                setIncoming(null)
              }}
            >
              {readingFrom === incoming ? 'Cancel' : 'Dismiss'}
            </Button>
          </Row>
        </Stack>
      )}
      <TextArea
        rows={3}
        value={text}
        placeholder={p2pOnly ? 'Paste an encrypted P2P export' : 'Paste a config string or link'}
        label="Config string to import"
        labelShown={false}
        disabled={reading}
        onChange={e => {
          setText(e.target.value)
          ++latest.current
          setResult(null)
          setError(null)
        }}
        code
      />
      <Row gap="sm" wrap>
        <Button
          variant="tonal"
          size="md"
          disabled={reading || !text.trim()}
          onClick={() => void preview(text, ++latest.current)}
        >
          Preview
        </Button>
        <Button variant="tonal" size="md" disabled={reading} onClick={() => void openFile()}>
          Import file
        </Button>
      </Row>
      <FieldError message={error} />
      {done && (
        <p role="status" className="text-sm text-on-surface-variant">
          {done}
        </p>
      )}
      {!p2pOnly && result && result.mark === mark && (
        <P2pProvider identity={result.identity}>
          <ImportSections
            key={result.request}
            {...result}
            onDone={(applied, err) => {
              if (!current(result.request)) return
              if (err) setError(err)
              if (applied) {
                setResult(null)
                setText('')
                setDone('Config applied')
              }
            }}
          />
        </P2pProvider>
      )}
    </Stack>
  )
}

function ImportSections({
  doc,
  identity,
  files,
  onDone,
}: {
  doc: ConfigDoc
  identity: P2pApp | null
  files: FilesPart | null
  onDone: (applied: boolean, error: string | null) => void
}) {
  const account = useAccount()
  const [importMode, setImportMode] = useState<'choose' | 'existing' | 'new'>('choose')
  const [trusted, setTrusted] = useState(false)
  const p2pOn = useP2p(s => s.account !== null)
  return (
    <>
      {doc.p2p &&
        p2pOn &&
        (importMode === 'new' ? (
          <IdentityEnrollment
            account={account}
            pad="none"
            imported={{ section: doc.p2p, files }}
            cancel={() => setImportMode('choose')}
          />
        ) : importMode === 'existing' && trusted ? (
          <P2pImport section={doc.p2p} files={files} />
        ) : importMode === 'existing' ? (
          <Stack gap="sm">
            <strong>Keep your P2P identity in an app you trust</strong>
            <p>
              {p2pTrustText(
                shellInfo() || typeof window === 'undefined' ? null : window.location.host
              )}
            </p>
            <p>
              Attach to{' '}
              <Name
                of={accountLabel(
                  `${account.store.getState().me?.username}@${new URL(account.conn.origin).host}`
                )}
              />
            </p>
            <DialogActions onCancel={() => setImportMode('choose')} size="md">
              <Button variant="filled" size="md" onClick={() => setTrusted(true)}>
                I trust this app
              </Button>
            </DialogActions>
          </Stack>
        ) : (
          <Row gap="sm" wrap>
            {identity?.p2p.hasData(account.store.getState().me?.username ?? '') && (
              <Button onClick={() => setImportMode('existing')}>
                Import into the selected identity
              </Button>
            )}
            <Button onClick={() => setImportMode('new')}>Attach as a new P2P identity</Button>
          </Row>
        ))}
      {(!doc.p2p || !p2pOn || presentSections(doc).length > 0) && (
        <ImportPreview identity={identity} doc={doc} onDone={onDone} />
      )}
    </>
  )
}

const P2P_ONLY: ConfigDoc = { v: 1 }

function IdentityExport({ doc }: { doc?: ConfigDoc }) {
  const identity = useP2pApp()
  const p2p = identity?.p2p

  const me = useStore(s => s.me !== null)
  const hasP2p = useP2p(s => s.ik !== null && s.movedAt === null) && me
  const [selected, setWithP2p] = useState(false)
  const withP2p = !doc || selected
  const [pass, setPass] = useState<PassState>({ pass: '', again: '', files: false })
  if (!doc && !hasP2p)
    return <p role="status">Export from the device that holds this P2P identity.</p>
  const p2pPass =
    !hasP2p || !withP2p
      ? false
      : passProblem(pass.pass, pass.again, p2p?.limits().transfer)
        ? null
        : pass.pass
  return (
    <section>
      {doc && <p className={sectionCls}>Export</p>}
      <Stack gap="sm">
        {hasP2p && (
          <P2pExportOption
            on={withP2p}
            onToggle={
              doc &&
              (on => {
                setWithP2p(on)
                if (!on) setPass({ pass: '', again: '', files: false })
              })
            }
            value={pass}
            onChange={setPass}
          />
        )}
        <ExportBlock doc={doc ?? P2P_ONLY} p2p={p2pPass} files={withP2p && pass.files} />
      </Stack>
    </section>
  )
}

export function P2pFileTransfer({ mode }: { mode: 'export' | 'import' }) {
  const identity = useP2pApp()
  const ik = useP2p(s => s.ik)
  if (!identity) return null
  return mode === 'export' ? <IdentityExport key={ik} /> : <ImportBlock p2pOnly />
}

export function ConfigSyncSection() {
  const identity = useP2pApp()
  const account = useAccount()
  const mark = account.lifetime.sessionMark()
  const slot = useRef({ identity, mark, key: 0 })
  if (slot.current.identity !== identity || slot.current.mark !== mark)
    slot.current = { identity, mark, key: slot.current.key + 1 }
  const me = useStore(s => s.me !== null)
  const ask = useStore(s => accountPrompt(s.settings))
  const [include, setInclude] = useState<Set<SectionKey>>(() => new Set(SECTIONS.map(s => s.key)))
  const doc = useExport(include)
  const toggle = (key: SectionKey) =>
    setInclude(cur => {
      const next = new Set(cur)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  return (
    <Stack gap="xl" look="wrap-anywhere">
      <Stack as="section" gap="md">
        <p className="text-sm text-on-surface-variant">
          Move your settings and layout to another device or account. Passwords, sessions and drafts
          stay here. You can include P2P attachments in an encrypted file.
        </p>
        <IncludeList include={include} onToggle={toggle} />
      </Stack>
      <section>
        <p className={sectionCls}>Share link</p>
        {me ? (
          <ShareBlock doc={doc} />
        ) : (
          <p className="text-sm text-on-surface-variant">
            {ask} to share links. You can still copy the text below.
          </p>
        )}
      </section>
      <IdentityExport key={slot.current.key} doc={doc} />
      <section>
        <p className={sectionCls}>Import</p>
        <ImportBlock key={slot.current.key} />
      </section>
    </Stack>
  )
}

interface SharedConfig {
  doc: ConfigDoc
  expiresAt: number
}

function LinkCard({ id }: { id: string }) {
  const account = useAccount()
  const selected = useP2pApp()
  const [identity] = useState(selected)
  const { handoff } = account
  const mark = account.lifetime.sessionMark()
  const router = useRouter()
  const showToast = useStore(s => s.showToast)
  const authed = useStore(s => s.me !== null || s.guest)
  const closeConfigLink = useStore(s => s.closeConfigLink)
  const [done, setDone] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = useAccountRequest<SharedConfig | null>(
    () =>
      asked(
        ask.call(ops.get_share, { path: { id } }),
        async (res): Promise<SharedConfig | null> => {
          const decoded = await decodeLink(res.blob)
          if (!decoded.ok) throw new Error(decoded.error)
          return { doc: decoded.doc, expiresAt: res.expires_at }
        },
        orMissing(null)
      ),
    [id]
  )

  const current = () =>
    mark === account.lifetime.sessionMark() && account.store.getState().configLink === id
  const logIn = () => {
    if (current() && client.shown() === account)
      router.push(
        '/login/?next=' + encodeURIComponent(accountPath(configPath(id), routeOwnerFor(account)))
      )
  }
  const title = <h1 className="text-xl font-medium text-on-surface">Shared config</h1>

  return (
    <div className="w-full max-w-md rounded-3xl bg-surface-raised shadow-elevation-2">
      <Surface pad="lg" gap="md" tone="plain" look="wrap-anywhere">
        <Loaded
          load={load}
          what="the shared config"
          skeleton={
            <Stack gap="md">
              {title}
              <RowsSkeleton rows={3} label="Loading the shared config" />
            </Stack>
          }
        >
          {shared =>
            shared === null ? (
              <Stack gap="md">
                {title}
                <p className="text-sm text-on-surface-variant">
                  This link has expired or was revoked.
                </p>
              </Stack>
            ) : (
              <>
                <Stack gap="2xs">
                  {title}
                  <p className="text-sm text-on-surface-variant">
                    Pick what to apply on this device. Link active{' '}
                    {untilText(shared.expiresAt * 1000, time().now())}.
                  </p>
                </Stack>
                {done ? (
                  <p role="status" className="text-sm text-on-surface">
                    {done}
                  </p>
                ) : (
                  <P2pProvider identity={identity}>
                    <ImportPreview
                      identity={identity}
                      doc={shared.doc}
                      loggedOut={!authed}
                      onDone={(applied, err) => {
                        if (!current()) return
                        setError(err)
                        if (!applied) return
                        if (authed) {
                          showToast('Config applied')
                          closeConfigLink()
                        } else if (hasStashedConfig(handoff)) logIn()
                        else setDone('Applied on this device')
                      }}
                    />
                  </P2pProvider>
                )}
                <FieldError message={error} />
              </>
            )
          }
        </Loaded>
        <Row gap="sm" wrap>
          {!authed && <Button onClick={logIn}>Log in</Button>}
          {authed && <Button onClick={closeConfigLink}>Close</Button>}
        </Row>
      </Surface>
    </div>
  )
}

export function ConfigLinkPage() {
  const id = useStore(s => s.configLink)
  const closeConfigLink = useStore(s => s.closeConfigLink)
  if (!id) return null
  return (
    <LinkPage closeTitle="Close" onClose={closeConfigLink}>
      <LinkCard key={id} id={id} />
    </LinkPage>
  )
}
