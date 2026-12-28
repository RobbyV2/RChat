import { expect, test } from 'bun:test'
import { fromBinary, toBinary } from '@bufbuild/protobuf'
import { readFileSync } from 'node:fs'
import { toValue } from '../api/protobuf'
import {
  AppCallSchema,
  AppLinkPhase,
  AppLinkTransferSchema,
  AppResultSchema,
} from '../fed/gen/rchat/fed/v1/app_data_pb'
import { RelayCommandSchema, RelayEventSchema } from '../fed/gen/rchat/fed/v1/relay_pb'

const vectors: Record<string, string> = JSON.parse(
  readFileSync(
    new URL('../../../../../crates/fed/tests/vectors/payloads.json', import.meta.url),
    'utf8'
  )
)
const bytes = (name: string) => new Uint8Array(Buffer.from(vectors[name]!, 'hex'))

test('federation app request, reply and link data use the Rust wire representation', () => {
  const call = fromBinary(AppCallSchema, bytes('call'))
  expect(call.app).toBe(42n)
  if (call.input.case !== 'write') throw new Error('Expected a write')
  const change = call.input.value.writes[0]?.change
  if (change?.case !== 'update') throw new Error('Expected an update')
  expect(toValue(change.value.values!.document!)).toEqual({
    grade: 0,
    memo: null,
    stamp: 18446744073709551615n,
  })
  expect(toBinary(AppCallSchema, call)).toEqual(bytes('call'))

  const result = fromBinary(AppResultSchema, bytes('reply'))
  expect(result.expiresAt).toBe(1800000000n)
  if (result.data.case !== 'subscribe') throw new Error('Expected a subscription')
  expect(result.data.value.signals[0]?.from).toBe('Алекс')
  expect(toBinary(AppResultSchema, result)).toEqual(bytes('reply'))

  const transfer = fromBinary(AppLinkTransferSchema, bytes('link'))
  expect(transfer.phase).toBe(AppLinkPhase.DATA)
  expect(toValue(transfer.values!.document!)).toEqual({ grade: 12 })
  expect(toBinary(AppLinkTransferSchema, transfer)).toEqual(bytes('link'))
})

test('generated relay types preserve visibility, channel scope and explicit zero', () => {
  const subscribe = fromBinary(RelayCommandSchema, bytes('subscribe'))
  expect(subscribe.msg.value).toMatchObject({ visible: true, revision: 17n })
  const command = fromBinary(RelayCommandSchema, bytes('command'))
  if (command.msg.case !== 'voiceStage') throw new Error('Expected a stage action')
  expect(command.msg.value.channelId).toBe(command.channel)
  expect(command.msg.value.action?.action.case).toBe('mute')
  expect(toBinary(RelayCommandSchema, command)).toEqual(bytes('command'))
  const changed = fromBinary(RelayEventSchema, bytes('changed'))
  expect(changed.event.value).toMatchObject({ head: 235n })
  const presence = fromBinary(RelayEventSchema, bytes('present'))
  expect(presence.event.value).toMatchObject({ server: 'club', onlineCount: 0 })
  const ready = fromBinary(RelayEventSchema, bytes('ready'))
  if (ready.event.case !== 'voiceSfu') throw new Error('Expected a holder voice event')
  expect(ready.event.value.kind.case).toBe('ready')
  expect(toBinary(RelayEventSchema, ready)).toEqual(bytes('ready'))
})
