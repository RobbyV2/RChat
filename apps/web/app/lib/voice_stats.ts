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

// What a connection's stats report says about it. The round trip is the selected candidate
// pair's; without one, what the other side reports about our audio.
export function readLink(report: Iterable<unknown>): LinkReading {
  const stats: Stat[] = []
  for (const entry of report)
    if (typeof entry === 'object' && entry !== null) stats.push(entry as Stat)
  const byId = new Map(stats.map(s => [s.id, s]))
  const transport = stats.find(s => s.type === 'transport' && s.selectedCandidatePairId)
  const pair =
    (transport ? byId.get(transport.selectedCandidatePairId) : undefined) ??
    stats.find(s => s.type === 'candidate-pair' && s.nominated === true && s.state === 'succeeded')
  const far = stats.find(s => s.type === 'remote-inbound-rtp' && s.kind === 'audio')
  const audio = stats.find(s => s.type === 'inbound-rtp' && s.kind === 'audio')
  const ends = pair ? [byId.get(pair.localCandidateId), byId.get(pair.remoteCandidateId)] : []
  const types = ends.map(end => end?.candidateType).filter(t => typeof t === 'string')
  return {
    ping: ms(pair?.currentRoundTripTime) ?? ms(far?.roundTripTime),
    jitter: ms(audio?.jitter),
    lost: num(audio?.packetsLost),
    received: num(audio?.packetsReceived),
    relayed: types.length ? types.includes('relay') : null,
  }
}

// The share of audio packets lost between two readings of one connection, in percent; null
// when nothing was counted in between.
export const lossBetween = (before: LinkReading | null, now: LinkReading): number | null => {
  if (now.lost === null || now.received === null) return null
  const lost = now.lost - (before?.lost ?? 0)
  const received = now.received - (before?.received ?? 0)
  const total = lost + received
  if (total <= 0 || lost < 0 || received < 0) return null
  return Math.round((lost / total) * 1000) / 10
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
  private last = new Map<string, LinkReading>()
  private pings: number[] = []

  // The reading of the connections `reports` names (a person, or '' for the media server).
  take(reports: [string, Iterable<unknown>][]): CallReading {
    const links = reports.map(([who, report]): LinkView => {
      const now = readLink(report)
      const loss = lossBetween(this.last.get(who) ?? null, now)
      this.last.set(who, now)
      return {
        who: who === '' ? null : who,
        ping: now.ping,
        jitter: now.jitter,
        loss,
        relayed: now.relayed,
      }
    })
    for (const who of [...this.last.keys()])
      if (!reports.some(([w]) => w === who)) this.last.delete(who)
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
