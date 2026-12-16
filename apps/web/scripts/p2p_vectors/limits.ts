// The device limits of p2p/limits.ts: what a value of a name is cut to, and the limits a device
// runs under for a set of values from its instance.
import { fit, flatLocal, LOCAL, localDefaults, START_ONLY, WHOLE } from '../../app/lib/p2p/limits'

const FITS: [string, unknown][] = [
  ['session.pingMs', 20_000],
  ['session.pingMs', 1],
  ['session.pingMs', 1e12],
  ['session.pingMs', 20_000.5],
  ['session.pingMs', '20000'],
  ['session.pingMs', null],
  ['session.pingMs', Number.NaN],
  ['session.nope', 5],
  ['nope', 5],
  ['__proto__', 5],
  ['acl.raceGrowth', 1.5],
  ['acl.raceGrowth', 100],
  ['cache.chunk', 4096],
]

// Values an instance could send: within range, out of range, unknown names, and ones that
// break a refresh rule (a refresh interval too long for its expiry).
const INSTANCES: [string, Record<string, unknown>][] = [
  ['nothing', {}],
  ['values in range', { 'session.pingMs': 10_000, 'session.deadMs': 40_000, 'dag.heads': 20 }],
  ['values out of range', { 'session.strikes': 1, 'session.frameBurst': 1e9 }],
  ['a name the registry does not have', { 'session.future': 3, 'dag.heads': 30 }],
  ['a fraction where whole numbers go', { 'dag.heads': 20.5 }],
  ['a ping too long for the dead time', { 'session.pingMs': 60_000 }],
  ['a ping at half the dead time', { 'session.pingMs': 30_000 }],
  ['a ping and a dead time that fit', { 'session.pingMs': 60_000, 'session.deadMs': 120_000 }],
  ['a typing relay too long for its expiry', { 'gossip.typingRelayMs': 1e9 }],
  ['a voice gap at its bound', { 'voice.gapMs': 1e9 }],
  [
    'a presence refresh too long, beside a value that stays',
    { 'gossip.presenceMs': 1e9, 'dag.heads': 40 },
  ],
]

export const limitsVectors = () => {
  const defaults = flatLocal(LOCAL)
  return {
    v: 1,
    names: Object.keys(defaults).length,
    whole: [...WHOLE].sort().length,
    start_only: [...START_ONLY].sort(),
    fits: FITS.map(([name, value]) => ({
      name,
      value: typeof value === 'number' && !Number.isFinite(value) ? { nan: true } : { is: value },
      fit: fit(name, value),
    })),
    // The limits that differ from the defaults under each set of values.
    instances: INSTANCES.map(([name, values]) => {
      const local = flatLocal(localDefaults(values as Record<string, number>))
      return {
        name,
        values,
        changed: Object.fromEntries(Object.entries(local).filter(([k, v]) => defaults[k] !== v)),
      }
    }),
  }
}
