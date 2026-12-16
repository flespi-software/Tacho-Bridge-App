import { describe, it, expect } from 'vitest'
import { parseChangelog } from './changelog'

const SAMPLE = [
  '# Changelog',
  '',
  'All notable changes to this project will be documented in this file.',
  '',
  '### [0.5.4] - 2024-10-31',
  '',
  '🆕 Features / Improvements',
  '',
  '- App is added to the repo.',
  '',
  '### [0.5.5] - 2025-02-07   ',
  '',
  '🛠 Fixes',
  '',
  '- Fixed configuration.',
  '-   Fixed README.  ',
  '',
].join('\n')

describe('parseChangelog', () => {
  it('splits releases at the ### headings, newest first', () => {
    expect(parseChangelog(SAMPLE).map((s) => s.title)).toEqual([
      '[0.5.5] - 2025-02-07',
      '[0.5.4] - 2024-10-31',
    ])
  })

  it('drops the text before the first release and blank lines', () => {
    const [newest, oldest] = parseChangelog(SAMPLE)
    expect(oldest!.lines).toEqual([
      { text: '🆕 Features / Improvements', bullet: false },
      { text: 'App is added to the repo.', bullet: true },
    ])
    expect(newest!.lines).toHaveLength(3)
  })

  it('strips the list marker from bullets and keeps plain lines as they are', () => {
    const [newest] = parseChangelog(SAMPLE)
    expect(newest!.lines).toEqual([
      { text: '🛠 Fixes', bullet: false },
      { text: 'Fixed configuration.', bullet: true },
      { text: 'Fixed README.', bullet: true },
    ])
  })

  it('handles CRLF line endings and a text without releases', () => {
    expect(parseChangelog('### [1.0.0] - 2026-01-01\r\n- One.\r\n')).toEqual([
      { title: '[1.0.0] - 2026-01-01', lines: [{ text: 'One.', bullet: true }] },
    ])
    expect(parseChangelog('# Changelog\n\nNothing yet.\n')).toEqual([])
    expect(parseChangelog('')).toEqual([])
  })

  it('does not take a dash without a space for a bullet', () => {
    const [section] = parseChangelog('### [1.0.0]\n-not a bullet\n')
    expect(section!.lines).toEqual([{ text: '-not a bullet', bullet: false }])
  })
})
