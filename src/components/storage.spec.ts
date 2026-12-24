import { afterEach, describe, it, expect, vi } from 'vitest'
import { readStored, writeStored } from './storage'

function fakeStorage(initial: Record<string, string> = {}) {
  const data = new Map(Object.entries(initial))
  return {
    data,
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => void data.set(key, value),
  }
}

describe('stored view preferences', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('reads back what was stored', () => {
    const storage = fakeStorage()
    vi.stubGlobal('localStorage', storage)
    expect(readStored('tba.key')).toBeNull()
    expect(writeStored('tba.key', 'value')).toBe(true)
    expect(readStored('tba.key')).toBe('value')
    expect(storage.data.get('tba.key')).toBe('value')
  })

  it('reads nothing and reports the failed write when the storage throws', () => {
    const blocked = () => {
      throw new Error('SecurityError')
    }
    vi.stubGlobal('localStorage', { getItem: blocked, setItem: blocked })
    expect(readStored('tba.key')).toBeNull()
    expect(writeStored('tba.key', 'value')).toBe(false)
  })

  it('reads nothing and reports the failed write without a storage at all', () => {
    vi.stubGlobal('localStorage', undefined)
    expect(readStored('tba.key')).toBeNull()
    expect(writeStored('tba.key', 'value')).toBe(false)
  })
})
