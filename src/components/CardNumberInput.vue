<template>
  <q-input
    :model-value="modelValue"
    :label="label"
    outlined
    dense
    maxlength="16"
    input-class="cb-mono"
    :error="!!modelValue && !!error"
    :error-message="error"
    :hint="hint === undefined ? undefined : newCardNumberHint(modelValue, error, hint)"
    :hide-bottom-space="hint === undefined"
    @update:model-value="(v) => emit('update:modelValue', String(v ?? '').toUpperCase())"
  >
    <template v-if="$slots.prepend" #prepend><slot name="prepend" /></template>
  </q-input>
</template>

<script setup lang="ts">
// The number field of a new card, upper-cased as it is typed. The caller
// checks the number (newCardNumberError) and passes the result in, since its
// save button needs the result too. Attributes such as `class` and
// `autofocus` go to the field.
import { newCardNumberHint } from './cardBoard'

defineProps<{
  modelValue: string
  /** What is wrong with the number (newCardNumberError), '' when it can be saved. */
  error: string
  label: string
  /**
   * Shown under the field while it is empty, replaced by 'Looks good' for a
   * valid number. Without it the field reserves no room below, and the
   * caller shows a hint of its own.
   */
  hint?: string | undefined
}>()

const emit = defineEmits<{
  'update:modelValue': [value: string]
}>()
</script>
