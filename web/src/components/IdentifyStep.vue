<script setup lang="ts">
import { computed, ref } from 'vue'
import { buildPatientConsentText, type HisMode, type IdentifyResponse } from '../types/intake'
import { apiConfirmIdentity, apiIdentify } from '../api/intake-api'

const props = withDefaults(
  defineProps<{
    clinicName?: string
    hisMode?: HisMode
  }>(),
  {
    clinicName: '本診所',
    hisMode: 'standalone',
  }
)

const emit = defineEmits<{
  (e: 'ready', payload: { mode: string; expandSafetyBackground: boolean }): void
}>()

const consentText = computed(() => buildPatientConsentText(props.clinicName, props.hisMode))
const isStandalone = computed(() => props.hisMode === 'standalone')

const birthDate = ref('')
const identifier = ref('')
const consentAccepted = ref(false)
const loading = ref(false)
const errorMsg = ref('')

const pendingState = ref<IdentifyResponse | null>(null)
const supplementalInput = ref('')
const fallbackName = ref('')

async function onSubmitIdentify() {
  errorMsg.value = ''
  loading.value = true
  try {
    const res = await apiIdentify({
      birthDate: birthDate.value,
      identifier: identifier.value,
      consentAccepted: consentAccepted.value,
      consentVersion: '2026-12-v2',
    })

    if (res.requiresNameConfirm || res.requiresNameInput || res.requiresDisambiguation) {
      pendingState.value = res
      return
    }

    emit('ready', {
      mode: res.mode,
      expandSafetyBackground: res.expandSafetyBackground,
    })
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : '身分核對失敗，請重試'
  } finally {
    loading.value = false
  }
}

async function onConfirmMaskedName(confirmed: boolean) {
  errorMsg.value = ''
  loading.value = true
  try {
    const res = await apiConfirmIdentity({ confirmed })
    if (res.confirmed) {
      emit('ready', {
        mode: res.mode,
        expandSafetyBackground: pendingState.value?.expandSafetyBackground ?? false,
      })
    } else if (res.requiresNameInput && pendingState.value) {
      pendingState.value = {
        ...pendingState.value,
        mode: 'unmatched_fallback',
        requiresNameConfirm: false,
        requiresNameInput: true,
        expandSafetyBackground: true,
      }
    }
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : '確認失敗，請重試'
  } finally {
    loading.value = false
  }
}

async function onSubmitDisambiguation() {
  errorMsg.value = ''
  loading.value = true
  try {
    const res = await apiConfirmIdentity({ supplementalIdentifier: supplementalInput.value })
    emit('ready', {
      mode: res.mode,
      expandSafetyBackground: res.mode !== 'matched',
    })
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : '補充驗證失敗，請重試'
  } finally {
    loading.value = false
  }
}

async function onSubmitFallbackName(skip = false) {
  errorMsg.value = ''
  loading.value = true
  try {
    await apiConfirmIdentity({ fallbackName: skip ? '' : fallbackName.value })
    emit('ready', {
      mode: 'unmatched_fallback',
      expandSafetyBackground: true,
    })
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : '送出失敗，請重試'
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <div>
    <div v-if="errorMsg" class="error-banner" role="alert">{{ errorMsg }}</div>

    <!-- Step 0a: 雙格彈性輸入 -->
    <form v-if="!pendingState" class="card" @submit.prevent="onSubmitIdentify">
      <h2>步驟 1：簡單核對身分</h2>

      <div class="consent-box">
        <div>{{ consentText }}</div>
        <label class="consent-check">
          <input v-model="consentAccepted" type="checkbox" data-testid="consent-checkbox" />
          <span>我已了解並同意填寫診前問卷</span>
        </label>
      </div>

      <div style="margin-bottom: 14px">
        <label class="field-label" for="birth-input">1. 出生年月日</label>
        <span class="field-hint">民國或西元皆可，例如 520315 或 1963/03/15</span>
        <input
          id="birth-input"
          v-model="birthDate"
          class="text-input"
          inputmode="numeric"
          placeholder="例如：520315"
          required
          data-testid="birth-input"
        />
      </div>

      <div style="margin-bottom: 18px">
        <label class="field-label" for="id-input">
          {{ isStandalone ? '2. 姓名' : '2. 姓名 或 身分證後 4 碼（擇一即可）' }}
        </label>
        <span class="field-hint">
          {{
            isStandalone
              ? '請輸入中文姓名，方便診所人員核對您的問卷'
              : '手上有健保卡可直接輸入身分證最後 4 個數字，或直接輸入姓名'
          }}
        </span>
        <input
          id="id-input"
          v-model="identifier"
          class="text-input"
          :placeholder="isStandalone ? '例如：王小明' : '例如：王小明 或 6789'"
          required
          data-testid="identifier-input"
        />
      </div>

      <button
        type="submit"
        class="btn-primary"
        :disabled="loading || !consentAccepted || !birthDate.trim() || !identifier.trim()"
        data-testid="identify-submit"
      >
        {{ loading ? '核對中…' : '下一步：填寫問卷' }}
      </button>
    </form>

    <!-- Step 0b: 遮蔽姓名二次確認 -->
    <div v-else-if="pendingState.requiresNameConfirm" class="card" data-testid="masked-confirm-box">
      <h2>請確認是否為您本人</h2>
      <p style="font-size: 20px; margin: 12px 0 18px">
        請問您是 <strong>{{ pendingState.maskedName }}</strong> 嗎？
      </p>
      <button
        type="button"
        class="btn-primary"
        :disabled="loading"
        data-testid="confirm-yes"
        @click="onConfirmMaskedName(true)"
      >
        是的，開始填寫問卷
      </button>
      <button
        type="button"
        class="btn-secondary"
        :disabled="loading"
        data-testid="confirm-no"
        @click="onConfirmMaskedName(false)"
      >
        不是我，我要改填一般問卷
      </button>
    </div>

    <!-- Step 0c: 罕見撞號消歧 -->
    <form
      v-else-if="pendingState.requiresDisambiguation"
      class="card"
      @submit.prevent="onSubmitDisambiguation"
    >
      <h2>多一步確認即可</h2>
      <p class="field-hint">
        今日候診名單有兩位資料相近，請補輸入您的
        <strong>{{ pendingState.disambiguationHint === 'name' ? '中文姓名' : '身分證後 4 碼' }}</strong>
        以精準對應。
      </p>
      <input
        v-model="supplementalInput"
        class="text-input"
        style="margin-bottom: 14px"
        :placeholder="pendingState.disambiguationHint === 'name' ? '請輸入中文姓名' : '請輸入身分證後 4 碼'"
        required
      />
      <button type="submit" class="btn-primary" :disabled="loading || !supplementalInput.trim()">
        {{ loading ? '確認中…' : '確認並進入問卷' }}
      </button>
    </form>

    <!-- Step 0d: 未同步或初診補填姓名 -->
    <form
      v-else-if="pendingState.requiresNameInput"
      class="card"
      data-testid="fallback-name-box"
      @submit.prevent="onSubmitFallbackName(false)"
    >
      <h2>為您開啟一般診前問卷</h2>
      <p class="field-hint">
        看來您是初診或剛完成掛號（系統同步中）。請填寫您的姓名，待會進診間插健保卡時系統會自動對應：
      </p>
      <input
        v-model="fallbackName"
        class="text-input"
        style="margin-bottom: 14px"
        placeholder="請輸入您的姓名（選填）"
        data-testid="fallback-name-input"
      />
      <button type="submit" class="btn-primary" :disabled="loading">
        {{ loading ? '準備中…' : '進入問卷' }}
      </button>
      <button type="button" class="btn-secondary" :disabled="loading" @click="onSubmitFallbackName(true)">
        先略過姓名，直接填問卷
      </button>
    </form>
  </div>
</template>
