<script setup lang="ts">
import { onMounted, ref } from 'vue'
import {
  apiGetFeedbackPage,
  apiMarkGoogleClick,
  apiOptOutFeedback,
  apiSubmitFeedbackRating,
} from '../api/intake-api'
import type { FeedbackPageInfo } from '../types/intake'

const props = defineProps<{
  token: string
}>()

const loading = ref(true)
const loadError = ref('')
const info = ref<FeedbackPageInfo | null>(null)
const selectedRating = ref<number | null>(null)
const comment = ref('')
const submitting = ref(false)
const submitError = ref('')
const routedTo = ref<'google_cta' | 'internal_with_link' | null>(null)
const optedOutDone = ref(false)

onMounted(async () => {
  try {
    const res = await apiGetFeedbackPage(props.token)
    info.value = res
    if (res.alreadyRated && res.routedTo) {
      selectedRating.value = res.rating
      routedTo.value = res.routedTo
    }
    if (res.optedOut) {
      optedOutDone.value = true
    }
  } catch (err) {
    loadError.value = err instanceof Error ? err.message : '無法讀取回饋頁面'
  } finally {
    loading.value = false
  }
})

async function submitRating(rating: number, note?: string) {
  submitError.value = ''
  submitting.value = true
  try {
    const res = await apiSubmitFeedbackRating(props.token, rating, note)
    selectedRating.value = res.rating
    routedTo.value = res.routedTo
    if (info.value) {
      info.value.googleReviewUrl = res.googleReviewUrl
      info.value.alreadyRated = true
    }
  } catch (err) {
    submitError.value = err instanceof Error ? err.message : '送出失敗，請稍後再試'
  } finally {
    submitting.value = false
  }
}

async function onPickStar(star: number) {
  if (submitting.value) return
  if (star === 5) {
    // 5 星直接送出並引導 Google，不要求先在站內打字避免重複輸入
    await submitRating(5)
  } else {
    selectedRating.value = star
    submitError.value = ''
  }
}

async function onSubmitLowStar() {
  if (!selectedRating.value || submitting.value) return
  await submitRating(selectedRating.value, comment.value.trim() || undefined)
}

function onClickGoogleLink() {
  void apiMarkGoogleClick(props.token).catch(() => {})
}

async function onOptOut() {
  try {
    await apiOptOutFeedback(props.token)
    optedOutDone.value = true
  } catch (err) {
    submitError.value = err instanceof Error ? err.message : '取消訂閱失敗'
  }
}
</script>

<template>
  <section class="card" style="padding: 24px 18px" data-testid="feedback-page">
    <div v-if="loading" style="text-align: center; padding: 24px; color: var(--muted)">
      載入中…
    </div>

    <div v-else-if="loadError" class="error-banner" role="alert" data-testid="feedback-load-error">
      {{ loadError }}
    </div>

    <div v-else-if="optedOutDone" style="text-align: center; padding: 16px 0" data-testid="feedback-opted-out">
      <h2>已為您取消回饋邀請</h2>
      <p style="color: var(--muted); font-size: 16px">
        感謝您的告知，之後不會再傳送看診回饋訊息給您。祝您身體健康！
      </p>
    </div>

    <div v-else-if="info?.expired" style="text-align: center; padding: 16px 0" data-testid="feedback-expired">
      <h2>回饋連結已超過填寫期限</h2>
      <p style="color: var(--muted); font-size: 16px">
        感謝您蒞臨{{ info.clinicName }}，若有任何建議歡迎隨時向櫃台或診所官方 LINE 反映。
      </p>
    </div>

    <div v-else-if="routedTo === 'google_cta'" style="text-align: center" data-testid="feedback-google-cta">
      <div style="font-size: 42px; margin-bottom: 8px">⭐⭐⭐⭐⭐</div>
      <h2>非常感謝您的 5 星肯定！</h2>
      <p style="color: var(--muted); font-size: 16px; margin-bottom: 20px">
        您的鼓勵對{{ info?.clinicName }}團隊非常重要。只要點擊下方按鈕，即可直接前往 Google 商家留下您的評價（不需重複填寫文字）。
      </p>
      <a
        :href="info?.googleReviewUrl"
        target="_blank"
        rel="noopener noreferrer"
        class="btn-primary"
        style="
          display: flex;
          align-items: center;
          justify-content: center;
          text-decoration: none;
        "
        data-testid="google-review-cta-btn"
        @click="onClickGoogleLink"
      >
        前往 Google 留下評價
      </a>
    </div>

    <div
      v-else-if="routedTo === 'internal_with_link'"
      style="text-align: center"
      data-testid="feedback-internal-done"
    >
      <h2>感謝您的寶貴意見</h2>
      <p style="color: var(--text); font-size: 16px; margin-bottom: 18px">
        我們已即時將您的回饋通知{{ info?.clinicName }}院方主管與醫師，團隊會盡速檢討與改善。
      </p>
      <p style="font-size: 13px; color: var(--muted); margin-top: 22px">
        如仍希望公開留言，也可前往
        <a
          :href="info?.googleReviewUrl"
          target="_blank"
          rel="noopener noreferrer"
          style="color: var(--muted); text-decoration: underline"
          data-testid="subtle-google-link"
          @click="onClickGoogleLink"
        >
          Google 商家評論
        </a>
        。
      </p>
    </div>

    <div v-else data-testid="feedback-rating-step">
      <h2 style="text-align: center; margin-bottom: 6px">本次看診體驗如何？</h2>
      <p style="text-align: center; color: var(--muted); font-size: 15px; margin: 0 0 18px">
        感謝您 {{ info?.visitDate }} 蒞臨{{ info?.clinicName }}，請點擊下方星星評分：
      </p>

      <div
        style="display: flex; justify-content: center; gap: 10px; margin-bottom: 18px"
        role="group"
        aria-label="星級評分"
      >
        <button
          v-for="star in [1, 2, 3, 4, 5]"
          :key="star"
          type="button"
          :disabled="submitting"
          :data-testid="`star-btn-${star}`"
          :style="{
            width: '54px',
            height: '58px',
            borderRadius: '12px',
            border: selectedRating === star ? '2px solid var(--primary)' : '1.5px solid var(--border)',
            background: selectedRating && star <= selectedRating ? '#fef3c7' : '#fff',
            fontSize: '26px',
            cursor: 'pointer',
            display: 'flex',
            flexDirection: 'column',
            alignItems: 'center',
            justifyContent: 'center',
            lineHeight: 1.1,
          }"
          @click="onPickStar(star)"
        >
          <span>{{ selectedRating && star <= selectedRating ? '★' : '☆' }}</span>
          <span style="font-size: 12px; color: var(--muted)">{{ star }}</span>
        </button>
      </div>

      <div v-if="selectedRating && selectedRating <= 4" data-testid="low-star-comment-box">
        <label class="field-label" style="font-size: 16px">
          請問這次看診哪裡可以做得更好？（選填，將直接通知院方）
        </label>
        <textarea
          v-model="comment"
          rows="4"
          maxlength="1000"
          class="textarea-input"
          placeholder="例如候診時間、流程引導、環境或溝通細節…"
          style="margin-bottom: 12px"
          data-testid="feedback-comment-input"
        />
        <button
          type="button"
          class="btn-primary"
          :disabled="submitting"
          data-testid="feedback-submit-low"
          @click="onSubmitLowStar"
        >
          {{ submitting ? '送出中…' : '送出意見給院方' }}
        </button>
      </div>

      <div v-if="submitError" class="error-banner" style="margin-top: 12px">
        {{ submitError }}
      </div>

      <div style="text-align: center; margin-top: 20px">
        <button
          type="button"
          style="
            background: none;
            border: none;
            color: var(--muted);
            font-size: 13px;
            text-decoration: underline;
            cursor: pointer;
          "
          data-testid="feedback-optout-btn"
          @click="onOptOut"
        >
          不再收到回饋邀請
        </button>
      </div>
    </div>
  </section>
</template>
