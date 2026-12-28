// The complete file set for Transformers.js Whisper q8. Pin the revisions, lengths and
// SHA-256 digests so a changed upstream file can never enter the local model cache.
export interface ModelFile {
  path: string
  bytes: number
  sha256: string
}

const file = (path: string, bytes: number, sha256: string): ModelFile => ({ path, bytes, sha256 })

const shared = [
  file(
    'preprocessor_config.json',
    339,
    'a6a76d28c93edb273669eb9e0b0636a2bddbb1272c3261e47b7ca6dfdbac1b8d'
  ),
  file(
    'tokenizer.json',
    2480466,
    '27fc476bfe7f17299480be2273fc0608e4d5a99aba2ab5dec5374b4482d1a566'
  ),
  file(
    'tokenizer_config.json',
    282683,
    '2a4c4281cf9f51ac6ccc406fdc711a087afe6530f671fa7b80953edc498275ce'
  ),
]

const models = [
  {
    id: 'Xenova/whisper-tiny',
    label: 'Whisper Tiny (multilingual)',
    revision: '5332fcc35e32a33b86612b9a57a89be7906102b1',
    files: [
      ...shared,
      file('config.json', 2248, '2b2e4e519084e0ea028b19b153f95202735a971870d6844aa26e559edd292e94'),
      file(
        'generation_config.json',
        3716,
        '68ac791fcb4999461a313472125042934656240ba1cba7d1c2627fcbb19ac24c'
      ),
      file(
        'onnx/encoder_model_quantized.onnx',
        10124910,
        'fd9d995b9dcb0520f0dbf6cf68651af639fc385f594d9d876e69ca2802dc438e'
      ),
      file(
        'onnx/decoder_model_merged_quantized.onnx',
        30727765,
        '6c0c125986b007d2e3734bec84c18bda0152071b90b87fadac6d7764499927a0'
      ),
    ],
  },
  {
    id: 'Xenova/whisper-base',
    label: 'Whisper Base (multilingual)',
    revision: '64da57285918e20ea79ea5c88eed7197933abaa8',
    files: [
      ...shared,
      file('config.json', 2248, 'd1d347fdb422e6347c2f843a90d375aa67ea3f4b3e20d2c3075f9a9f6243685b'),
      file(
        'generation_config.json',
        3776,
        '3bba359e33fdd6dc1c10f71846a477d339b0242f462f70ea1dd73274caa38d05'
      ),
      file(
        'onnx/encoder_model_quantized.onnx',
        23200850,
        '3e345e977b55620a37c0c2b2af0644e019afdfad562dcf71eb929bb7274285f9'
      ),
      file(
        'onnx/decoder_model_merged_quantized.onnx',
        53707539,
        'a6beb6baabb66f00b6a686d828c95ffca6146d51900cbad0266cad38f64cf861'
      ),
    ],
  },
].map(model => ({
  ...model,
  bytes: model.files.reduce((sum, f) => sum + f.bytes, 0),
}))

export type LocalModel = (typeof models)[number]
export const LOCAL_MODELS: readonly { id: string; label: string; bytes: number }[] = models.map(
  ({ id, label, bytes }) => ({ id, label, bytes })
)

export function localModel(id: string): LocalModel {
  const model = models.find(m => m.id === id)
  if (!model) throw new Error('Choose an available Whisper model.')
  return model
}
