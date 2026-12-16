// Markup of the centred notification toasts (`html: true` in Notify). Pure
// functions only, so the escaping of backend values is unit tested. Every
// value that comes from the backend goes through escapeHtml.

import type { TlsFailure } from './models'

const HTML_ESCAPES: Record<string, string> = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;',
  '"': '&quot;',
  "'": '&#39;',
}

/** Escapes text for use in HTML element content and quoted attribute values. */
export function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => HTML_ESCAPES[c] ?? c)
}

/**
 * The server refuses the application connection, as a titled list. Built
 * here, not from the backend text: the layout needs markup, and the ident is
 * the only value in it. `tlsOn`: TLS is switched on in Settings, so the note
 * about the TLS port is left out.
 */
export function appRefusedHtml(ident: string, tlsOn: boolean): string {
  // A TLS port closes a plain connection the same way a refusal looks.
  const tlsNote = tlsOn
    ? ''
    : '<div class="tba-refused__note">Note: if TLS is enabled for the server port (the flespi channel TLS option), switch TLS on in Settings.</div>'
  return [
    `<div class="tba-refused__title">The server doesn't know this application (ident ${escapeHtml(ident)})</div>`,
    '<ul class="tba-refused__list">',
    "<li><b>New installation:</b> create a 'Tacho Bridge App' device with this ident on the server.</li>",
    '<li><b>Device already exists:</b> enter its ident in Settings.</li>',
    '</ul>',
    '<div class="tba-refused__note">Note: if the channel requires authentication, check the username and password in Settings.</div>',
    tlsNote,
  ].join('')
}

/** A TLS connection the server's certificate (or handshake) refused. */
export function tlsFailureHtml(failure: TlsFailure): string {
  return [
    '<div class="tba-refused__title">Secure (TLS) connection to the server failed</div>',
    `<div class="tba-refused__note">${escapeHtml(failure.reason)}</div>`,
    `<div class="tba-refused__note">Server: ${escapeHtml(failure.host)}</div>`,
    `<div class="tba-refused__note">${escapeHtml(failure.advice)}</div>`,
  ].join('')
}

/** A new installation without a server address. */
export const NO_SERVER_HTML =
  '<div class="tba-refused__title">Enter the server address</div>' +
  '<div class="tba-refused__note">Open Settings and enter the address of the flespi channel this application connects to.</div>'
