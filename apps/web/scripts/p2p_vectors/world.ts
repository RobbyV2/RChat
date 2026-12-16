// A P2P server made of real signed events with fixed keys, for the areas that need one.
import { keyId } from '../../app/lib/p2p/keys'
import { b64u } from '../../app/lib/p2p/canonical'
import { ServerWorld, type Who } from '../../app/lib/__tests__/p2p_server_world'
import type { Agreed } from '../../app/lib/p2p/limits'
import { bytesOfName, key } from './fixed'

export const CH = b64u(bytesOfName('channel general', 8))

export class FixedWorld extends ServerWorld {
  override who(name: string): Who {
    let w = this.people.get(name)
    if (!w) {
      const ik = key(`ik ${name}`)
      const dk = key(`dk ${name} 1`)
      w = { name, ik, dk, a: keyId(ik.pk), dev: keyId(dk.pk) }
      this.people.set(name, w)
    }
    return w
  }

  override device(name: string, as: string): Who {
    const w = this.who(name)
    const dk = key(`dk ${as}`)
    const d = { ...w, name: as, dk, dev: keyId(dk.pk) }
    this.people.set(as, d)
    return d
  }
}

// A server of `rules` whose first owner is `owner`.
export const fixedWorld = (
  owner: string,
  rules: number,
  extra: Record<string, unknown> & { coOwners?: string[] } = {},
  agreed?: Agreed
): FixedWorld =>
  FixedWorld.create(
    owner,
    { rules, nonce: b64u(bytesOfName(`nonce ${owner} ${rules}`, 16)), ...extra },
    agreed
  )
