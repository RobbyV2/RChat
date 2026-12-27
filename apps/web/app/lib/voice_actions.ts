// What the press actions of the voice keys do to a call.

import { client } from './client/client'
import { isUnsupported } from './place/feature'
import { featureAt } from './place/feature'
import { call, type Call } from './place/call'
import { remoteCallAction } from './remote/voice'
import type { PressAction } from './voice_input'
import type { VoiceAct } from './voice_keys'

export const runCallAction = (
  c: Pick<Call, 'toggleMute' | 'toggleDeafen' | 'toggleCamera' | 'leave'>,
  action: PressAction
) => {
  switch (action) {
    case 'toggleMute':
      return c.toggleMute()
    case 'toggleDeafen':
      return c.toggleDeafen()
    case 'toggleCamera':
      return void c.toggleCamera()
    case 'disconnect':
      return c.leave()
  }
}

// The press actions of the call this device is in, through its place's call; null outside one.
export const callAct = (): VoiceAct => {
  const claim = client.calls.current()
  if (!claim) return null
  const remote = remoteCallAction(claim)
  if (remote) return remote
  const here = featureAt(call, claim.place)
  if (isUnsupported(here)) return null
  return action => runCallAction(here, action)
}
