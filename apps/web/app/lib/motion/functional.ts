// Keep the indicator itself when motion stops. A sheet uses the fallback only outside
// MotionHost, where there is no account policy or player.
const spin = 'motion-indicator animate-spin'
const pulse = 'motion-indicator animate-pulse'

export const FUNCTIONAL = {
  spin,
  spinSafe: spin,
  pulse,
  pulseSafe: pulse,
  ring: 'motion-indicator animate-ring',
  ringLate: 'motion-indicator animation-delay-700 animate-ring',
  speak: 'motion-indicator animate-speak',
  countdown: 'motion-indicator motion-countdown animate-notice-time',
  sheetUp: 'motion-safe:animate-sheet-up',
} as const
