import { expect, test } from 'bun:test'
import { mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { copyNoiseAssets, NOISE_FILES, noisePackage } from '../apps/web/noise_assets.mjs'

test('the models of a package build are copied under the names the app serves', () => {
  const work = mkdtempSync(join(tmpdir(), 'noise-'))
  try {
    const from = join(work, 'dist')
    for (const [source] of NOISE_FILES) {
      mkdirSync(dirname(join(from, source)), { recursive: true })
      writeFileSync(join(from, source), source)
    }
    const to = join(work, 'public', 'noise')
    expect(copyNoiseAssets(to, from)).toBe(true)
    expect(readdirSync(to).sort()).toEqual(NOISE_FILES.map(([, name]) => name).sort())
    expect(readFileSync(join(to, 'rnnoise.js'), 'utf8')).toBe('rnnoise/workletProcessor.js')
    expect(copyNoiseAssets(to, from)).toBe(true)
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
})

test('without the package nothing is copied', () => {
  const work = mkdtempSync(join(tmpdir(), 'noise-'))
  try {
    expect(copyNoiseAssets(join(work, 'noise'), null)).toBe(false)
    expect(readdirSync(work)).toEqual([])
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
})

test('the installed package has every file the app copies', () => {
  const from = noisePackage()
  if (from === null) return
  for (const [source] of NOISE_FILES) expect(readFileSync(join(from, source)).length > 0).toBe(true)
})
