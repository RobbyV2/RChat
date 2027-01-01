import binaryen from 'binaryen'

// The same rchat-1 module and signed archive run in both clients. Change
// the first ASCII byte of a non-empty input to the selected initial.
export function moduleBytes(initial: number) {
  const module = binaryen.parseText(`(module
    (memory (export "memory") 1 2)
    (func (export "rchat_plugin_abi") (result i32) (i32.const 1))
    (func (export "rchat_alloc") (param i32) (result i32) (i32.const 128))
    (func (export "rchat_on_message") (param i32 i32) (result i64)
      (i32.store8 (local.get 0) (i32.const ${initial}))
      (i64.or (i64.shl (i64.extend_i32_u (local.get 0)) (i64.const 32)) (i64.extend_i32_u (local.get 1))))
  )`)
  try {
    return module.emitBinary()
  } finally {
    module.dispose()
  }
}
