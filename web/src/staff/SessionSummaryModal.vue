<script setup lang="ts">
import { ref, watch } from 'vue'
import {
  apiStaffMarkCopied,
  apiStaffMarkFinished,
  apiStaffSessionDetail,
  type StaffSessionDetail,
} from './staff-api'

const props = defineProps<{
  sessionId: string | null
  feedbackEnabled: boolean
}>()

const emit = defineEmits<{
  (e: 'close'): void
  (e: 'updated'): void
}>()

const loading = ref(false)
const error = ref('')
const detail = ref<StaffSessionDetail | null>(null)
const copied = ref(false)
const finishing = ref(false)
const finishMsg = ref('')

async function load(id: string) {
  loading.value = true
  error.value = ''
  finishMsg.value = ''
  copied.value = false
  try {
    const res = await apiStaffSessionDetail(id)
    detail.value = res.detail
    emit('updated')
  } catch (err) {
    error.value = err instanceof Error ? err.message : '無法讀取問卷摘要'
  } finally {
    loading.value = false
  }
}

watch(
  () => props.sessionId,
  (id) => {
    detail.value = null
    if (id) {
      void load(id)
    }
  },
  { immediate: true }
)

async function onCopy() {
  if (!detail.value?.copyableText) return
  try {
    await navigator.clipboard.writeText(detail.value.copyableText)
    copied.value = true
    setTimeout(() => {
      copied.value = false
    }, 2200)
    await apiStaffMarkCopied(detail.value.sessionId)
    emit('updated')
  } catch {
    error.value = '無法寫入剪貼簿，請改用手動反白複製下方文字'
  }
}

async function onMarkFinished() {
  if (!detail.value) return
  finishing.value = true
  finishMsg.value = ''
  error.value = ''
  try {
    const res = await apiStaffMarkFinished(detail.value.sessionId)
    if (res.scheduled) {
      finishMsg.value = '✓ 已標記完診並排程看診後回饋邀請'
      if (detail.value) {
        detail.value = { ...detail.value, feedbackStatus: 'scheduled' }
      }
      emit('updated')
    } else {
      finishMsg.value = '無待排程回饋（未留聯絡方式或已排程）'
    }
  } catch (err) {
    error.value = err instanceof Error ? err.message : '標記完診失敗'
  } finally {
    finishing.value = false
  }
}
</script>

<template>
  <div
    v-if="sessionId"
    class="modal-backdrop"
    role="dialog"
    aria-modal="true"
    data-testid="session-summary-modal"
    @click.self="emit('close')"
  >
    <div class="modal-card" style="max-width: 720px; width: 95vw; max-height: 88vh; overflow-y: auto">
      <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px">
        <h2 style="margin: 0; font-size: 18px; color: var(--primary-dark)">
          診前問卷摘要{{ detail ? `｜${detail.maskedName}` : '' }}
        </h2>
        <button type="button" class="btn" style="padding: 4px 10px" @click="emit('close')">✕</button>
      </div>

      <div v-if="loading" style="padding: 24px; text-align: center; color: var(--muted)">
        讀取問卷整理中…
      </div>
      <div v-if="error" class="error-box">{{ error }}</div>

      <template v-if="detail && !loading">
        <div
          v-if="detail.redFlags.length > 0"
          class="alert-red-flag"
          style="margin-bottom: 12px"
          data-testid="modal-red-flags"
        >
          <span>
            🔴 紅旗警訊：{{ detail.redFlags.map((r) => r.label).join('、') }}
          </span>
        </div>

        <div style="display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 12px; font-size: 13px; color: var(--muted)">
          <span>就診日：{{ detail.visitDate }}</span>
          <span v-if="detail.kcstmr">・病歷號：<code>{{ detail.kcstmr }}</code></span>
          <span>・填寫狀態：{{ detail.status }}</span>
          <span v-if="detail.feedbackStatus">・回饋狀態：{{ detail.feedbackStatus }}</span>
        </div>

        <section
          v-if="detail.summary"
          style="background: var(--bg); border-radius: 10px; padding: 12px 14px; margin-bottom: 12px"
        >
          <div style="font-weight: 700; color: var(--primary-dark); margin-bottom: 6px">客觀重點摘要</div>
          <div style="font-size: 14px; line-height: 1.65; display: grid; gap: 4px">
            <div><strong>主訴：</strong>{{ detail.summary.chiefComplaintSummary }}</div>
            <div><strong>居家量測：</strong>{{ detail.summary.homeMeasurementsSummary }}</div>
            <div><strong>用藥與變化：</strong>{{ detail.summary.medicationAndChangesSummary }}</div>
            <div v-if="detail.summary.patientTopQuestion">
              <strong>最想問醫師：</strong>{{ detail.summary.patientTopQuestion }}
            </div>
          </div>
        </section>

        <section
          v-if="detail.step2Questions.length > 0"
          style="border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px; margin-bottom: 12px"
        >
          <div style="font-weight: 700; margin-bottom: 6px">第 2 頁補充問答</div>
          <div style="display: grid; gap: 8px; font-size: 14px">
            <div v-for="q in detail.step2Questions" :key="q.id">
              <div style="font-weight: 600">{{ q.prompt }}</div>
              <div style="color: var(--primary-dark)">
                {{
                  (() => {
                    const a = detail.step2Answers.find((x) => x.questionId === q.id)
                    if (!a) return '未作答'
                    const parts = [...a.selectedOptions]
                    if (a.freeText) parts.push(a.freeText)
                    return parts.join('、') || '未作答'
                  })()
                }}
              </div>
            </div>
          </div>
        </section>

        <section style="margin-bottom: 14px">
          <div style="font-weight: 700; margin-bottom: 6px">HIS 病歷 S 段文字</div>
          <textarea
            :value="detail.copyableText"
            readonly
            rows="6"
            class="input"
            style="width: 100%; font-family: inherit; line-height: 1.55"
            data-testid="copyable-subjective-text"
          />
        </section>

        <div
          v-if="finishMsg"
          style="
            background: var(--primary-soft);
            color: var(--primary-dark);
            border-radius: 8px;
            padding: 8px 12px;
            margin-bottom: 10px;
            font-weight: 600;
          "
        >
          {{ finishMsg }}
        </div>

        <div style="display: flex; gap: 8px; flex-wrap: wrap; justify-content: flex-end">
          <button
            v-if="feedbackEnabled && detail.feedbackStatus === 'waiting_visit'"
            type="button"
            class="btn"
            :disabled="finishing"
            data-testid="modal-mark-finished-btn"
            @click="onMarkFinished"
          >
            {{ finishing ? '排程中…' : '標記完診（排程回饋）' }}
          </button>
          <button
            type="button"
            class="btn btn-primary"
            :disabled="!detail.copyableText"
            data-testid="modal-copy-summary-btn"
            @click="onCopy"
          >
            {{ copied ? '✓ 已複製摘要文字' : '一鍵複製病歷摘要' }}
          </button>
        </div>
      </template>
    </div>
  </div>
</template>
