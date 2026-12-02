import { readFileSync } from 'node:fs'
import { AUTOMATION_MODULE, type AutomationModule, ready, unload } from '../../automation'
import { built } from './perms'

export const automationWasm = async (): Promise<AutomationModule> => {
  const mod = (await import(built(`${AUTOMATION_MODULE}.js`))) as AutomationModule & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  mod.initSync({ module: readFileSync(built(`${AUTOMATION_MODULE}_bg.wasm`)) })
  return mod
}

export const automationJs = async (): Promise<AutomationModule> =>
  (await import(built(`${AUTOMATION_MODULE}_js.js`))) as AutomationModule

// Loads the automation rules for a test file, through WebAssembly unless `build` says otherwise.
export const loadAutomation = async (build: () => Promise<AutomationModule> = automationWasm) => {
  unload()
  await ready(build)
}
