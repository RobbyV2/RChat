// How a call's connections are doing: the round trip, jitter and loss each one measures, and
// the signal the call shows for them. A round trip is judged against the call's own usual one,
// so a far away peer that holds steady still reads as a good connection.

// One reading of one connection. A value the connection does not report is null.
export interface LinkReading {
  // Round trip in ms.
  ping: number | null
  // Jitter of the audio received, in ms.
  jitter: number | null
  // Audio packets lost and received so far.
  lost: number | null
  received: number | null
  // The media goes through a relay.
  relayed: boolean | null
}

export const NO_READING: LinkReading = {
  ping: null,
  jitter: null,
  lost: null,
  received: null,
  relayed: null,
}

type Stat = Record<string, unknown>

const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null)
const ms = (seconds: unknown): number | null => {
  const s = num(seconds)
  return s === null || s < 0 ? null : Math.round(s * 1000)
}

// An SFU or a screen share can have several incoming audio tracks. Keep the
// counters separate so adding or retiring one cannot look like a burst of loss.
type Counters = Pick<LinkReading, 'lost' | 'received'>
type Tracks = Map<unknown, Counters>

const add = (a: number | null, b: number | null) => (b === null ? a : (a ?? 0) + b)

function connection(report: Iterable<unknown>, before?: Tracks) {
  const byId = new Map<unknown, Stat>()
  const tracks: Tracks = new Map()
  let selected: unknown
  let nominated: Stat | undefined
  let far: number | null = null
  let jitter: number | null = null
  let lost: number | null = null
  let received: number | null = null
  let missing = 0
  let total = 0
  for (const entry of report) {
    if (typeof entry !== 'object' || !entry) continue
    const stat = entry as Stat
    if (stat.type === 'transport') selected ??= stat.selectedCandidatePairId
    if (
      stat.type === 'candidate-pair' ||
      stat.type === 'local-candidate' ||
      stat.type === 'remote-candidate'
    ) {
      if (stat.id !== undefined) byId.set(stat.id, stat)
      if (stat.type === 'candidate-pair' && stat.nominated === true && stat.state === 'succeeded')
        nominated ??= stat
    }
    if (stat.kind !== 'audio') continue
    if (stat.type === 'remote-inbound-rtp') far ??= ms(stat.roundTripTime)
    if (stat.type !== 'inbound-rtp') continue
    const value = ms(stat.jitter)
    if (value !== null) jitter = Math.max(jitter ?? 0, value)
    const current = { lost: num(stat.packetsLost), received: num(stat.packetsReceived) }
    lost = add(lost, current.lost)
    received = add(received, current.received)
    const id = stat.id ?? tracks.size
    tracks.set(id, current)
    const delta = packetDelta(before?.get(id), current)
    if (delta) {
      missing += delta.lost
      total += delta.total
    }
  }
  const pair = byId.get(selected) ?? nominated
  const ends = pair ? [byId.get(pair.localCandidateId), byId.get(pair.remoteCandidateId)] : []
  const types = ends.map(end => end?.candidateType).filter(t => typeof t === 'string')
  const reading: LinkReading = {
    ping: ms(pair?.currentRoundTripTime) ?? far,
    jitter,
    lost,
    received,
    relayed: types.length ? types.includes('relay') : null,
  }
  return { reading, tracks, loss: percent(missing, total) }
}

export function readLink(report: Iterable<unknown>): LinkReading {
  return connection(report).reading
}

const percent = (lost: number, total: number) =>
  total > 0 ? Math.round((lost / total) * 1000) / 10 : null

function packetDelta(before: Counters | null | undefined, now: Counters) {
  if (now.lost === null || now.received === null) return null
  const lost = now.lost - (before?.lost ?? 0)
  const received = now.received - (before?.received ?? 0)
  if (lost < 0 || received < 0) return null
  return { lost, total: lost + received }
}

// The share of audio packets lost between two readings of one connection, in percent; null
// when nothing was counted in between.
export const lossBetween = (before: LinkReading | null, now: LinkReading): number | null => {
  const delta = packetDelta(before, now)
  return delta && percent(delta.lost, delta.total)
}

// Round trips kept for the usual one and the chart.
export const PING_HISTORY = 30
// How far above the usual round trip a reading may be, in ms, for four, three and two bars.
const STEPS = [70, 160, 300] as const

export type SignalBars = 1 | 2 | 3 | 4
export type SignalTone = 'good' | 'fair' | 'poor' | 'bad'
export interface Signal {
  bars: SignalBars
  tone: SignalTone
  // The usual round trip the reading was held against.
  usual: number
}

const median = (values: number[]): number | null => {
  if (!values.length) return null
  const sorted = [...values].sort((a, b) => a - b)
  const mid = Math.floor(sorted.length / 2)
  return sorted.length % 2 ? sorted[mid] : Math.round((sorted[mid - 1] + sorted[mid]) / 2)
}

// The signal of a round trip `ping` after the earlier ones in `history`; null before the first
// reading.
export function signalOf(ping: number | null, history: readonly number[] = []): Signal | null {
  if (ping === null) return null
  const usual = median(history.slice(-PING_HISTORY).filter(p => p > 0)) ?? ping
  const over = Math.max(0, ping - usual)
  if (over < STEPS[0]) return { bars: 4, tone: 'good', usual }
  if (over < STEPS[1]) return { bars: 3, tone: 'fair', usual }
  if (over < STEPS[2]) return { bars: 2, tone: 'poor', usual }
  return { bars: 1, tone: 'bad', usual }
}

// One connection of the call as its details show it.
export interface LinkView {
  // Whose connection it is: a person, or null for the media server's.
  who: string | null
  ping: number | null
  jitter: number | null
  // Percent of audio packets lost since the reading before.
  loss: number | null
  relayed: boolean | null
}

// The call as a whole: its slowest round trip, its worst jitter and loss.
export interface CallReading {
  ping: number | null
  jitter: number | null
  loss: number | null
  links: LinkView[]
}

const worst = (values: (number | null)[]): number | null => {
  const known = values.filter((v): v is number => v !== null)
  return known.length ? Math.max(...known) : null
}

export const callReading = (links: LinkView[]): CallReading => ({
  ping: worst(links.map(l => l.ping)),
  jitter: worst(links.map(l => l.jitter)),
  loss: worst(links.map(l => l.loss)),
  links,
})

// Reads the connections of a call again and again, keeping what the views need between
// readings: each connection's last counters, and the call's recent round trips.
export class CallMeter {
  private last = new Map<string, Tracks>()
  private pings: number[] = []

  // The reading of the connections `reports` names (a person, or '' for the media server).
  take(reports: [string, Iterable<unknown>][]): CallReading {
    const next = new Map<string, Tracks>()
    const links = reports.map(([who, report]): LinkView => {
      const { reading: now, tracks, loss } = connection(report, this.last.get(who))
      next.set(who, tracks)
      return {
        who: who === '' ? null : who,
        ping: now.ping,
        jitter: now.jitter,
        loss,
        relayed: now.relayed,
      }
    })
    this.last = next
    const reading = callReading(links)
    if (reading.ping !== null) this.pings = [...this.pings, reading.ping].slice(-PING_HISTORY)
    return reading
  }

  // The call's recent round trips, oldest first.
  history(): readonly number[] {
    return this.pings
  }

  // The signal of the call's last round trip against the ones before it.
  signal(): Signal | null {
    const ping = this.pings.at(-1) ?? null
    return signalOf(ping, this.pings.slice(0, -1))
  }
}
