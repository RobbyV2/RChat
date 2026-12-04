'use client'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import {
  Signal as SignalFull,
  SignalHigh,
  SignalLow,
  SignalMedium,
  type LucideIcon,
} from 'lucide-react'
import {
  lossLabel,
  msLabel,
  pingChart,
  signalLabel,
  useCallStats,
  watchCallStats,
} from '../lib/call_stats'
import { notAName } from '../lib/names'
import type { Call } from '../lib/place/call'
import type { CallReading, Signal, SignalBars, SignalTone } from '../lib/voice_stats'
import { IconButton } from './controls'
import { Row, Stack, Surface } from './layout'
import { Anchored, type Anchor } from './ui'

// How a call's connections are doing: the signal in the call's dock, and its details.

const BARS: Record<SignalBars, LucideIcon> = {
  4: SignalFull,
  3: SignalHigh,
  2: SignalMedium,
  1: SignalLow,
}

const TONE: Record<SignalTone, string> = {
  good: 'text-status-green',
  fair: 'text-status-yellow',
  poor: 'text-status-yellow',
  bad: 'text-status-red',
}

// Reads the connections of the call that holds the media, while it is connected. Mounted once.
export function CallStatsWatch({ call, connected }: { call: Call; connected: boolean }) {
  const stats = call.stats
  useEffect(() => (connected ? watchCallStats(stats) : undefined), [stats, connected])
  return null
}

// The route the call's media takes, in a word or three.
const routeLabel = (reading: CallReading | null, server: boolean): string => {
  if (server) return 'Through the server'
  const known = (reading?.links ?? []).map(l => l.relayed).filter(r => r !== null)
  if (!known.length) return 'Measuring'
  return known.includes(true) ? 'Relayed' : 'Direct'
}

function Detail({ label, value, mark }: { label: string; value: ReactNode; mark: string }) {
  return (
    <Row gap="md" justify="between" {...{ [`data-call-${mark}`]: true }}>
      <span className="text-xs text-on-surface-variant">{label}</span>
      <span className="text-sm text-on-surface tabular-nums">{value}</span>
    </Row>
  )
}

function Chart({ pings }: { pings: readonly number[] }) {
  const points = pingChart(pings, 240, 40)
  if (!points) return null
  return (
    <svg
      data-call-chart
      role="img"
      aria-label={`Ping over the last ${pings.length} readings`}
      viewBox="0 0 240 40"
      preserveAspectRatio="none"
      className="h-10 w-full text-primary"
    >
      <polyline points={points} fill="none" stroke="currentColor" strokeWidth={1.5} />
    </svg>
  )
}

function Details({
  anchor,
  server,
  nameOf,
  onClose,
}: {
  anchor: Anchor
  server: boolean
  nameOf: (who: string) => ReactNode
  onClose: () => void
}) {
  const { reading, signal, pings } = useCallStats()
  const people = (reading?.links ?? []).filter(l => l.who !== null)
  return (
    <Anchored anchor={anchor} label="Connection" size="list" sheetOn="touch" onClose={onClose}>
      <Surface tone="plain" pad="md" gap="sm" data-call-details>
        <p className={`text-sm font-medium ${signal ? TONE[signal.tone] : 'text-on-surface'}`}>
          {signalLabel(signal)}
        </p>
        <Stack gap="2xs">
          <Detail label="Ping" value={msLabel(reading?.ping ?? null)} mark="ping" />
          <Detail label="Jitter" value={msLabel(reading?.jitter ?? null)} mark="jitter" />
          <Detail label="Packet loss" value={lossLabel(reading?.loss ?? null)} mark="loss" />
          <Detail label="Route" value={routeLabel(reading, server)} mark="route" />
        </Stack>
        <Chart pings={pings} />
        {people.length > 1 && (
          <Stack gap="2xs" data-call-people>
            {people.map(link => (
              <Row key={link.who} gap="md" justify="between">
                <span className="min-w-0 truncate text-xs text-on-surface-variant">
                  {nameOf(link.who ?? '')}
                </span>
                <span className="shrink-0 text-xs text-on-surface tabular-nums">
                  {msLabel(link.ping)}
                </span>
              </Row>
            ))}
          </Stack>
        )}
      </Surface>
    </Anchored>
  )
}

// The signal of the call in its dock: bars by how the round trip compares with the call's usual
// one, and the details on a press. `fixed` shows another state in its place (ringing, a lost
// connection).
export function ConnectionButton({
  fixed,
  server,
  nameOf,
}: {
  fixed: { label: string; cls: string; Icon: LucideIcon } | null
  // The call's audio goes through the instance's media server.
  server: boolean
  nameOf: (who: string) => ReactNode
}) {
  const signal: Signal | null = useCallStats(s => s.signal)
  const button = useRef<HTMLButtonElement>(null)
  const [anchor, setAnchor] = useState<Anchor | null>(null)
  const Icon = fixed ? fixed.Icon : signal ? BARS[signal.bars] : SignalMedium
  const cls = fixed ? fixed.cls : signal ? TONE[signal.tone] : 'text-status-green'
  const label = notAName(`${fixed ? fixed.label : signalLabel(signal)}. Connection details`)
  return (
    <span className={`flex shrink-0 ${cls}`} data-call-signal={signal?.bars ?? 0}>
      <IconButton
        ref={button}
        icon={Icon}
        label={label}
        tooltip="Connection details"
        tone="inherit"
        size="sm"
        aria-haspopup="dialog"
        aria-expanded={anchor !== null}
        onClick={() => setAnchor({ el: button, side: 'top', align: 'start' })}
      />
      {anchor && (
        <Details anchor={anchor} server={server} nameOf={nameOf} onClose={() => setAnchor(null)} />
      )}
    </span>
  )
}
