import { reason, Refused, refusal } from './refusal'

export const VOICE_USER_LIMIT_MAX = 10_000
export const VOICE_CHANNEL_FULL = 'This channel is full'

export const validVoiceLimit = (value: unknown, max = VOICE_USER_LIMIT_MAX): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value <= max

export const voiceLimitReached = (count: number, limit: number) => limit > 0 && count >= limit

export const voiceLimitProblem = (limit: number, max: number) =>
  validVoiceLimit(limit, max) ? null : `Enter a whole number from 0 to ${max}.`

export const voiceChannelFull = () =>
  new Refused(refusal(VOICE_CHANNEL_FULL, reason('capacity', { control: 'voice_channel' })))
