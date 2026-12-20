import { decode } from './api/gen'
import type { OnboardingConfig } from './automation_source'
import type { P2pApp } from './p2p/app/runtime'
import type { FrameOnboarding } from './widgets'
import { joinAnswers, visibleSteps, type QuickAnswers } from './onboarding_steps'
import { time } from './platform/time'
import { roomPath } from './visit/room_visits'

const REQUEST = 'rchat-room-join'
const OFFER = 'rchat-room-answers'
const WAIT = 10 * 60 * 1000
export type RoomDraft = { setup: FrameOnboarding; answers: QuickAnswers }

// A frame's storage is partitioned by the site embedding it. Send a draft only to the new
// app window of this origin, after it has opened this publication. Neither the answers nor
// any peer credentials belong in the address or the embedding page.
export function openRoomJoin(publication: string, setup: FrameOnboarding, answers: QuickAnswers) {
  const origin = location.origin
  const popup = window.open(roomPath(publication), '_blank')
  if (!popup) throw Error('Allow a new tab to finish joining.')
  const stop = () => {
    timeout()
    window.removeEventListener('message', receive)
  }
  const receive = (e: MessageEvent) => {
    if (
      e.origin !== origin ||
      e.source !== popup ||
      e.data?.type !== REQUEST ||
      e.data.publication !== publication
    )
      return
    popup.postMessage({ type: OFFER, publication, setup, answers }, origin)
    stop()
  }
  const timeout = time().after(WAIT, stop)
  window.addEventListener('message', receive)
}

export function roomOffer(publication: string, accept: (draft: RoomDraft) => void) {
  const sender = window.opener as Window | null
  if (!sender) return
  const origin = location.origin
  const receive = (e: MessageEvent) => {
    if (
      e.origin !== origin ||
      e.source !== sender ||
      e.data?.type !== OFFER ||
      e.data.publication !== publication
    )
      return
    const setup = decode.FrameOnboarding.parse(e.data.setup)
    const answers = decode.JoinOnboarding.parse(e.data.answers)
    if (!setup.ok || !answers.ok) return
    const picks = joinAnswers(
      setup.value,
      answers.value.rules_version === setup.value.rules.version,
      answers.value.answers ?? {}
    )
    if (picks) accept({ setup: setup.value, answers: picks })
  }
  window.addEventListener('message', receive)
  sender.postMessage({ type: REQUEST, publication }, origin)
  return () => window.removeEventListener('message', receive)
}

// The P2P join is asynchronous. Wait for the selected identity to receive the signed setup.
// A room edit, stale tab or mismatched identity leaves the ordinary join checklist in place.
const drafts = new WeakMap<P2pApp, RoomDraft>()
export function rememberAnswers(identity: P2pApp, room: string, draft: RoomDraft) {
  if (draft.setup.room !== room) return
  drafts.set(identity, draft)
  time().after(WAIT, () => {
    if (drafts.get(identity) === draft) drafts.delete(identity)
  })
}

export function pendingAnswers(identity: P2pApp, room: string, config: OnboardingConfig) {
  const draft = drafts.get(identity)
  if (!draft || draft.setup.room !== room) return null
  const local = visibleSteps(config)
  const seen = visibleSteps(draft.setup)
  return JSON.stringify(local) === JSON.stringify(seen) ? draft.answers : null
}

export function clearAnswers(identity: P2pApp, room: string) {
  if (drafts.get(identity)?.setup.room === room) drafts.delete(identity)
}
