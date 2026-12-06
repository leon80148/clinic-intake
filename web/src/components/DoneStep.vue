<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { apiGetFeedbackPrefill, apiSubmitFeedbackOptIn } from '../api/intake-api'
import type { FeedbackPrefillResponse } from '../types/intake'

const props = withDefaults(
  defineProps<{
    clinicName?: string
  }>(),
  {
    clinicName: '本診所',
  }
)

const displayClinic = computed(() => props.clinicName?.trim() || '本診所')

const emit = defineEmits<{
  (e: 'restart'): void
}>()

const prefill = ref<FeedbackPrefillResponse | null>(null)
const consentAccepted = ref(false)
const phoneMode = ref<'on_file' | 'custom'>('on_file')
const customPhone = ref('')
const submitting = ref(false)
const submitted = ref(false)
const feedbackError = ref('')

onMounted(async () => {
  try {
    const res = await apiGetFeedbackPrefill()
    if (res?.ok && res.enabled) {
      prefill.value = res
      if (res.alreadyOptedIn) {
        submitted.value = true
      }
      if (!res.maskedPhone) {
        phoneMode.value = 'custom'
      }
    }
  } catch {
    // Keep completion page clean if feedback prefill is unavailable
  }
})

async function submitOptIn() {
  feedbackError.value = ''
  if (!consentAccepted.value) {
    feedbackError.value = '請先勾選同意接收回饋邀請'
    return
  }
  submitting.value = true
  try {
    const useOnFile = Boolean(prefill.value?.maskedPhone && phoneMode.value === 'on_file')
    await apiSubmitFeedbackOptIn({
      consentAccepted: true,
      useOnFilePhone: useOnFile,
      phone: phoneMode.value === 'custom' ? customPhone.value.trim() : undefined,
    })
    submitted.value = true
  } catch (err) {
    feedbackError.value = err instanceof Error ? err.message : '登記失敗，請檢查手機號碼'
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <div class="card" style="text-align: center; padding: 32px 20px" data-testid="done-screen">
    <div
      style="
        width: 68px;
        height: 68px;
        margin: 0 auto 16px;
        border-radius: 50%;
        background: var(--primary-soft);
        color: var(--primary);
        display: flex;
        align-items: center;
        justify-content: center;
        font-size: 36px;
        font-weight: 700;
      "
    >
      ✓
    </div>
    <h2 style="font-size: 22px; margin-bottom: 10px">問卷已送出，謝謝您！</h2>
    <p style="color: var(--muted); font-size: 17px; margin: 0 0 18px">
      請安心在候診區等候叫號。待會進診間插健保卡時，醫師就能直接看到您剛填寫的重點整理。
    </p>
    <p style="font-size: 14px; color: var(--muted); margin-bottom: 20px">
      若候診期間突然感到胸痛、呼吸困難或非常不舒服，請立即告知櫃台護理人員。
    </p>

    <section
      v-if="prefill?.enabled"
      class="card"
      style="text-align: left; background: var(--bg); margin: 18px 0 20px"
      data-testid="feedback-optin-card"
    >
      <h3 style="margin: 0 0 8px; font-size: 17px; color: var(--primary-dark)">
        看診後滿意度回饋（選填）
      </h3>

      <div
        v-if="submitted"
        style="color: var(--primary-dark); font-weight: 600; font-size: 16px"
        data-testid="feedback-optin-done"
      >
        ✓ 已登記！看診結束約 30 分鐘後會傳送一次回饋連結給您。
      </div>

      <template v-else-if="!prefill.lineBound && prefill.smsAvailable === false && prefill.hidePhoneWhenNoSms">
        <template v-if="prefill.clinicLineOaUrl">
          <p style="margin: 0 0 12px; font-size: 15px; color: var(--muted)">
            加入{{ displayClinic }}官方 LINE 並完成綁定後，每次看診完皆可自動收到滿意度回饋邀請與居家健康筆記。
          </p>
          <a
            :href="prefill.clinicLineOaUrl"
            target="_blank"
            rel="noopener noreferrer"
            class="btn-primary"
            style="display: flex; align-items: center; justify-content: center; text-decoration: none"
            data-testid="feedback-join-line-btn"
          >
            加入{{ displayClinic }}官方 LINE
          </a>
        </template>
        <p v-else style="margin: 0; font-size: 14px; color: var(--muted)">
          診所尚未開啟簡訊或官方 LINE 推播通道，本次無需填寫回饋聯絡方式。
        </p>
      </template>

      <template v-else>
        <p style="margin: 0 0 10px; font-size: 15px; color: var(--muted)">
          看完診約 30 分鐘後，我們想邀請您簡單給個星級評價，幫助診所越做越好（不影響本次看診）。
        </p>

        <label class="consent-check" style="margin-bottom: 12px">
          <input v-model="consentAccepted" type="checkbox" data-testid="feedback-consent-checkbox" />
          <span>我同意於看診結束後接收一次回饋邀請訊息（隨時可取消訂閱）</span>
        </label>

        <div
          v-if="prefill.lineBound"
          style="
            background: var(--primary-soft);
            padding: 10px 12px;
            border-radius: 10px;
            font-size: 15px;
            color: var(--primary-dark);
            margin-bottom: 12px;
          "
          data-testid="feedback-line-note"
        >
          ✓ 已偵測到您綁定{{ displayClinic }}官方 LINE，將優先透過 LINE 傳送，不需再輸入手機號碼。
        </div>

        <template v-else>
          <div v-if="prefill.maskedPhone" style="margin-bottom: 10px">
            <label style="display: flex; align-items: center; gap: 8px; margin-bottom: 8px; cursor: pointer">
              <input v-model="phoneMode" type="radio" value="on_file" />
              <span>使用診所留存手機（<strong>{{ prefill.maskedPhone }}</strong>）</span>
            </label>
            <label style="display: flex; align-items: center; gap: 8px; cursor: pointer">
              <input v-model="phoneMode" type="radio" value="custom" />
              <span>改填其他手機號碼</span>
            </label>
          </div>

          <div v-if="phoneMode === 'custom' || !prefill.maskedPhone" style="margin-bottom: 12px">
            <label class="field-label" style="font-size: 15px">手機號碼</label>
            <input
              v-model="customPhone"
              type="tel"
              inputmode="numeric"
              class="text-input"
              placeholder="例如 0912345678"
              data-testid="feedback-phone-input"
            />
          </div>
        </template>

        <div v-if="feedbackError" class="error-banner" style="margin-bottom: 10px">
          {{ feedbackError }}
        </div>

        <button
          type="button"
          class="btn-primary"
          :disabled="submitting"
          data-testid="feedback-optin-submit"
          @click="submitOptIn"
        >
          {{ submitting ? '登記中…' : '登記接收回饋邀請' }}
        </button>
      </template>
    </section>

    <button type="button" class="btn-secondary" @click="emit('restart')">
      幫同行家人填寫另一份問卷
    </button>
  </div>
</template>
