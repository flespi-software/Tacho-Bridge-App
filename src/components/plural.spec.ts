import { describe, it, expect } from 'vitest'
import { plural } from './plural'

describe('plural', () => {
  it('adds an s to every count but one', () => {
    expect(plural(1, 'card')).toBe('1 card')
    expect(plural(0, 'card')).toBe('0 cards')
    expect(plural(3, 'card')).toBe('3 cards')
  })

  it('takes the plural form it is given', () => {
    expect(plural(1, 'entry', 'entries')).toBe('1 entry')
    expect(plural(2, 'entry', 'entries')).toBe('2 entries')
  })
})
