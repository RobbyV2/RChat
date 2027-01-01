// Inert declarations only. Both exports alias an import. There is no code section.
const word = (s: string) => [s.length, ...Buffer.from(s)]
export const section = (type: number, body: number[]) => [type, body.length, ...body]
export const wasm = Buffer.from([
  0,
  97,
  115,
  109,
  1,
  0,
  0,
  0,
  ...section(1, [1, 96, 0, 0]),
  ...section(2, [
    2,
    ...word('env'),
    ...word('memory'),
    2,
    3,
    1,
    128,
    32,
    ...word('wasi'),
    ...word('thread-spawn'),
    0,
    0,
  ]),
  ...section(7, [2, ...word('_start'), 0, 0, ...word('wasi_thread_start'), 0, 0]),
])

// Two ustar records with empty ar headers, no library members.
export const tar = Buffer.alloc(3072)
for (const [i, name] of ['core', 'std'].entries()) {
  const header = tar.subarray(i * 1024, i * 1024 + 512)
  header.write(`lib/rustlib/wasm32-wasip1/lib/lib${name}-abcd.rlib`)
  header.write('00000000010', 124)
  header.fill(32, 148, 156)
  header[156] = 48
  header.write('ustar', 257)
  const sum = header.reduce((s, b) => s + b, 0)
  header.write(sum.toString(8).padStart(6, '0') + '\0 ', 148)
  tar.write('!<arch>\n', i * 1024 + 512)
}

// Pins for these test vectors are fixed outside the supplied directories.
export const compilerPin = 'f597886a9d52d0463b04ac2d44cb96a331db264432ca9d998597b136ff6d12d4'
export const rootPin = '4148512b98de19390a530149ec1d5ddd6457943f3bb95f8e72ef524af14ce5be'
