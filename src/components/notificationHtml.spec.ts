import { describe, it, expect } from 'vitest'
import { appRefusedHtml, escapeHtml, NO_SERVER_HTML, tlsFailureHtml } from './notificationHtml'

const HOSTILE = `<img src=x onerror="alert('x')">&`
const HOSTILE_ESCAPED = '&lt;img src=x onerror=&quot;alert(&#39;x&#39;)&quot;&gt;&amp;'

describe('escapeHtml', () => {
  it('escapes markup characters and both quotes', () => {
    expect(escapeHtml('<')).toBe('&lt;')
    expect(escapeHtml('>')).toBe('&gt;')
    expect(escapeHtml('&')).toBe('&amp;')
    expect(escapeHtml('"')).toBe('&quot;')
    expect(escapeHtml("'")).toBe('&#39;')
    expect(escapeHtml(HOSTILE)).toBe(HOSTILE_ESCAPED)
  })

  it('escapes an ampersand once, leaving plain text alone', () => {
    expect(escapeHtml('&amp;')).toBe('&amp;amp;')
    expect(escapeHtml('TBA0000000000001 mqtt.flespi.io:8883')).toBe(
      'TBA0000000000001 mqtt.flespi.io:8883',
    )
    expect(escapeHtml('')).toBe('')
  })
})

describe('appRefusedHtml', () => {
  it('escapes the ident', () => {
    const html = appRefusedHtml(HOSTILE, true)
    expect(html).toContain(`(ident ${HOSTILE_ESCAPED})`)
    expect(html).not.toContain('<img')
  })

  it('adds the TLS note only while TLS is off', () => {
    expect(appRefusedHtml('TBA0000000000001', false)).toContain('switch TLS on in Settings')
    expect(appRefusedHtml('TBA0000000000001', true)).not.toContain('switch TLS on in Settings')
  })
})

describe('tlsFailureHtml', () => {
  it('escapes the host, the reason and the advice', () => {
    const html = tlsFailureHtml({ host: HOSTILE, reason: HOSTILE, advice: HOSTILE })
    expect(html).not.toContain('<img')
    expect(html.split(HOSTILE_ESCAPED)).toHaveLength(4)
  })

  it('shows every field', () => {
    const html = tlsFailureHtml({
      host: 'mqtt.flespi.io:8883',
      reason: 'The certificate has expired.',
      advice: 'Check the clock.',
    })
    expect(html).toContain('Server: mqtt.flespi.io:8883')
    expect(html).toContain('The certificate has expired.')
    expect(html).toContain('Check the clock.')
  })
})

describe('NO_SERVER_HTML', () => {
  it('asks for the server address', () => {
    expect(NO_SERVER_HTML).toContain('Enter the server address')
  })
})
