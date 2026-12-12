import { describe, expect, test } from 'bun:test'
import { CallMeter, lossBetween, NO_READING, readLink, signalOf } from '../voice_stats'

// A connection's report: its selected pair, both candidates, and the audio it receives.
const report = (
  o: {
    rtt?: number
    far?: number
    jitter?: number
    lost?: number
    received?: number
    local?: string
    remote?: string
    selected?: boolean
  } = {}
) => [
  { id: 'T', type: 'transport', ...(o.selected === false ? {} : { selectedCandidatePairId: 'P' }) },
  {
    id: 'P',
    type: 'candidate-pair',
    nominated: true,
    state: 'succeeded',
    localCandidateId: 'L',
    remoteCandidateId: 'R',
    ...(o.rtt === undefined ? {} : { currentRoundTripTime: o.rtt }),
  },
  { id: 'L', type: 'local-candidate', candidateType: o.local ?? 'host' },
  { id: 'R', type: 'remote-candidate', candidateType: o.remote ?? 'srflx' },
  ...(o.far === undefined
    ? []
    : [{ id: 'F', type: 'remote-inbound-rtp', kind: 'audio', roundTripTime: o.far }]),
  {
    id: 'A',
    type: 'inbound-rtp',
    kind: 'audio',
    ...(o.jitter === undefined ? {} : { jitter: o.jitter }),
    packetsLost: o.lost ?? 0,
    packetsReceived: o.received ?? 0,
  },
  { id: 'V', type: 'inbound-rtp', kind: 'video', jitter: 9, packetsLost: 999, packetsReceived: 1 },
]

describe('reading a connection', () => {
  test("the round trip is the selected pair's, jitter and loss the received audio's", () => {
    expect(readLink(report({ rtt: 0.0234, jitter: 0.004, lost: 3, received: 97 }))).toEqual({
      ping: 23,
      jitter: 4,
      lost: 3,
      received: 97,
      relayed: false,
    })
  })

  test('without a round trip on the pair, what the other side reports counts', () => {
    expect(readLink(report({ far: 0.11 })).ping).toBe(110)
    expect(readLink(report({ rtt: 0.05, far: 0.11 })).ping).toBe(50)
    expect(readLink(report({ rtt: 0.05, selected: false })).ping).toBe(50)
    expect(readLink(report()).ping).toBeNull()
  })

  test('a relay candidate on either side marks the connection relayed', () => {
    expect(readLink(report({ local: 'relay' })).relayed).toBe(true)
    expect(readLink(report({ remote: 'relay' })).relayed).toBe(true)
    expect(readLink(report({ local: 'srflx', remote: 'prflx' })).relayed).toBe(false)
  })

  test('an empty report and odd values read as unknown', () => {
    expect(readLink([])).toEqual(NO_READING)
    expect(readLink([null, 7, 'x'])).toEqual(NO_READING)
    expect(readLink(report({ rtt: Number.NaN, jitter: -1 }))).toMatchObject({
      ping: null,
      jitter: null,
    })
  })
})

describe('loss between two readings', () => {
  const at = (lost: number, received: number) => ({ ...NO_READING, lost, received })
  test('is the share lost of what was sent in between', () => {
    expect(lossBetween(null, at(5, 95))).toBe(5)
    expect(lossBetween(at(5, 95), at(6, 194))).toBe(1)
    expect(lossBetween(at(5, 95), at(5, 195))).toBe(0)
  })

  test('nothing counted, or counters that went back, is unknown', () => {
    expect(lossBetween(at(5, 95), at(5, 95))).toBeNull()
    expect(lossBetween(at(5, 95), at(0, 10))).toBeNull()
    expect(lossBetween(null, NO_READING)).toBeNull()
  })
})

describe('the signal', () => {
  test('there is none before the first round trip', () => {
    expect(signalOf(null)).toBeNull()
    expect(signalOf(null, [20, 30])).toBeNull()
  })

  test('a steady round trip is four bars however long it is', () => {
    expect(signalOf(20)).toEqual({ bars: 4, tone: 'good', usual: 20 })
    expect(signalOf(260, [250, 255, 260])).toEqual({ bars: 4, tone: 'good', usual: 255 })
  })

  test('bars fall as the round trip rises above the usual one', () => {
    const usual = [40, 42, 38, 40]
    expect(signalOf(109, usual)?.bars).toBe(4)
    expect(signalOf(110, usual)).toEqual({ bars: 3, tone: 'fair', usual: 40 })
    expect(signalOf(200, usual)).toEqual({ bars: 2, tone: 'poor', usual: 40 })
    expect(signalOf(340, usual)).toEqual({ bars: 1, tone: 'bad', usual: 40 })
  })

  test('the usual round trip is the median of the last thirty', () => {
    const old = Array.from({ length: 40 }, () => 500)
    const recent = Array.from({ length: 30 }, () => 30)
    expect(signalOf(35, [...old, ...recent])?.usual).toBe(30)
    expect(signalOf(35, [0, -4, 30, 40])?.usual).toBe(35)
  })
})

describe('a call meter', () => {
  test('reads every connection, the call by its worst, and loss since the reading before', () => {
    const meter = new CallMeter()
    const first = meter.take([
      ['bob', report({ rtt: 0.02, jitter: 0.002, lost: 0, received: 100 })],
      ['', report({ rtt: 0.08, jitter: 0.01, lost: 10, received: 90, local: 'relay' })],
    ])
    expect(first).toEqual({
      ping: 80,
      jitter: 10,
      loss: 10,
      links: [
        { who: 'bob', ping: 20, jitter: 2, loss: 0, relayed: false },
        { who: null, ping: 80, jitter: 10, loss: 10, relayed: true },
      ],
    })
    const next = meter.take([['bob', report({ rtt: 0.03, lost: 2, received: 198 })]])
    expect(next.links).toEqual([{ who: 'bob', ping: 30, jitter: null, loss: 2, relayed: false }])
    expect(meter.history()).toEqual([80, 30])
    // A connection that went starts over when it comes back.
    meter.take([])
    expect(meter.take([['', report({ lost: 10, received: 90 })]]).links[0].loss).toBe(10)
  })

  test('its signal holds the last round trip against the ones before', () => {
    const meter = new CallMeter()
    expect(meter.signal()).toBeNull()
    for (const rtt of [0.04, 0.04, 0.04]) meter.take([['bob', report({ rtt })]])
    expect(meter.signal()).toEqual({ bars: 4, tone: 'good', usual: 40 })
    meter.take([['bob', report({ rtt: 0.25 })]])
    expect(meter.signal()).toEqual({ bars: 2, tone: 'poor', usual: 40 })
    meter.take([['bob', report()]])
    expect(meter.history()).toEqual([40, 40, 40, 250])
  })
})

test('a relay reports all audio tracks and retiring one keeps the others’ loss deltas', () => {
  const audio = (id: string, lost: number, received: number, jitter: number) => ({
    id,
    kind: 'audio',
    type: 'inbound-rtp',
    packetsLost: lost,
    packetsReceived: received,
    jitter,
  })
  const meter = new CallMeter()
  const jo = audio('jo', 4, 96, 0.003)
  const lee = audio('lee', 1, 99, 0.008)
  expect(readLink([jo, lee])).toMatchObject({ lost: 5, received: 195, jitter: 8 })
  expect(meter.take([['', [jo, lee]]])).toMatchObject({ loss: 2.5, jitter: 8 })
  const next = meter.take([['', [audio('lee', 2, 108, 0.001)]]])
  expect(next).toMatchObject({ loss: 10, jitter: 1 })
})
