import { ref, type Ref } from 'vue'
import { Notify, copyToClipboard, type QVueGlobals } from 'quasar'
import { invoke } from '@tauri-apps/api/core'
import 'animate.css'
import { isInstallRefusal, isTlsFailure, type GlobalConfigServerPayload } from '@/components/models'
import { appRefusedHtml, NO_SERVER_HTML, tlsFailureHtml } from '@/components/notificationHtml'
import { notifyError, notifyWarn, TOAST_LONG } from '@/composables/notify'
import type { useTauriListeners } from '@/composables/useTauriListeners'

/** What the notifications need from the layout. */
export interface BackendNotificationsOptions {
  /** The layout's listener registration, so the listeners go with it on unmount. */
  on: ReturnType<typeof useTauriListeners>['on']
  $q: QVueGlobals
  /** Opens the settings dialog: the action several toasts offer. */
  configOpen: Ref<boolean>
  /** The app ident, named and copied by the refusal toast. */
  serverIdent: Ref<string>
  /** The last `global-config-server` payload: its TLS switch shapes the refusal toast. */
  serverConfig: Ref<GlobalConfigServerPayload | null>
}

// Shown when the backend sends no text of its own.
const ACCESS_NOTIFICATION_TEXT =
  'The application cannot read its configuration yet and keeps retrying. If this lasts, check the access rights of its folder (Settings, Diagnostics, Open log folder), or rename the folder and restart the application.'

/**
 * Surfaces what the backend reports outside the card list: the
 * `global-notification` kinds, the refused app connection, a failed TLS
 * connection, and the prompt for a missing server address. Every toast that
 * stays on screen is closed again by the event that withdraws it.
 *
 * Call from the layout's setup. The returned `listenersReady` resolves once
 * the listeners are registered; the layout waits for it before the page
 * emits `frontend-loaded`, so the replayed state lands.
 */
export function useBackendNotifications({
  on,
  $q,
  configOpen,
  serverIdent,
  serverConfig,
}: BackendNotificationsOptions) {
  const openSettings = () => (configOpen.value = true)

  // Closes the shown access toast. A grouped repeat replaces the toast in place,
  // so the latest create() result always closes the one on screen.
  let dismissAccess: (() => void) | null = null

  // The "another instance is running" dialog is up: it never closes.
  let anotherInstanceShown = false

  // The update toast, closed when the backend withdraws the update.
  let dismissUpdate: (() => void) | null = null

  /**
   * The update toast. Clicking an action dismisses it, so an install that can
   * be retried brings it back: the backend announces a version only once.
   */
  function showUpdateNotification(message: string): void {
    dismissUpdate = Notify.create({
      message: message || 'Application update is available.',
      color: 'primary',
      position: 'bottom',
      // Stays until an action is clicked: the backend announces a version once,
      // and an unattended machine must still show it when someone gets back.
      // One group, so a newer announcement replaces the old prompt in place.
      timeout: 0,
      group: 'tba-update',
      actions: [
        {
          label: 'Install & restart',
          color: 'white',
          handler: () => {
            // The download alone can take minutes: say something is going on.
            const dismissProgress = Notify.create({
              message: 'Downloading and installing the update…',
              spinner: true,
              color: 'primary',
              position: 'bottom',
              timeout: 0,
            })
            invoke('install_update')
              .catch((e: unknown) => {
                // On success the app restarts and this never runs.
                console.error('install_update failed:', e)
                const refusal = isInstallRefusal(e) ? e : { kind: 'failed', message: String(e) }
                if (refusal.kind === 'withdrawn') {
                  notifyWarn(
                    `The update cannot be installed: ${refusal.message}`,
                    undefined,
                    TOAST_LONG,
                  )
                  return
                }
                if (refusal.kind === 'postponed') {
                  notifyWarn(`The update is postponed: ${refusal.message}`, undefined, TOAST_LONG)
                } else {
                  notifyError(
                    `Update installation failed: ${refusal.message}`,
                    undefined,
                    TOAST_LONG,
                  )
                }
                showUpdateNotification(message)
              })
              .finally(dismissProgress)
          },
        },
        { label: 'Later', color: 'white' },
      ],
    })
  }

  /**
   * Notification kinds the backend can raise, and how each is surfaced.
   * Keyed lookup rather than an if/else ladder so adding a kind is one entry.
   */
  const NOTIFICATION_HANDLERS: Record<string, (message: string) => void> = {
    // The config cannot be read: nothing works until the backend's retry loads
    // it, and then `access_restored` closes this toast.
    access: (message) => {
      dismissAccess = Notify.create({
        message: message || ACCESS_NOTIFICATION_TEXT,
        color: 'red',
        position: 'bottom',
        // Stays until the config loads or it is dismissed; a
        // repeat joins the shown toast instead of stacking a second one.
        timeout: 0,
        group: 'tba-access',
        actions: [{ label: 'Dismiss', color: 'white' }],
      })
    },

    // The log is written to a fallback folder, or nowhere: the application
    // works as usual, so a warning the user may dismiss.
    log_access: (message) =>
      Notify.create({
        message,
        group: 'tba-log-access',
        badgeStyle: 'display: none',
        color: 'orange',
        position: 'bottom',
        timeout: 0,
        actions: [{ label: 'Dismiss', color: 'white' }],
      }),

    // The backend loaded the config after a failed startup: the access problem
    // is gone, so its toast is too.
    access_restored: () => {
      dismissAccess?.()
      dismissAccess = null
    },

    // Backend message names the new version; install_update downloads,
    // verifies the signature, installs and restarts the app.
    update: showUpdateNotification,

    // Another instance (a headless run) serves the cards: this window has no
    // backend, so nothing in it works. Replayed on every reload; one dialog.
    another_instance: (message) => {
      if (anotherInstanceShown) return
      anotherInstanceShown = true
      $q.dialog({
        title: 'Another instance is running',
        message,
        persistent: true,
        ok: { label: 'Quit', color: 'primary', flat: true },
      }).onOk(() => {
        invoke('quit_app').catch((error: unknown) => console.error('quit_app failed:', error))
      })
    },

    // The announced update is gone (the channel changed, or a check found
    // nothing newer): its toast would only offer an install that fails.
    update_withdrawn: () => {
      dismissUpdate?.()
      dismissUpdate = null
    },

    // Backend message names the COM port occupied by another application.
    // Grouped: every webview reload replays it, and one toast is enough.
    port_busy: (message) =>
      Notify.create({
        message: message || 'The card rack COM port is busy by another application.',
        group: 'tba-port-busy',
        badgeStyle: 'display: none',
        color: 'orange',
        position: 'bottom',
        timeout: 999000,
        actions: [{ label: 'Dismiss', color: 'white' }],
      }),

    // The broker refused the credentials (or requires some): the message names
    // which; the settings dialog is where to fix it.
    auth_rejected: (message) =>
      Notify.create({
        message: message || 'The server rejected the authentication.',
        group: 'tba-auth-rejected',
        badgeStyle: 'display: none',
        color: 'red',
        position: 'bottom',
        timeout: 15000,
        actions: [{ label: 'Settings', color: 'white', handler: openSettings }],
      }),

    // An unattended update is being installed: the backend message names the
    // version and says the application restarts shortly. Shown verbatim.
    version: (message) =>
      Notify.create({
        message: message || 'Installing an update. The application will restart shortly.',
        color: 'green',
        position: 'bottom',
        timeout: 15000,
        classes: 'animate__animated animate__shakeX',
      }),
  }

  function handleGlobalNotification(raw: unknown): void {
    if (!raw || typeof raw !== 'object') return
    const payload = raw as { notification_type?: unknown; message?: unknown }
    const type = typeof payload.notification_type === 'string' ? payload.notification_type : ''
    const message = typeof payload.message === 'string' ? payload.message : ''

    console.log('global-notification:', type, 'message:', message)

    const handler = NOTIFICATION_HANDLERS[type]
    if (handler) handler(message)
    else console.log('global-notification: unknown type:', type)
  }

  function copyIdent(): void {
    copyToClipboard(serverIdent.value).catch((error) => console.error('Copy ident failed:', error))
  }

  // The server refuses the application connection: no device for the ident, or
  // the credentials. Nothing works until it is fixed, so the toast stays on
  // screen; a repeat replaces it in place and a connection closes it.
  const appRefused = ref(false)
  let dismissAppRefused: (() => void) | null = null

  function handleAppRefused(raw: unknown): void {
    dismissAppRefused?.()
    dismissAppRefused = null
    appRefused.value = typeof raw === 'string'
    if (typeof raw !== 'string') return
    dismissAppRefused = Notify.create({
      message: appRefusedHtml(serverIdent.value, serverConfig.value?.tls === 'true'),
      html: true,
      group: 'tba-app-refused',
      badgeStyle: 'display: none',
      color: 'white',
      textColor: 'dark',
      position: 'center',
      multiLine: true,
      timeout: 0,
      actions: [
        { label: 'Copy ident', color: 'primary', noDismiss: true, handler: copyIdent },
        { label: 'Settings', color: 'primary', handler: openSettings },
        { label: 'OK', color: 'primary' },
      ],
    })
  }

  // TLS is on and the server certificate does not pass verification (expired,
  // issued for another name, untrusted): no connection is possible with TLS.
  // Raised once per connection setup, so the toast stays until dismissed; the
  // backend closes it when a connection gets through or is set up anew.
  let dismissTlsFailure: (() => void) | null = null

  function handleTlsFailure(raw: unknown): void {
    dismissTlsFailure?.()
    dismissTlsFailure = null
    if (!isTlsFailure(raw)) return
    dismissTlsFailure = Notify.create({
      message: tlsFailureHtml(raw),
      html: true,
      icon: 'mdi-alert',
      iconColor: 'warning',
      iconSize: '32px',
      group: 'tba-tls-failure',
      badgeStyle: 'display: none',
      color: 'white',
      textColor: 'dark',
      position: 'center',
      multiLine: true,
      timeout: 0,
      actions: [
        { label: 'Settings', color: 'primary', handler: openSettings },
        { label: 'OK', color: 'primary' },
      ],
    })
  }

  // A new installation has no server address: nothing works until it is
  // entered, so the prompt stays on screen and leaves with the address.
  let dismissNoServer: (() => void) | null = null

  function showNoServerPrompt(show: boolean): void {
    if (!show) {
      dismissNoServer?.()
      return
    }
    // Once per run: closed with OK, it does not come back on its own.
    if (dismissNoServer) return
    dismissNoServer = Notify.create({
      message: NO_SERVER_HTML,
      html: true,
      group: 'tba-no-server',
      badgeStyle: 'display: none',
      color: 'white',
      textColor: 'dark',
      position: 'center',
      multiLine: true,
      timeout: 0,
      actions: [
        { label: 'Settings', color: 'primary', handler: openSettings },
        { label: 'OK', color: 'primary' },
      ],
    })
  }

  const listenersReady = Promise.all([
    on('app-connection-refused', handleAppRefused),
    on('tls-failure', handleTlsFailure),
    on('global-notification', handleGlobalNotification),
  ]).then(() => undefined)

  return { appRefused, showNoServerPrompt, listenersReady }
}
