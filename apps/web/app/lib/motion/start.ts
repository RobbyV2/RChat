// Starts the engine on this tab's document. Loaded on demand (`host.ts`).
import { time } from '../platform/time'
import { page } from './dom'
import { Engine, type Config } from './engine'
import { tabThrottle } from './throttle'
import { setLive, type Player } from './wire'

export const start = (config: Config): Player => {
  const on = page(document, time())
  let engine: Engine
  try {
    engine = new Engine(config, on, time(), tabThrottle(), {
      set: (plays, blurs) => setLive(plays, blurs),
    })
  } catch (error) {
    on.close()
    on.mark(null, [])
    throw error
  }
  return {
    enter: (el, slot, behind) => engine.enter(el, slot, behind),
    leave: (el, slot, behind) => engine.leave(el, slot, behind),
    change: (el, slot, key) => engine.change(el, slot, key),
    list: (scope, items) => engine.list(scope, items),
    stop() {
      engine.stop()
      on.close()
    },
  }
}
