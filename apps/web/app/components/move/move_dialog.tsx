'use client'

import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react'
import { Pause, Play, X } from 'lucide-react'
import { fmtSize } from '../../lib/bytes'
import { addInstance, setGuest } from '../../lib/client/book'
import { client } from '../../lib/client/client'
import { allowsAccountOrigin } from '../../lib/client/hosted_policy'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import { savedConnection } from '../../lib/client/saved_session'
import { switcherSession } from '../../lib/client/switch_actor'
import { sessionStore } from '../../lib/instances'
import type { How } from '../../lib/move/frames'
import { fmtEta, pathText, type Item } from '../../lib/move/items'
import { held, receiverDeps, senderDeps } from '../../lib/move/local'
import { accountKey, everything, withHow, withSettings, type Choice } from '../../lib/move/manifest'
import { parseQr } from '../../lib/move/protocol'
import { savedRole } from '../../lib/move/saved'
import { NO_CRYPTO, ready } from '../../lib/crypto/load'
import { PeerTransport } from '../../lib/p2p/transport'
import { FAILURE_TEXT, MoveRun, type MoveView } from '../../lib/move/run'
import { accountLabel, instanceAddress } from '../../lib/names'
import { Button, CheckRow, Pill, RadioRow } from '../controls'
import { Row, RowText, Stack, Surface } from '../layout'
import { Name, NameInput } from '../name'
import { QrScan } from '../p2p/qr_scan'
import { CopyButton, QrCode } from '../share_code'
import { Covered } from '../covered'
import { Dialog } from '../ui'

export type MoveRole = 'new' | 'old'

const hostOf = (origin: string) => {
  try {
    return new URL(origin).host
  } catch {
    return origin
  }
}

const useRun = (role: MoveRole, origin: string) => {
  const time = useClock()
  const account = useAccount()
  const run = useMemo(
    () =>
      new MoveRun(role, origin, {
        time,
        store: sessionStore,
        site: savedConnection,
        held: held(),
        book: () => client.book.getState(),
        allowed: allowsAccountOrigin,
        sender: paired => senderDeps(paired, label => paired.keyFor(label)),
        receiver: receiverDeps,
        addGuestSite: site =>
          void client.updateBook(book =>
            book.instances.some(i => i.origin === site.origin)
              ? book
              : setGuest(
                  addInstance(book, { origin: site.origin, id: site.id, name: site.name }),
                  site.origin,
                  true
                )
          ),
        relayed: () => account.ice.relayActive(),
        // A direct connection uses the site's signaling, where P2P is on.
        direct: site =>
          account.conn.origin === site && account.store.getState().settings.p2p
            ? new PeerTransport({}, undefined, undefined, account)
            : null,
      }),
    [role, origin, time, account]
  )
  const view = useSyncExternalStore(run.subscribe, run.view, run.view)
  return [run, view] as const
}

function PickRole({ onPick }: { onPick: (role: MoveRole) => void }) {
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">Is this the new device or the old one?</p>
      <Stack gap="sm">
        <Button variant="tonal" size="md" onClick={() => onPick('new')}>
          This is the new device
        </Button>
        <Button variant="tonal" size="md" onClick={() => onPick('old')}>
          This is the old device
        </Button>
      </Stack>
    </Stack>
  )
}

function Countdown({ until }: { until: number }) {
  const time = useClock()
  const [now, setNow] = useState(() => time.now())
  useEffect(() => time.every(1000, () => setNow(time.now())), [time])
  const left = Math.max(0, Math.floor((until - now) / 1000))
  if (left === 0) return <span>This code expired</span>
  return (
    <span>
      Expires in {Math.floor(left / 60)}:{String(left % 60).padStart(2, '0')}
    </span>
  )
}

function ShowCode({ view, onNew }: { view: MoveView; onNew: () => void }) {
  if (!view.code || !view.qr)
    return <p className="text-sm text-on-surface-variant">Getting a code...</p>
  return (
    <Stack gap="lg" align="center">
      <p className="text-sm text-on-surface-variant">
        On your old device, open Move to another device and scan this code or type it.
      </p>
      <Covered what="secret" as="div" place="w-full max-w-56">
        <QrCode text={view.qr} label="Move code" size="md" />
      </Covered>
      <Row gap="sm" justify="center" wrap place="max-w-full">
        <Covered what="secret" look="text-center font-mono text-2xl font-semibold tracking-widest">
          {view.code}
        </Covered>
        <CopyButton text={view.code} label="Copy code" />
      </Row>
      <p className="text-sm text-on-surface-variant">
        on <Name of={instanceAddress(hostOf(view.origin))} />
      </p>
      <Row gap="md" justify="center" wrap place="max-w-full">
        <span className="text-sm text-on-surface-variant tabular-nums">
          {view.expires ? <Countdown until={view.expires} /> : null}
        </span>
        <Button onClick={onNew}>New code</Button>
      </Row>
    </Stack>
  )
}

function EnterCode({ run, origins }: { run: MoveRun; origins: string[] }) {
  const [code, setCode] = useState('')
  const [origin, setOrigin] = useState(origins[0] ?? '')
  const [note, setNote] = useState<string | null>(null)
  const scanned = (text: string) => {
    const read = parseQr(text)
    if (!read) return setNote('That is not a move code.')
    if (!allowsAccountOrigin(read.origin)) return setNote('That code is for another site.')
    void run.join({ scanned: read })
  }
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">Scan the code on your new device</p>
      <QrScan onCode={scanned} label="Scan the move code" />
      {note ? <p className="text-sm text-error">{note}</p> : null}
      <Stack gap="sm">
        <span className="text-sm text-on-surface-variant">Type the code instead</span>
        <NameInput
          value={code}
          onChange={e => setCode(e.target.value)}
          placeholder="XXXX-XXXX"
          aria-label="Move code"
          autoCapitalize="characters"
          autoComplete="off"
        />
        {origins.length > 1 ? (
          <Stack gap="xs">
            <span className="text-sm text-on-surface-variant">The site your new device shows</span>
            {origins.map(o => (
              <RadioRow
                key={o}
                checked={origin === o}
                onChange={() => setOrigin(o)}
                label={<Name of={instanceAddress(hostOf(o))} />}
              />
            ))}
          </Stack>
        ) : null}
        <Row gap="sm" justify="end">
          <Button
            variant="filled"
            disabled={code.trim().length < 8 || !origin}
            onClick={() => void run.join({ code, origin })}
          >
            Continue
          </Button>
        </Row>
      </Stack>
    </Stack>
  )
}

function CheckDigits({ view, run }: { view: MoveView; run: MoveRun }) {
  const digits = view.digits ?? ''
  const half = Math.ceil(digits.length / 2)
  return (
    <Stack gap="lg" align="center">
      <p className="text-sm text-on-surface-variant">Do these numbers match on both devices?</p>
      <Covered
        what="secret"
        place="max-w-full"
        look="text-center font-mono text-4xl font-semibold tracking-widest"
        aria-label={digits}
      >
        {digits.slice(0, half)} {digits.slice(half)}
      </Covered>
      {view.step === 'confirmed' ? (
        <p className="text-sm text-on-surface-variant">Waiting for the other device...</p>
      ) : (
        <Row gap="sm" justify="center" wrap place="max-w-full">
          <Button variant="tonal" onClick={() => run.differs()}>
            Doesn&apos;t match
          </Button>
          <Button variant="tonal" onClick={() => run.matches()}>
            Matches
          </Button>
        </Row>
      )}
    </Stack>
  )
}

function Choose({ run }: { run: MoveRun }) {
  const all = useMemo(() => everything(client.book.getState(), allowsAccountOrigin), [])
  const [chosen, setChosen] = useState<Choice[]>(all)
  const has = (c: Choice) =>
    chosen.some(x => accountKey(x.origin, x.username) === accountKey(c.origin, c.username))
  const toggle = (c: Choice, on: boolean) =>
    setChosen(list =>
      on
        ? [...list, c]
        : list.filter(x => accountKey(x.origin, x.username) !== accountKey(c.origin, c.username))
    )
  const toggleIdentity = (c: Choice, local: string, on: boolean) =>
    setChosen(list =>
      list.map(x =>
        accountKey(x.origin, x.username) === accountKey(c.origin, c.username)
          ? {
              ...x,
              identities: on ? [...x.identities, local] : x.identities.filter(i => i !== local),
            }
          : x
      )
    )
  const book = client.book.getState()
  const [withFiles, setWithFiles] = useState(false)
  const [sizes, setSizes] = useState<Map<string, number>>(() => new Map())
  useEffect(() => {
    let live = true
    void (async () => {
      const found = new Map<string, number>()
      for (const c of all)
        for (const local of c.identities) {
          const app = switcherSession({ origin: c.origin, username: c.username })?.identities.get(
            local
          )
          const size = app ? await app.p2pTransfer.filesSize().catch(() => 0) : 0
          if (size > 0) found.set(`${c.origin}\n${c.username}\n${local}`, size)
        }
      if (live) setSizes(found)
    })()
    return () => {
      live = false
    }
  }, [all])
  const filesTotal = chosen.reduce(
    (sum, c) =>
      sum +
      c.identities.reduce(
        (n, local) => n + (sizes.get(`${c.origin}\n${c.username}\n${local}`) ?? 0),
        0
      ),
    0
  )
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">Choose what to move.</p>
      <Stack gap="xs">
        {all.map(c => {
          const picked = chosen.find(
            x => accountKey(x.origin, x.username) === accountKey(c.origin, c.username)
          )
          const identities =
            book.instances
              .find(i => i.origin === c.origin)
              ?.accounts.find(a => a.username === c.username)
              ?.identities.filter(i => c.identities.includes(i.local)) ?? []
          return (
            <Stack key={accountKey(c.origin, c.username)} gap="2xs">
              <CheckRow
                checked={has(c)}
                onChange={on => toggle(c, on)}
                label={<Name of={accountLabel(c.username)} />}
                line={<Name of={instanceAddress(hostOf(c.origin))} />}
              />
              {picked
                ? identities.map(i => (
                    <CheckRow
                      key={i.local}
                      checked={picked.identities.includes(i.local)}
                      onChange={on => toggleIdentity(c, i.local, on)}
                      label={<Name of={accountLabel(i.name)} />}
                      line="P2P identity"
                    />
                  ))
                : null}
            </Stack>
          )
        })}
      </Stack>
      {filesTotal > 0 ? (
        <CheckRow
          checked={withFiles}
          onChange={setWithFiles}
          label={
            <>
              Include downloaded attachments{' '}
              <span className="inline-block tabular-nums">({fmtSize(filesTotal)})</span>
            </>
          }
          line="Without them, files load again from contacts when they are online."
        />
      ) : null}
      {chosen.some(c => c.identities.length > 0) && (
        <p className="text-sm text-on-surface-variant">
          The P2P identities you move will pause on this device.
        </p>
      )}
      <Row gap="sm" justify="end">
        <Button
          variant="filled"
          disabled={chosen.length === 0}
          onClick={() => run.move(chosen, withFiles && filesTotal > 0 ? sizes : null)}
        >
          Move
        </Button>
      </Row>
    </Stack>
  )
}

function MoveRow({
  name,
  origin,
  kind,
  children,
}: {
  name: string
  origin: string
  kind?: string
  children: ReactNode
}) {
  return (
    <Row gap="sm" lineGap="2xs" wrap text="sm">
      <RowText
        layout="wrap"
        label={
          <>
            {kind && `${kind} `}
            <Name of={accountLabel(name)} look="font-semibold" />
          </>
        }
        line={<Name of={instanceAddress(hostOf(origin))} />}
      />
      {children}
    </Row>
  )
}

function PlanStep({ view, run }: { view: MoveView; run: MoveRun }) {
  const plan = view.plan ?? []
  const manifest = view.manifest
  if (!manifest) return null
  const how = (origin: string, username: string, local: string) =>
    plan
      .find(a => a.origin === origin && a.username === username)
      ?.identities.find(i => i.local === local)?.how
  const pick = (c: (typeof view.conflicts)[number], value: How) =>
    run.setPlan(withHow(plan, c, value))
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">This device will receive:</p>
      <Stack gap="xs">
        {manifest.accounts.map(a => {
          const p = plan.find(x => x.origin === a.origin && x.username === a.username)
          return (
            <Surface key={accountKey(a.origin, a.username)} tone="low" pad="sm">
              <Stack gap="2xs">
                <MoveRow name={a.username} origin={a.origin}>
                  {p?.refused ? <Pill>{p.refused}</Pill> : null}
                  {p && !p.refused && !p.signIn ? <Pill>Already here</Pill> : null}
                </MoveRow>
                {p && !p.refused && !p.signIn && a.settings ? (
                  <CheckRow
                    checked={p.settings}
                    onChange={on => run.setPlan(withSettings(plan, a.origin, a.username, on))}
                    label="Take the settings from the old device"
                  />
                ) : null}
                {a.identities.length > 0 ? (
                  <span className="text-sm text-on-surface-variant">
                    {a.identities.length === 1
                      ? '1 P2P identity'
                      : `${a.identities.length} P2P identities`}
                  </span>
                ) : null}
              </Stack>
            </Surface>
          )
        })}
      </Stack>
      {view.conflicts.map(c => (
        <Stack key={`${accountKey(c.origin, c.username)}\n${c.local}`} gap="xs">
          <span className="text-sm">
            This device already has another P2P identity where <Name of={accountLabel(c.name)} />{' '}
            would go.
          </span>
          {c.room ? (
            <RadioRow
              checked={how(c.origin, c.username, c.local) === 'add'}
              onChange={() => pick(c, 'add')}
              label="Add as another identity"
            />
          ) : null}
          <RadioRow
            checked={how(c.origin, c.username, c.local) === 'replace'}
            onChange={() => pick(c, 'replace')}
            label="Replace this device's P2P identity"
            line="The identity here is removed from this device."
          />
          <RadioRow
            checked={how(c.origin, c.username, c.local) === 'skip'}
            onChange={() => pick(c, 'skip')}
            label="Leave it on the old device"
          />
        </Stack>
      ))}
      <Row gap="sm" justify="end" wrap>
        <Button onClick={() => void run.cancel()}>Cancel</Button>
        <Button variant="filled" onClick={() => run.accept()}>
          Receive
        </Button>
      </Row>
    </Stack>
  )
}

const KIND_TEXT: Record<Item['kind'], string> = {
  account: 'Account',
  settings: 'Settings',
  identity: 'P2P identity',
  files: 'Files',
}

const STATE_TEXT: Record<Item['state'], string> = {
  waiting: 'Waiting',
  moving: 'Moving',
  done: 'Done',
  already: 'Already here',
  refused: 'Sign in yourself',
  skipped: 'Left out',
}

function ByteCount({ bytes }: { bytes: number }) {
  return <span className="inline-block">{fmtSize(bytes)}</span>
}

export function MoveItem({ item }: { item: Item }) {
  return (
    <Stack gap="2xs" text="sm" look="wrap-anywhere">
      <MoveRow name={item.name ?? item.username} origin={item.origin} kind={KIND_TEXT[item.kind]}>
        <Pill tone={item.state === 'refused' ? 'danger' : 'neutral'}>{STATE_TEXT[item.state]}</Pill>
      </MoveRow>
      {item.reason && item.state !== 'done' ? (
        <span className="text-on-surface-variant">{item.reason}</span>
      ) : null}
      {item.total > 0 && (item.state === 'moving' || item.state === 'done') && (
        <span className="text-on-surface-variant tabular-nums">
          {item.state === 'moving' ? (
            <>
              <ByteCount bytes={item.done} /> of <ByteCount bytes={item.total} /> (
              {Math.floor((item.done * 100) / item.total)}%)
            </>
          ) : (
            fmtSize(item.total)
          )}
        </span>
      )}
      {item.note ? <span className="text-on-surface-variant">{item.note}</span> : null}
    </Stack>
  )
}

type AfterMove = (account: Item) => ReactNode

function Progress({
  view,
  run,
  afterMove,
}: {
  view: MoveView
  run: MoveRun
  afterMove?: AfterMove
}) {
  const t = view.totals
  const done = view.step === 'done'
  return (
    <Stack gap="lg">
      <p className="text-sm text-on-surface-variant">
        {pathText(view.path, view.path === 'site' ? view.limit : null, fmtSize)}
      </p>
      {view.reconnecting ? (
        <p className="text-sm text-on-surface-variant">
          Connection lost. Reconnecting, and the move goes on from where it stopped.
        </p>
      ) : null}
      <Stack gap="sm">
        {view.items.map(i => (
          <MoveItem key={i.id} item={i} />
        ))}
      </Stack>
      {t && !done && t.total > 0 ? (
        <p className="text-sm text-on-surface-variant tabular-nums" aria-live="polite">
          <ByteCount bytes={t.done} /> of <ByteCount bytes={t.total} />
          {t.rate > 0 && (
            <>
              , <ByteCount bytes={Math.round(t.rate)} /> per second
            </>
          )}
          {t.eta !== null ? `, ${fmtEta(t.eta)}` : ''}
        </p>
      ) : null}
      {done ? (
        <>
          <p className="text-sm">
            The move is done.
            {view.role === 'old' &&
            view.items.some(i => i.kind === 'identity' && i.state === 'done')
              ? ' P2P is paused on this device.'
              : null}
          </p>
          {view.role === 'new' &&
            afterMove &&
            view.items.map(i =>
              i.kind === 'account' && (i.state === 'done' || i.state === 'already')
                ? afterMove(i)
                : null
            )}
        </>
      ) : (
        <>
          <p className="text-sm text-on-surface-variant">Keep this screen open.</p>
          <Row gap="sm" justify="end" wrap>
            <Button icon={X} onClick={() => void run.cancel()}>
              Cancel
            </Button>
            {view.paused ? (
              <Button icon={Play} variant="tonal" onClick={() => run.resume()}>
                Resume
              </Button>
            ) : (
              <Button icon={Pause} variant="tonal" onClick={() => run.pause()}>
                Pause
              </Button>
            )}
          </Row>
        </>
      )}
    </Stack>
  )
}

// After this many mismatches in a row, the file is the way suggested first.
const MISMATCHES_BEFORE_FILE = 3

function Failed({
  view,
  onAgain,
  mismatches,
}: {
  view: MoveView
  onAgain: () => void
  mismatches: number
}) {
  const useFile = mismatches >= MISMATCHES_BEFORE_FILE
  return (
    <Stack gap="lg">
      <p className="text-sm">{FAILURE_TEXT[view.failure ?? 'error']}</p>
      {view.detail && view.detail !== 'Cancelled' ? (
        <p className="text-sm text-on-surface-variant">{view.detail}</p>
      ) : null}
      {view.items.length > 0 ? (
        <Stack gap="sm">
          {view.items.map(i => (
            <MoveItem key={i.id} item={i} />
          ))}
        </Stack>
      ) : null}
      <p className={useFile ? 'text-sm font-semibold' : 'text-sm text-on-surface-variant'}>
        {useFile
          ? 'The numbers keep differing. Move with a file instead: '
          : 'You can also move with a file: '}
        export it in Sync config on the old device and import it on the new one.
      </p>
      <Row gap="sm" justify="end">
        <Button variant="filled" onClick={onAgain}>
          Try again
        </Button>
      </Row>
    </Stack>
  )
}

function Running({
  role,
  onAgain,
  mismatches,
  onMismatch,
  onBusy,
  afterMove,
}: {
  afterMove?: AfterMove
  role: MoveRole
  onAgain: () => void
  mismatches: number
  onMismatch: () => void
  onBusy: (busy: boolean) => void
}) {
  const account = useAccount()
  const origin = role === 'new' && !afterMove ? client.homeInstance().origin : account.conn.origin
  const [run, view] = useRun(role, origin)
  const started = useRef<MoveRun | null>(null)
  useEffect(() => {
    run.retain()
    if (started.current !== run) {
      started.current = run
      // The pairing runs in the crypto module, which loads on first use.
      void ready().then(
        () => {
          if (!run.restore() && role === 'new') void run.showCode()
        },
        () => run.unavailable(NO_CRYPTO)
      )
    }
    const wake = () => {
      if (document.visibilityState === 'visible') run.wake()
    }
    document.addEventListener('visibilitychange', wake)
    return () => {
      document.removeEventListener('visibilitychange', wake)
      run.release()
    }
  }, [run, role])
  const busy = view.step === 'moving' || view.step === 'plan'
  useEffect(() => onBusy(busy), [busy, onBusy])
  const mismatched = view.failure === 'mismatch'
  useEffect(() => {
    if (mismatched) onMismatch()
  }, [mismatched, onMismatch])
  const origins = useMemo(
    () =>
      [
        ...new Set([
          client.homeInstance().origin,
          ...client.book.getState().instances.map(i => i.origin),
        ]),
      ].filter(allowsAccountOrigin),
    []
  )
  switch (view.step) {
    case 'code':
      return (
        <ShowCode
          view={view}
          onNew={() => {
            run.replaceCode()
            onAgain()
          }}
        />
      )
    case 'enter':
      return <EnterCode run={run} origins={origins} />
    case 'connecting':
      return <p className="text-sm text-on-surface-variant">Connecting...</p>
    case 'digits':
    case 'confirmed':
      return <CheckDigits view={view} run={run} />
    case 'choose':
      return role === 'old' ? (
        <Choose run={run} />
      ) : (
        <p className="text-sm text-on-surface-variant">Choose what to move on your old device.</p>
      )
    case 'plan':
      return <PlanStep view={view} run={run} />
    case 'moving':
    case 'done':
      return <Progress view={view} run={run} afterMove={afterMove} />
    case 'failed':
      return <Failed view={view} onAgain={onAgain} mismatches={mismatches} />
  }
}

export function MoveDialog({
  initial,
  onDismiss,
  afterMove,
}: {
  initial?: MoveRole
  onDismiss?: () => void
  afterMove?: AfterMove
}) {
  const closeSettings = useStore(s => s.closeDialog)
  const closeDialog = onDismiss ?? closeSettings
  const time = useClock()
  // A move this tab was running comes back as the device it was.
  const [role, setRole] = useState<MoveRole | null>(
    () => savedRole(sessionStore, time.now()) ?? initial ?? null
  )
  const [attempt, setAttempt] = useState(0)
  const [mismatches, setMismatches] = useState(0)
  const onMismatch = useCallback(() => setMismatches(n => n + 1), [])
  const [busy, setBusy] = useState(false)
  const [asking, setAsking] = useState(false)
  const close = () => (busy && !asking ? setAsking(true) : closeDialog())
  return (
    <Dialog title="Move to another device" onClose={close}>
      <Stack gap="md" look="wrap-anywhere">
        {asking ? (
          <Surface tone="low" pad="sm">
            <Stack gap="sm">
              <p className="text-sm">
                The move is still running. Closing stops it on this device. Open Move to another
                device again in this tab to go on.
              </p>
              <Row gap="sm" justify="end" wrap>
                <Button onClick={() => setAsking(false)}>Keep open</Button>
                <Button variant="tonal" onClick={closeDialog}>
                  Close
                </Button>
              </Row>
            </Stack>
          </Surface>
        ) : null}
        {role === null ? (
          <PickRole onPick={setRole} />
        ) : (
          <Running
            key={`${role}:${attempt}`}
            role={role}
            onAgain={() => setAttempt(n => n + 1)}
            mismatches={mismatches}
            onMismatch={onMismatch}
            onBusy={setBusy}
            afterMove={afterMove}
          />
        )}
      </Stack>
    </Dialog>
  )
}
