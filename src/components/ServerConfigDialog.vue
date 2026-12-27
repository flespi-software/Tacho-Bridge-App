<template>
  <q-dialog
    :model-value="modelValue"
    persistent
    @update:model-value="$emit('update:modelValue', $event)"
  >
    <q-card class="app-settings-dialog">
      <q-card-section class="app-settings-dialog__header row items-center">
        <q-icon name="mdi-cog" size="28px" color="primary" class="q-mr-sm" />
        <div class="text-h6">Settings</div>
        <q-space />
        <q-btn flat round dense icon="mdi-close" aria-label="Close settings" v-close-popup />
      </q-card-section>

      <q-separator />

      <div class="app-settings-dialog__body">
        <q-card-section class="q-pt-md q-pb-sm">
          <div class="app-settings-dialog__heading q-mb-sm">Server</div>
          <q-input
            label="App ident"
            outlined
            dense
            v-model="identInput"
            autofocus
            maxlength="16"
            @keyup.enter="saveServerConfig"
            :error="!isIdentValid"
            error-message="Must be TBA + 13 digits, e.g. TBA0000000000001"
            hide-bottom-space
            class="q-mb-sm"
          >
            <template v-slot:prepend>
              <q-icon name="mdi-identifier" size="xs" />
            </template>
          </q-input>
          <q-input
            label="Server address"
            outlined
            dense
            v-model="hostValue"
            :error="hostValue.trim() !== '' && !isHostValid"
            error-message="Expected host:port, e.g. mqtt.flespi.io:8883"
            hide-bottom-space
            @keyup.enter="saveServerConfig"
          >
            <template v-slot:prepend>
              <q-icon name="mdi-server-network" size="xs" />
            </template>
          </q-input>
          <div class="row items-center q-mt-sm">
            <q-toggle :model-value="tlsEnabled" label="TLS" dense @update:model-value="onTlsToggle">
              <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
                Encrypts every connection to the server, on any port. Switch it on when TLS is
                enabled for the server port (the flespi channel TLS option), off otherwise.
              </q-tooltip>
            </q-toggle>
            <q-space />
            <!-- Tests the address as typed, before it is saved: name, port, TLS. -->
            <q-btn
              outline
              dense
              no-caps
              color="primary"
              icon="mdi-lan-check"
              label="Test connection"
              :loading="probing"
              :disable="!isHostValid"
              @click="testConnection"
            />
          </div>
          <div v-if="probe" class="app-probe" role="status">
            <div
              v-for="step in probe.steps"
              :key="step.name"
              class="app-probe__step"
              :class="step.ok ? 'app-probe__step--ok' : 'app-probe__step--fail'"
            >
              <q-icon :name="step.ok ? 'mdi-check-circle' : 'mdi-close-circle'" size="16px" />
              <span>{{ step.text }}</span>
            </div>
            <div v-if="probeNote" class="app-probe__note">{{ probeNote }}</div>
          </div>
        </q-card-section>

        <q-separator inset />

        <q-card-section class="q-py-sm">
          <div class="app-settings-dialog__heading q-mb-sm">Authentication</div>
          <q-toggle
            v-model="authEnabled"
            label="Server authentication"
            dense
            class="q-mb-sm"
            @update:model-value="authChoiceDirty = true"
          >
            <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
              Signs every connection to the server in with a username and password. Off: anonymous
              connection.
            </q-tooltip>
          </q-toggle>
          <template v-if="authEnabled">
            <q-input
              label="Username"
              outlined
              dense
              v-model="authUsername"
              autocomplete="off"
              class="q-mb-sm"
              :error="!isUsernameValid"
              error-message="Username is required"
              hide-bottom-space
              @update:model-value="credentialsDirty = true"
            >
              <template v-slot:prepend>
                <q-icon name="mdi-account-key" size="xs" />
              </template>
            </q-input>
            <q-input
              label="Password"
              outlined
              dense
              v-model="authPassword"
              :type="authPasswordVisible ? 'text' : 'password'"
              autocomplete="new-password"
              class="q-mb-sm"
              @update:model-value="credentialsDirty = true"
            >
              <template v-slot:prepend>
                <q-icon name="mdi-form-textbox-password" size="xs" />
              </template>
              <template v-slot:append>
                <q-icon
                  :name="authPasswordVisible ? 'mdi-eye-off' : 'mdi-eye'"
                  class="cursor-pointer"
                  @click="authPasswordVisible = !authPasswordVisible"
                />
              </template>
            </q-input>
            <q-checkbox
              v-model="saveCredentials"
              label="Save to config and use for sign-in"
              dense
              class="q-mb-sm"
              @update:model-value="authChoiceDirty = true"
            >
              <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
                Unchecked: the credentials are kept in memory for this run only and never written to
                config.yaml. The application asks for them again at the next launch.
              </q-tooltip>
            </q-checkbox>
          </template>
        </q-card-section>

        <q-separator inset />

        <q-card-section class="q-py-sm">
          <div class="app-settings-dialog__heading q-mb-sm">Appearance</div>
          <q-btn-toggle
            :model-value="themeMode"
            dense
            unelevated
            toggle-color="primary"
            :options="[
              { label: 'Auto', value: 'Auto', icon: 'mdi-brightness-auto' },
              { label: 'Light', value: 'Light', icon: 'mdi-white-balance-sunny' },
              { label: 'Dark', value: 'Dark', icon: 'mdi-weather-night' },
            ]"
            @update:model-value="onThemeSelected"
          />
        </q-card-section>

        <q-separator inset />

        <q-card-section class="q-py-sm">
          <div class="app-settings-dialog__heading q-mb-sm">System</div>
          <!-- Applies immediately (like the theme), no Save needed: the OS is
             the source of truth, the state is re-read every dialog open. -->
          <q-toggle
            :model-value="autostartEnabled"
            label="Launch at system startup"
            dense
            class="q-mb-sm"
            :disable="autostartBusy"
            @update:model-value="onAutostartToggled"
          >
            <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
              Starts the application automatically when you log in, minimized to the tray.
              Recommended for unattended machines with a card rack.
            </q-tooltip>
          </q-toggle>
          <q-toggle v-model="osNotifications" label="System notifications" dense class="q-mb-sm">
            <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
              Shows a notification of the operating system when the server connection is lost for 5
              minutes, a card rack disconnects, a card authentication fails or a card is about to
              expire. The tray icon shows the same state at a glance.
            </q-tooltip>
          </q-toggle>
          <q-select
            v-model="expiryWarnDays"
            :options="expiryOptions"
            label="Warn about a card expiry"
            hint="How long before the expiry date a card is marked and reported"
            outlined
            dense
            emit-value
            map-options
            class="q-mb-md"
            style="max-width: 320px"
          />
          <!-- The close button only hides the window: the way out is named here. -->
          <div class="row items-center no-wrap q-gutter-x-sm">
            <div class="col text-caption text-grey-7">
              Closing the window keeps the application running in the tray, so the cards stay
              online.
            </div>
            <q-btn
              outline
              dense
              no-caps
              color="negative"
              icon="mdi-power"
              label="Quit"
              @click="quitApp"
            />
          </div>
        </q-card-section>

        <q-separator inset />

        <q-card-section class="q-py-sm">
          <div class="app-settings-dialog__heading q-mb-sm">Updates</div>
          <q-toggle
            v-model="betaUpdates"
            label="Receive pre-release updates (alpha/beta)"
            dense
            class="q-mb-sm"
          />
          <q-toggle
            v-model="autoInstallUpdates"
            label="Automatically install new updates"
            dense
            class="q-mb-sm"
          >
            <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
              Checks for updates hourly and installs them without asking. The application restarts
              on its own, waiting for a pause in card activity so an authentication in progress is
              never interrupted.
            </q-tooltip>
          </q-toggle>
          <div class="row q-gutter-sm">
            <q-btn
              outline
              dense
              no-caps
              color="primary"
              icon="mdi-update"
              label="Check for updates"
              :loading="checking"
              @click="checkForUpdates"
            />
            <q-btn
              outline
              dense
              no-caps
              color="grey-7"
              icon="mdi-text-box-outline"
              label="Changelog"
              @click="openChangelog"
            />
          </div>
        </q-card-section>

        <q-separator inset />

        <q-card-section class="q-py-sm">
          <div class="app-settings-dialog__heading q-mb-sm">Diagnostics</div>
          <q-toggle
            v-model="debugLogEnabled"
            label="Extended debug log"
            dense
            class="q-mb-sm"
            @update:model-value="debugLogDirty = true"
          >
            <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
              Writes detailed card rack and connection diagnostics to the log file for the chosen
              time, then switches itself off. The log grows faster while it is on.
            </q-tooltip>
          </q-toggle>
          <div v-if="debugLogEnabled" class="row items-center q-gutter-sm">
            <q-select
              v-model="debugLogDuration"
              :options="DEBUG_LOG_DURATIONS"
              label="Duration"
              outlined
              dense
              emit-value
              map-options
              style="min-width: 160px"
              @update:model-value="debugLogDirty = true"
            />
            <div v-if="debugLogActiveHint && !debugLogDirty" class="text-caption text-grey-7">
              {{ debugLogActiveHint }}
            </div>
          </div>
          <!-- Reachable without the server: "it does not connect" is the case
               the server-side log fetch cannot help with. -->
          <div class="row q-gutter-sm q-mt-xs">
            <q-btn
              outline
              dense
              no-caps
              color="primary"
              icon="mdi-folder-open-outline"
              label="Open log folder"
              @click="openLogFolder"
            />
            <q-btn
              outline
              dense
              no-caps
              color="grey-7"
              icon="mdi-archive-arrow-down-outline"
              label="Save diagnostics"
              :loading="savingDiagnostics"
              @click="saveDiagnostics"
            >
              <q-tooltip anchor="bottom middle" self="top middle" max-width="320px">
                Saves one archive to send to support: a summary of this station, the configuration
                without its password and the log of the last 7 days.
              </q-tooltip>
            </q-btn>
          </div>
          <div v-if="logDir" class="app-settings-dialog__path q-mt-sm">{{ logDir }}</div>
        </q-card-section>
      </div>

      <q-card-actions align="right" class="app-settings-dialog__actions">
        <!-- Two settings do not wait for Save: said here, next to the button. -->
        <div class="app-settings-dialog__note">
          The theme and the launch at startup apply at once. Everything else applies on Save.
        </div>
        <q-btn flat no-caps label="Cancel" class="app-dialog-cancel" v-close-popup />
        <!-- No v-close-popup: the dialog closes from saveServerConfig only after
             the settings are confirmed persisted; on failure it stays open so
             the user can see the error and retry. -->
        <q-btn
          unelevated
          no-caps
          label="Save"
          class="cb-btn-primary"
          :loading="saving"
          :disable="!canSave"
          @click="saveServerConfig"
        />
      </q-card-actions>
    </q-card>
  </q-dialog>

  <q-dialog v-model="tlsWarningOpen" persistent>
    <q-card style="max-width: 420px">
      <q-card-section class="row items-center q-pb-sm">
        <q-icon name="mdi-lan-disconnect" size="24px" color="warning" class="q-mr-sm" />
        <div class="text-h6">Connections will be re-established</div>
      </q-card-section>
      <q-card-section class="q-pt-none">
        Changing TLS closes every connection to the server and opens it again once the settings are
        saved. A card authentication in progress will be interrupted.
      </q-card-section>
      <q-card-section class="q-pt-none">
        <q-checkbox v-model="tlsWarningSkip" label="Don't show this again" dense />
      </q-card-section>
      <q-card-actions align="right">
        <q-btn flat no-caps label="Cancel" class="app-dialog-cancel" v-close-popup />
        <q-btn
          unelevated
          no-caps
          label="Change"
          class="cb-btn-primary"
          v-close-popup
          @click="confirmTlsToggle"
        />
      </q-card-actions>
    </q-card>
  </q-dialog>

  <q-dialog v-model="changelogOpen">
    <!-- A dialog cannot outgrow the app window (it is part of the webview
         page), so it takes nearly the whole window instead. -->
    <q-card class="column no-wrap" style="width: 95vw; max-width: 95vw; height: 90vh">
      <q-card-section class="row items-center q-pb-sm col-auto">
        <q-icon name="mdi-text-box-outline" size="24px" color="primary" class="q-mr-sm" />
        <div class="text-h6">Changelog</div>
        <q-space />
        <q-btn flat round dense icon="mdi-close" v-close-popup />
      </q-card-section>
      <q-separator />
      <q-card-section class="col q-pt-sm" style="overflow-y: auto">
        <div v-for="section in changelogSections" :key="section.title" class="q-mb-md">
          <div class="text-subtitle2 text-primary">{{ section.title }}</div>
          <!-- Group headers (🛠 Fixes / 🆕 Features) in bold; entries as a
               bulleted list with a hanging indent so multi-line entries stay
               visually separated. overflow-wrap: long unbreakable strings
               (URLs) must wrap instead of stretching the card sideways. -->
          <template v-for="(item, i) in section.lines" :key="i">
            <div v-if="/^[🛠🆕]/u.test(item.text)" class="text-body2 text-weight-bold q-mt-sm">
              {{ item.text }}
            </div>
            <div v-else-if="item.bullet" class="row no-wrap q-ml-sm q-mb-xs">
              <span class="q-mr-sm">•</span>
              <span class="text-body2" style="overflow-wrap: anywhere">{{ item.text }}</span>
            </div>
            <div v-else class="text-body2 q-ml-sm" style="overflow-wrap: anywhere">
              {{ item.text }}
            </div>
          </template>
        </div>
      </q-card-section>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { useQuasar } from 'quasar'
import { ref, shallowRef, computed, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { isProbeReport, probeConclusion, type ProbeReport } from '@/components/connectionTest'
import { EXPIRY_WARN_DAYS_DEFAULT, expiryWarnOptions } from '@/components/expirySetting'
import {
  notifyError,
  notifyWarn,
  notifySuccess,
  TOAST_LONG,
  TOAST_SHORT,
} from '@/composables/notify'
import type { GlobalConfigServerPayload, ThemeMode } from '@/components/models'
import { parseChangelog, type ChangelogSection } from '@/components/changelog'
import {
  credentialsChanged,
  darkToTheme,
  identDigits,
  identWithPrefix,
  isHostValid as hostIsValid,
  isIdentValid as identIsValid,
  isMissingManifestError,
  parseServerSettings,
  seedScope,
  serverChanged,
  themeToDark,
} from '@/components/serverSettings'
import { readStored, writeStored } from '@/components/storage'

const props = defineProps<{
  modelValue: boolean
  // The last `global-config-server` payload, owned by the layout (its
  // listener is in place before `frontend-loaded`). The form is seeded from
  // it on every open, so edits abandoned by Cancel never resurface on the
  // next open and never ride along with a later, unrelated Save. Only the
  // debug log duration is not in the payload and keeps the last choice.
  config: GlobalConfigServerPayload | null
}>()

const emit = defineEmits<{
  'update:modelValue': [value: boolean]
}>()

// The ident without its fixed prefix: the field shows the prefix and takes digits only.
const ident = ref('')
const identInput = computed({
  get: () => identWithPrefix(ident.value),
  set: (val) => {
    ident.value = identDigits(val)
  },
})
const isIdentValid = computed(() => identIsValid(identInput.value))

const hostValue = ref('')
const tlsEnabled = ref(false)
// The TLS switch warns that the change reconnects everything; the "don't show
// this again" choice is a view preference of this machine, kept by the webview.
const TLS_WARNING_SKIP_KEY = 'tba.tlsWarningSkip'
const tlsWarningOpen = ref(false)
const tlsWarningSkip = ref(false)
let tlsPending = false
function onTlsToggle(value: boolean) {
  // Without a storage the warning shows every time.
  if (readStored(TLS_WARNING_SKIP_KEY) === 'true') {
    tlsEnabled.value = value
    return
  }
  // The switch stays as it is until the warning is confirmed.
  tlsPending = value
  tlsWarningSkip.value = false
  tlsWarningOpen.value = true
}
function confirmTlsToggle() {
  tlsEnabled.value = tlsPending
  if (tlsWarningSkip.value) writeStored(TLS_WARNING_SKIP_KEY, 'true')
}
const isHostValid = computed(() => hostIsValid(hostValue.value))

// Connection test of the address and TLS switch as they stand in the dialog.
// Its result belongs to those values: changing either one clears it.
const probe = shallowRef<ProbeReport | null>(null)
const probing = ref(false)
const probeNote = computed(() => (probe.value ? probeConclusion(probe.value) : ''))
watch([hostValue, tlsEnabled], () => (probe.value = null))
async function testConnection() {
  if (probing.value || !isHostValid.value) return
  const host = hostValue.value.trim()
  const tls = tlsEnabled.value
  probing.value = true
  probe.value = null
  try {
    const report = await invoke<unknown>('test_connection', { host, tls })
    // The fields may have been edited while the test ran: its result is
    // about the values it was started with.
    if (host !== hostValue.value.trim() || tls !== tlsEnabled.value) return
    if (isProbeReport(report)) probe.value = report
    else notifyError('The connection test returned no result')
  } catch (error) {
    console.error('Connection test failed:', error)
    notifyError('The connection test failed', error)
  } finally {
    probing.value = false
  }
}

// Server authentication. The fields show the pair in effect (the password
// too, masked until the eye icon is clicked); the pair is sent to the
// backend only when the user typed into it (`credentialsDirty`), otherwise
// the pair in effect is kept.
const authEnabled = ref(false)
const authUsername = ref('')
const authPassword = ref('')
const authPasswordVisible = ref(false)
// Checked (default): the pair goes to config.yaml. Unchecked: memory only,
// asked again at the next launch.
const saveCredentials = ref(true)
const credentialsDirty = ref(false)
// The switch or the save choice was changed by hand: a backend push while the
// dialog is open must not flip them back (the pair itself is `credentialsDirty`).
const authChoiceDirty = ref(false)
// Authentication needs a username: the field shows the one in effect, and the
// backend rejects the switch without one.
const isUsernameValid = computed(() => !(authEnabled.value && authUsername.value.trim() === ''))

// Extended debug log — the same switch the server's `debug_log` command
// drives, with the duration picked from a list (seconds). Applied on Save
// only when touched, so re-saving other settings keeps a running window.
const DEBUG_LOG_DURATIONS = [
  { label: '1 hour', value: 3600 },
  { label: '1 day', value: 86400 },
  { label: '1 week', value: 604800 },
  { label: 'Until switched off', value: 0 },
]
const debugLogEnabled = ref(false)
const debugLogDuration = ref(3600)
const debugLogDirty = ref(false)
// Shown next to the duration while a window is running: when it ends.
const debugLogActiveHint = ref('')

// Quits through the regular exit path: the racks are released and the server
// connections closed, with the progress shown by the layout.
function quitApp() {
  invoke('quit_app').catch((error: unknown) => {
    console.error('quit_app failed:', error)
    notifyError('Could not quit the application', error)
  })
}

// The log folder and the diagnostics archive. The folder is named in the
// dialog too, so it can be found by hand when the file manager does not open.
const logDir = ref('')
const savingDiagnostics = ref(false)
async function refreshLogDir() {
  try {
    logDir.value = await invoke<string>('get_log_dir')
  } catch (error) {
    console.error('Failed to read the log folder:', error)
  }
}
async function openLogFolder() {
  try {
    await invoke('open_log_dir')
  } catch (error) {
    console.error('Failed to open the log folder:', error)
    notifyError(`Could not open the folder ${logDir.value}`, error, TOAST_LONG)
  }
}
async function saveDiagnostics() {
  if (savingDiagnostics.value) return
  savingDiagnostics.value = true
  try {
    const path = await invoke<string>('save_diagnostics')
    notifySuccess(`Diagnostics saved: ${path}`, TOAST_LONG)
    // Shows where the archive is; it is saved whether the folder opens or not.
    invoke('open_log_dir').catch((error) => console.error('Failed to open the log folder:', error))
  } catch (error) {
    console.error('Failed to save diagnostics:', error)
    notifyError('Failed to save diagnostics', error, TOAST_LONG)
  } finally {
    savingDiagnostics.value = false
  }
}

// Update channel: off = stable releases only (default), on = pre-releases too.
const betaUpdates = ref(false)
// Unattended updates: the backend checks hourly and installs on its own,
// restarting the app during a pause in card activity.
const autoInstallUpdates = ref(false)
// Operating system notifications about what goes wrong while the window is
// hidden. Saved with the dialog, like the update switches.
const osNotifications = ref(true)
// How long before its expiry a card starts to need attention.
const expiryWarnDays = ref(EXPIRY_WARN_DAYS_DEFAULT)
const expiryOptions = computed(() => expiryWarnOptions(expiryWarnDays.value))

// Launch at login. The OS registration is the source of truth (no config
// field): the state is read on every dialog open and the toggle applies
// immediately. One OS call at a time — the toggle is disabled while one is in
// flight — and a failure re-reads the registration instead of guessing it.
const autostartEnabled = ref(false)
const autostartBusy = ref(false)
async function refreshAutostartState() {
  try {
    autostartEnabled.value = await invoke<boolean>('autostart_get')
  } catch (error) {
    console.error('Failed to read autostart state:', error)
  }
}
async function onAutostartToggled(value: boolean) {
  if (autostartBusy.value) return
  autostartBusy.value = true
  autostartEnabled.value = value
  try {
    await invoke('autostart_set', { enabled: value })
  } catch (error) {
    console.error('Failed to change autostart:', error)
    notifyError(`Failed to ${value ? 'enable' : 'disable'} launch at startup`, error)
    // A failed call may still have changed the registration partway.
    autostartEnabled.value = !value
    await refreshAutostartState()
  } finally {
    autostartBusy.value = false
  }
}

watch(
  () => props.modelValue,
  (open) => {
    if (!open) return
    credentialsDirty.value = false
    authChoiceDirty.value = false
    debugLogDirty.value = false
    authPasswordVisible.value = false
    if (props.config) seedFromPayload(props.config, true)
    // The theme persists on its own without refreshing `config`: the mode in
    // effect is the truth, or a later Save would send the stale one back.
    themeMode.value = darkToTheme($q.dark.mode)
    void refreshAutostartState()
    void refreshLogDir()
  },
)

const $q = useQuasar()

// Theme selector. Applies and persists immediately on a user's choice.
// Persistence hangs off the control's update event, not a watcher, so
// seeding the ref from the config on mount cannot trigger a redundant
// re-persist.
const themeMode = ref<ThemeMode>('Auto')
function onThemeSelected(mode: ThemeMode) {
  themeMode.value = mode
  $q.dark.set(themeToDark(mode))
  // update_theme resolves with `false` on a persistence failure instead of
  // rejecting — check the value, or a read-only config dir would fail silently.
  invoke<boolean>('update_theme', { theme: mode })
    .then((ok) => {
      if (!ok) throw new Error('the backend could not persist the theme')
    })
    .catch((error) => {
      console.error('Failed to persist theme:', error)
      notifyError('Theme was applied but not saved', error)
    })
}

// Forced update check. An available update raises the standard `update`
// notification from the backend; here we only voice "up to date" and an
// update found on a channel that is not saved yet.
const checking = ref(false)
const checkForUpdates = async () => {
  checking.value = true
  try {
    // Pass the on-screen channel toggle so the check honors it before Save.
    const result = await invoke<{ status: string; version: string }>('check_updates_now', {
      betaUpdates: betaUpdates.value,
    })
    if (result.status === 'up_to_date') {
      notifySuccess(`You are running the latest version (${result.version}).`)
    } else if (result.status === 'available_after_save') {
      // Found on the channel switched on screen: the install follows the
      // saved channel, and saving it checks again and offers the update.
      notifyWarn(`Version ${result.version} is available. Save the settings to install it.`)
    }
  } catch (error) {
    console.error('Update check failed:', error)
    if (isMissingManifestError(error)) {
      notifyWarn('No update information is published for this channel yet.')
    } else {
      notifyError(`Update check failed: ${String(error)}`)
    }
  } finally {
    checking.value = false
  }
}

// Changelog viewer: the file is bundled into the binary at build time.
const changelogOpen = ref(false)
const changelogSections = ref<ChangelogSection[]>([])
const openChangelog = async () => {
  try {
    changelogSections.value = parseChangelog(await invoke<string>('get_changelog'))
    changelogOpen.value = true
  } catch (error) {
    console.error('Failed to load changelog:', error)
    notifyError('Failed to open the changelog', error)
  }
}

const saving = ref(false)
const canSave = computed(() => isIdentValid.value && isHostValid.value && isUsernameValid.value)
const saveServerConfig = async () => {
  if (saving.value || !canSave.value) return
  const theme = themeMode.value
  // Validation runs on the trimmed values, so the same ones are sent.
  const host = hostValue.value.trim()

  // Snapshot what the user typed before the first backend call: update_server
  // re-emits `global-config-server` (with the pair still in effect), and that
  // event may reach the listener below before this function resumes.
  const credentials = {
    enabled: authEnabled.value,
    username: credentialsDirty.value ? authUsername.value.trim() : null,
    password: credentialsDirty.value ? authPassword.value : null,
    save: saveCredentials.value,
  }
  const debugLog = debugLogDirty.value
    ? { enabled: debugLogEnabled.value, duration: debugLogDuration.value }
    : null
  // Only a change of what the connections are built from earns a reconnect:
  // it drops every card session, so a save that only switched the theme or
  // the update channel must not abort an authentication in progress.
  const reconnectForServer = serverChanged(props.config, {
    host,
    tls: tlsEnabled.value,
    ident: identInput.value,
  })
  const reconnectForCredentials = credentialsChanged(
    props.config,
    credentials.enabled,
    credentialsDirty.value,
  )

  saving.value = true
  try {
    // update_server resolves with `false` on a persistence failure (read-only
    // config dir, disk error) instead of rejecting — a bare await would show
    // the green toast over an unsaved config.
    const ok = await invoke<boolean>('update_server', {
      host,
      tls: tlsEnabled.value,
      ident: identInput.value,
      theme,
      betaUpdates: betaUpdates.value,
      autoInstallUpdates: autoInstallUpdates.value,
      osNotifications: osNotifications.value,
      expiryWarnDays: expiryWarnDays.value,
    })
    if (!ok) {
      throw new Error('the backend could not persist the settings')
    }
  } catch (error) {
    saving.value = false
    console.error('Error updating server configuration:', error)
    notifyError('Failed to update settings', error)
    return
  }

  // The server settings are persisted from here on, so the reconnect below
  // must run whatever happens next: a failed credentials or debug-log step is
  // reported on its own and keeps the dialog open, but must not leave the app
  // on the old broker.
  let complete = true
  let credentialsApplied = false
  try {
    // The switch is persisted on every save; the pair only when the user
    // typed into it (null = keep what is in effect). The reconnect below
    // picks the new state up, so the backend does not reconnect here.
    await invoke('apply_credentials', { ...credentials, reconnect: false })
    credentialsDirty.value = false
    authChoiceDirty.value = false
    credentialsApplied = true
  } catch (error) {
    complete = false
    console.error('Applying credentials failed:', error)
    notifyWarn('Settings saved, but the credentials were not applied', error)
  }
  if (debugLog) {
    try {
      await invoke('set_debug_log', debugLog)
      debugLogDirty.value = false
    } catch (error) {
      complete = false
      console.error('Switching the debug log failed:', error)
      notifyWarn('Settings saved, but the debug log was not switched', error)
    }
  }
  saving.value = false
  if (complete) {
    notifySuccess('Settings have been updated.', TOAST_SHORT)
    emit('update:modelValue', false)
  }

  // Credentials that were not applied changed nothing to reconnect for.
  if (!reconnectForServer && !(reconnectForCredentials && credentialsApplied)) return

  // One backend command restarts the card sessions and the app connection:
  // split over two calls, a webview reloading in between would leave the app
  // with no server connection at all.
  try {
    await invoke('manual_sync_cards', { readername: '', restart: true })
  } catch (error) {
    console.error('Reconnect after settings save failed:', error)
    notifyWarn('Settings saved, but reconnect failed', error)
  }
}

// Copies the backend state into the form. `force` (dialog opening) seeds
// everything; otherwise the dialog is open and only what the user is not
// editing follows the backend, so a server command or reconnect arriving
// mid-edit cannot replace a field under the cursor.
function seedFromPayload(payload: GlobalConfigServerPayload, force: boolean) {
  const seed = parseServerSettings(payload)
  const scope = seedScope(force, {
    saving: saving.value,
    credentialsDirty: credentialsDirty.value,
    authChoiceDirty: authChoiceDirty.value,
    debugLogDirty: debugLogDirty.value,
  })
  if (scope.server) {
    hostValue.value = seed.host
    tlsEnabled.value = seed.tls
    // The backing ref, not the field: the field keeps digits only.
    ident.value = seed.identTail
    betaUpdates.value = seed.betaUpdates
    autoInstallUpdates.value = seed.autoInstallUpdates
    osNotifications.value = seed.osNotifications
    expiryWarnDays.value = seed.expiryWarnDays
  }
  if (scope.credentials) {
    authUsername.value = seed.authUsername
    authPassword.value = seed.authPassword
  }
  if (scope.authChoice) {
    authEnabled.value = seed.authEnabled
    saveCredentials.value = seed.saveCredentials
  }
  if (scope.debugLog) debugLogEnabled.value = seed.debugLogEnabled
  // The hint describes the window actually running, not the toggle being edited.
  debugLogActiveHint.value = seed.debugLogHint
  // Reflect the persisted mode; no watcher, so nothing re-persists.
  if (seed.theme) themeMode.value = seed.theme
}

// Every backend push: a closed dialog takes it whole, an open one only where
// the user is not editing.
watch(
  () => props.config,
  (payload) => {
    if (payload) seedFromPayload(payload, !props.modelValue)
  },
  { immediate: true },
)
</script>
