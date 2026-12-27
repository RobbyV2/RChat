// Meshtastic firmware, StreamAPI.h: start bytes, 16-bit big-endian payload
// length, then one protobuf. Console output can appear between messages.
import { BinaryWriter, WireType } from '@bufbuild/protobuf/wire'

const FIRST = 0x94
const SECOND = 0xc3
const MAX = 512

// Local serial query only: ToRadio.want_config_id (3).
export function configRequest(id: number) {
  if (!Number.isInteger(id) || id <= 0 || id > 0xffffffff)
    throw new Error('Invalid configuration request.')
  const body = new BinaryWriter().tag(3, WireType.Varint).uint32(id).finish()
  return Uint8Array.of(FIRST, SECOND, 0, body.length, ...body)
}

// An explicit listen can be paused for a fresh configuration check. Web
// Serial cancel() closes the stream, so retain one outstanding read and
// any partial packet for the next operation on this port.
export class SerialInput {
  private pending?: Promise<ReadableStreamReadResult<Uint8Array>>
  private frames = new SerialFrames()
  private bytes: Uint8Array = new Uint8Array()
  private at = 0

  constructor(private readonly reader: ReadableStreamDefaultReader<Uint8Array>) {}

  async next(signal: AbortSignal) {
    for (;;) {
      signal.throwIfAborted()
      while (this.at < this.bytes.length) {
        const frame = this.frames.byte(this.bytes[this.at++])
        if (frame) return frame
      }
      this.pending ??= this.reader.read()
      let stop: (() => void) | undefined
      try {
        const stopped = new Promise<never>((_, reject) => {
          stop = () => reject(signal.reason)
          signal.addEventListener('abort', stop, { once: true })
        })
        const chunk = await Promise.race([this.pending, stopped])
        signal.throwIfAborted()
        this.pending = undefined
        if (chunk.done || !chunk.value.length)
          throw new Error('The Meshtastic node was disconnected.')
        this.bytes.fill(0)
        this.bytes = chunk.value
        this.at = 0
      } finally {
        if (stop) signal.removeEventListener('abort', stop)
      }
    }
  }

  clear() {
    this.frames.clear()
    this.bytes.fill(0)
  }
}

// One reusable frame buffer. The view passed to the caller is valid only
// until the next byte. Do not retain the whole config or node database.
export class SerialFrames {
  private readonly buffer = new Uint8Array(MAX)
  private size = 0
  private at = -4
  private skipped = 0

  byte(value: number): Uint8Array | undefined {
    if (this.at < 0 && ++this.skipped > 4096 + 4)
      throw new Error('The Meshtastic stream lost its framing.')
    switch (this.at) {
      case -4:
        if (value === FIRST) this.at++
        break
      case -3:
        this.at = value === SECOND ? -2 : value === FIRST ? -3 : -4
        break
      case -2:
        this.size = value << 8
        this.at++
        break
      case -1:
        this.size |= value
        if (!this.size || this.size > MAX) throw new Error('Invalid Meshtastic record size.')
        this.at = 0
        this.skipped = 0
        break
      default:
        this.buffer[this.at++] = value
        if (this.at === this.size) {
          this.at = -4
          return this.buffer.subarray(0, this.size)
        }
    }
  }

  clear() {
    this.buffer.fill(0)
    this.at = -4
    this.skipped = 0
  }
}
