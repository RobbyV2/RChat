import { captureId, MediaWatch, readSources } from '../media_watch'
import { describe, expect, test } from 'bun:test'
import {
  CandidateQueue,
  CANDIDATES_MAX,
  NegotiationSteps,
  descriptionAction,
  JoinTracker,
  mergeStatus,
  statusOf,
  mayOffer,
  newSid,
  sameScope,
  setOutputTrack,
  Serial,
  sidAction,
  slotLayout,
} from '../negotiation'

describe('signal scope', () => {
  test('matches only the session it was sent for', () => {
    expect(sameScope({ channelId: 3 }, { channelId: 3, dmId: null })).toBe(true)
    expect(sameScope({ channelId: 3 }, { channelId: 4, dmId: null })).toBe(false)
    expect(sameScope({ dmId: 7 }, { channelId: null, dmId: 7 })).toBe(true)
    expect(sameScope({ dmId: 7 }, { channelId: 7, dmId: null })).toBe(false)
    expect(sameScope({ channelId: 3 }, { channelId: 3, dmId: 3 })).toBe(false)
    expect(sameScope(null, { channelId: 3 })).toBe(false)
  })
})

describe('description handling', () => {
  const st = (polite: boolean, signalingState: RTCSignalingState, makingOffer = false) => ({
    polite,
    makingOffer,
    negotiated: true,
    signalingState,
  })

  test('an offer in stable state is applied by either side', () => {
    expect(descriptionAction('offer', st(true, 'stable'))).toBe('apply')
    expect(descriptionAction('offer', st(false, 'stable'))).toBe('apply')
  })

  test('glare: impolite ignores, polite applies', () => {
    expect(descriptionAction('offer', st(false, 'have-local-offer'))).toBe('ignore')
    expect(descriptionAction('offer', st(true, 'have-local-offer'))).toBe('apply')
    expect(descriptionAction('offer', st(false, 'stable', true))).toBe('ignore')
    expect(descriptionAction('offer', st(true, 'stable', true))).toBe('apply')
  })

  test('the impolite side ignores offers until its own first one is answered', () => {
    const fresh = (polite: boolean) => ({ ...st(polite, 'stable'), negotiated: false })
    expect(descriptionAction('offer', fresh(false))).toBe('ignore')
    expect(descriptionAction('offer', fresh(true))).toBe('apply')
  })

  test('answers only land on a pending offer', () => {
    expect(descriptionAction('answer', st(false, 'have-local-offer'))).toBe('apply')
    expect(descriptionAction('answer', st(true, 'stable'))).toBe('stale')
    expect(descriptionAction('answer', st(true, 'have-remote-offer'))).toBe('stale')
    expect(descriptionAction('rollback', st(true, 'stable'))).toBe('stale')
  })
})

describe('first offer', () => {
  test('the polite side never makes the first offer', () => {
    expect(mayOffer(false, false)).toBe(true)
    expect(mayOffer(true, false)).toBe(false)
    expect(mayOffer(true, true)).toBe(true)
  })
})

describe('candidate queue', () => {
  test('holds candidates until the remote description is set', () => {
    const q = new CandidateQueue<string>()
    expect(q.accept('a', { hasRemote: false, ignoring: false })).toBe('hold')
    expect(q.accept('b', { hasRemote: false, ignoring: false })).toBe('hold')
    expect(q.size).toBe(2)
    expect(q.drain()).toEqual(['a', 'b'])
    expect(q.drain()).toEqual([])
    expect(q.accept('c', { hasRemote: true, ignoring: false })).toBe('add')
    expect(q.size).toBe(0)
  })

  test('refuses excess candidates, then opens space for a new negotiation', () => {
    const q = new CandidateQueue<number>()
    const initial = { hasRemote: false, ignoring: false }
    for (let i = 0; i < CANDIDATES_MAX; i++) expect(q.accept(i, initial)).toBe('hold')
    expect(q.accept(999, initial)).toBe('drop')
    expect(q.drain()).toEqual(Array.from({ length: CANDIDATES_MAX }, (_, i) => i))
    expect(q.accept(1000, initial)).toBe('hold')
  })

  test('drops candidates of an ignored offer', () => {
    const q = new CandidateQueue<string>()
    expect(q.accept('a', { hasRemote: false, ignoring: true })).toBe('drop')
    expect(q.size).toBe(0)
    expect(q.accept('b', { hasRemote: true, ignoring: true })).toBe('add')
  })
})

describe('negotiation backlog', () => {
  test('a full candidate queue leaves room for descriptions, consent and local work', async () => {
    const steps = new NegotiationSteps()
    let release = () => {}
    const gate = new Promise<void>(r => (release = r))
    const seen: string[] = []
    const first = steps.run(() => gate)
    const mark = (word: string) => async () => {
      seen.push(word)
    }
    const candidates = Array.from({ length: CANDIDATES_MAX + 5 }, () =>
      steps.receive('candidate', mark('ice'))
    )
    const offers = Array.from({ length: 20 }, () => steps.receive('description', mark('offer')))
    let consent = 'start'
    const watch = () =>
      steps.applyWatch(async () => {
        seen.push(consent)
      })
    const queued = watch()
    consent = 'stop'
    const changed = watch()
    const local = steps.run(mark('mute'))
    release()
    await Promise.all([first, ...candidates, ...offers, queued, changed, local])
    expect(seen.slice(CANDIDATES_MAX)).toEqual(['offer', 'offer', 'offer', 'offer', 'stop', 'mute'])
    await steps.receive('candidate', mark('ice'))
    expect(seen.at(-1)).toBe('ice')
  })

  test('consent can change while a sender is switching', async () => {
    const steps = new NegotiationSteps()
    let release = () => {}
    const gate = new Promise<void>(r => (release = r))
    let sent = false
    const first = steps.applyWatch(async () => {
      await gate
      sent = true
    })
    await Promise.resolve()
    const second = steps.applyWatch(async () => {
      sent = false
    })
    release()
    await Promise.all([first, second])
    expect(sent).toBe(false)
  })
})

describe('serial steps', () => {
  test('a later step waits for an earlier slow one', async () => {
    const s = new Serial()
    const log: string[] = []
    let release = () => {}
    const gate = new Promise<void>(r => (release = r))
    const first = s.run(async () => {
      log.push('offer start')
      await gate
      log.push('offer done')
    })
    const second = s.run(async () => {
      log.push('remote offer')
    })
    await Promise.resolve()
    expect(log).toEqual(['offer start'])
    release()
    await Promise.all([first, second])
    expect(log).toEqual(['offer start', 'offer done', 'remote offer'])
  })

  test('a failing step does not stop the ones after it', async () => {
    const s = new Serial()
    const failed = s.run(() => Promise.reject(new Error('boom')))
    const next = s.run(() => Promise.resolve(2))
    expect(
      await failed.then(
        () => 'ok',
        (e: Error) => e.message
      )
    ).toBe('boom')
    expect(await next).toBe(2)
  })
})

describe('session ids', () => {
  test('are random hex', () => {
    const a = newSid()
    expect(/^[0-9a-f]{16}$/.test(a)).toBe(true)
    expect(a === newSid()).toBe(false)
  })

  test('the first one is adopted, a new one replaces the peer, a retired one is dropped', () => {
    expect(sidAction(undefined, 's1', false)).toBe('accept')
    expect(sidAction('s1', 's1', false)).toBe('accept')
    expect(sidAction('s1', 's2', false)).toBe('replace')
    expect(sidAction('s2', 's1', true)).toBe('drop')
    expect(sidAction(undefined, 's1', true)).toBe('drop')
  })

  test('a legacy peer without ids keeps working, and a switch to or from one replaces', () => {
    expect(sidAction(undefined, undefined, false)).toBe('accept')
    expect(sidAction(null, undefined, false)).toBe('accept')
    expect(sidAction(null, 's1', false)).toBe('replace')
    expect(sidAction('s1', undefined, false)).toBe('replace')
  })
})

describe('slot layout', () => {
  test('a full first offer is read by position', () => {
    expect(slotLayout(['audio', 'audio', 'video', 'video'], false)).toEqual({
      screenAudio: 0,
      mic: 1,
      cam: 2,
      screen: 3,
    })
  })

  test('a legacy connection is read by kind order', () => {
    expect(slotLayout(['audio'], true)).toEqual({ mic: 0 })
    expect(slotLayout(['audio', 'video'], false)).toEqual({ mic: 0, cam: 1 })
    expect(slotLayout(['audio', 'audio', 'video', 'video'], true)).toEqual({
      mic: 0,
      screenAudio: 1,
      cam: 2,
      screen: 3,
    })
  })
})

describe('join tracking', () => {
  test('a quick A -> B -> A ignores the states from the first two joins', () => {
    const j = new JoinTracker()
    j.joined(1, false)
    j.joined(2, false)
    j.joined(1, false)
    expect(j.state(1, true)).toBe('stale')
    expect(j.state(1, false)).toBe('stale')
    expect(j.state(2, true)).toBe('stale')
    expect(j.state(2, false)).toBe('absent')
    expect(j.state(1, true)).toBe('listed')
    expect(j.state(1, false)).toBe('absent')
  })

  test('a state from someone else joining before our switch lands is stale', () => {
    const j = new JoinTracker()
    j.joined(1, false)
    expect(j.state(1, false)).toBe('stale')
    expect(j.state(1, true)).toBe('listed')
    j.joined(2, false)
    j.joined(1, true)
    // carol joined 1 before our switch to 2 was applied
    expect(j.state(1, true)).toBe('stale')
    expect(j.state(1, false)).toBe('stale')
    expect(j.state(1, true)).toBe('listed')
  })

  test('a leave and a quick rejoin wait for both', () => {
    const j = new JoinTracker()
    j.joined(1, false)
    expect(j.state(1, true)).toBe('listed')
    j.left()
    j.joined(1, true)
    expect(j.state(1, true)).toBe('stale')
    expect(j.state(1, false)).toBe('stale')
    expect(j.state(1, true)).toBe('listed')
  })

  test('a slot the server already holds for us counts as listed', () => {
    const j = new JoinTracker()
    j.joined(1, true)
    expect(j.state(1, true)).toBe('listed')
    const k = new JoinTracker()
    k.joined(1, true)
    // the old slot was dropped just before our join landed
    expect(k.state(1, false)).toBe('absent')
    expect(k.state(1, true)).toBe('listed')
  })

  test('a removal by the server is current, and the next join counts again', () => {
    const j = new JoinTracker()
    j.joined(1, false)
    expect(j.state(1, true)).toBe('listed')
    expect(j.state(1, false)).toBe('absent')
    j.joined(1, false)
    expect(j.state(1, false)).toBe('stale')
    expect(j.state(1, true)).toBe('listed')
  })

  test('a refused join does not hold back the next one', () => {
    const j = new JoinTracker()
    j.joined(1, false)
    expect(j.state(1, true)).toBe('listed')
    j.joined(2, false)
    j.refused()
    expect(j.state(1, true)).toBe('listed')
    j.joined(2, false)
    expect(j.state(1, false)).toBe('absent')
    expect(j.state(2, true)).toBe('listed')
    j.reset()
    expect(j.state(2, false)).toBe('absent')
  })

  test('an error that was not a refusal does not confuse it', () => {
    const j = new JoinTracker()
    j.joined(1, false)
    j.refused()
    expect(j.state(1, true)).toBe('listed')
    expect(j.state(1, false)).toBe('absent')
  })
})

describe('status signals', () => {
  test('only the media fields of a payload are status', () => {
    expect(statusOf({ screen: true, sid: 'a', candidate: {} } as never)).toEqual({ screen: true })
    expect(statusOf({ sid: 'a' } as never)).toBe(null)
    expect(statusOf({ muted: false, cam: false })).toEqual({ muted: false, cam: false })
  })

  test('a merge keeps fields the signal leaves out', () => {
    const prev = { muted: true, cam: true, screen: false }
    expect(mergeStatus(prev, { screen: true })).toEqual({ muted: true, cam: true, screen: true })
    expect(mergeStatus(prev, { cam: false, screen: undefined })).toEqual({
      muted: true,
      cam: false,
      screen: false,
    })
  })

  test('an old client never sends screen, so its share stays a camera', () => {
    expect(mergeStatus({}, { muted: false, cam: true })).toEqual({ muted: false, cam: true })
  })
})

describe('p2p slots', () => {
  // A P2P call sends its tracks as one stream in the order mic, screen
  // audio, camera, screen, and reads every connection by kind order.
  test('a new pair maps all four slots', () => {
    expect(slotLayout(['audio', 'audio', 'video', 'video'], true)).toEqual({
      mic: 0,
      screenAudio: 1,
      cam: 2,
      screen: 3,
    })
  })

  test("a legacy peer's two-track call maps to the mic and camera", () => {
    expect(slotLayout(['audio', 'video'], true)).toEqual({ mic: 0, cam: 1 })
    // Answering a two-track offer: the two offered m-lines first, then the
    // tracks it didn't offer, which never get negotiated.
    expect(slotLayout(['audio', 'video', 'audio', 'video'], true)).toEqual({
      mic: 0,
      cam: 1,
      screenAudio: 2,
      screen: 3,
    })
  })
})

describe('camera and screen subscriptions', () => {
  test('a request belongs to the specific capture and viewer', () => {
    const first = new MediaWatch()
    const other = new MediaWatch()
    const captures = { camera: captureId(), screen: captureId() }
    first.accept({ camera: null, screen: captures.screen }, captures)
    expect(first.sends('screen', captures.screen)).toBe(true)
    expect(first.sends('camera', captures.camera)).toBe(false)
    expect(other.sends('screen', captures.screen)).toBe(false)
    expect(first.sends('screen', captureId())).toBe(false)
    expect(readSources({ camera: null, screen: 'bad' })).toBeNull()
    expect(readSources({ camera: null })).toBeNull()
    // A source a newer version adds is left out, not refused.
    expect(readSources({ ...captures, window: captureId() })).toEqual(captures)
  })

  test('a stale Watch button cannot open a replacement capture', () => {
    const viewer = new MediaWatch()
    viewer.offer(true, true)
    const old = viewer.control('screen', () => {
      throw Error('stale request')
    })!
    const change = viewer.control('screen', () => {})!
    change.set(true)
    expect(viewer.viewing('screen')).toBe(true)
    expect(viewer.offer(true, false)).toEqual({ camera: null, screen: null })
    viewer.offer(true, true)
    old.set(true)
    expect(viewer.viewing('screen')).toBe(false)
  })
})

test('withdrawing a track removes its sender when replacement fails', async () => {
  let closed = false
  let removed = false
  const sender = {
    track: {},
    replaceTrack: async () => {
      throw Error('negotiating')
    },
  } as unknown as RTCRtpSender
  const pc = {
    signalingState: 'stable',
    removeTrack(which: RTCRtpSender) {
      removed = which === sender
    },
    close() {
      closed = true
    },
  } as unknown as RTCPeerConnection
  await setOutputTrack(pc, sender, null)
  expect([removed, closed]).toEqual([true, false])
  pc.removeTrack = () => {
    throw Error('sender unavailable')
  }
  expect(await setOutputTrack(pc, sender, null).catch((error: Error) => error.message)).toBe(
    'negotiating'
  )
  expect(closed).toBe(true)
})
