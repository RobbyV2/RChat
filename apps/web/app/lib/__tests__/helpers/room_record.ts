import { afterAll } from 'bun:test'
import { writeFileSync } from 'node:fs'
import { toStored } from '../../p2p/acl/summary'
import { LocalHost } from '../../p2p/resolve_host'

// With RECORD_ROOMS set (a file path), every in-thread evaluator host of the run records its
// requests and replies, in the stored form, and the file gets them all after each test file:
// `RECORD_ROOMS=/path bun test --preload ./app/lib/__tests__/helpers/room_record.ts <suites>`.

const path = process.env.RECORD_ROOMS
if (path) {
  const sessions = new Map<object, unknown[]>()
  const proto = LocalHost.prototype as unknown as {
    dispatch: (this: object, m: unknown) => Promise<unknown>
    drop: (this: object, room: string) => void
  }
  const dispatch = proto.dispatch
  const drop = proto.drop
  proto.drop = function (this: object, room: string) {
    drop.call(this, room)
    sessions.get(this)?.push([{ op: 'drop', room }, null])
  }
  proto.dispatch = async function (this: object, m: unknown) {
    const asked = JSON.parse(JSON.stringify(toStored(m))) as unknown
    const out = await dispatch.call(this, m)
    let s = sessions.get(this)
    if (!s) {
      sessions.set(this, (s = []))
    }
    s.push([asked, JSON.parse(JSON.stringify(toStored(out) ?? null)) as unknown])
    return out
  }
  afterAll(() => writeFileSync(path, JSON.stringify([...sessions.values()])))
}
