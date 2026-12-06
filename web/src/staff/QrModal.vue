<script setup lang="ts">
import { ref } from 'vue'
import { staffUrl } from './staff-api'

const qrSvgUrl = staffUrl('/api/staff/qr.svg')

const props = defineProps<{
  open: boolean
  intakeUrl: string
  clinicName: string
}>()

const emit = defineEmits<{
  (e: 'close'): void
}>()

const copied = ref(false)
const printing = ref(false)
const printError = ref('')

function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
}

async function copyUrl() {
  try {
    await navigator.clipboard.writeText(props.intakeUrl)
    copied.value = true
    setTimeout(() => {
      copied.value = false
    }, 2000)
  } catch {
    // Fallback ignored when clipboard permission unavailable
  }
}

async function printStandee() {
  printing.value = true
  printError.value = ''
  try {
    const resp = await fetch(qrSvgUrl, { credentials: 'include' })
    if (!resp.ok) throw new Error('無法取得 QR 圖檔')
    const svgText = await resp.text()

    const title = escapeHtml(props.clinicName || '本診所')
    const url = escapeHtml(props.intakeUrl)
    const html = `<!doctype html>
<html lang="zh-Hant-TW">
<head>
  <meta charset="UTF-8" />
  <title>${title}｜診前問卷 QR Code</title>
  <style>
    @page { size: A5 portrait; margin: 12mm; }
    body { font-family: 'Noto Sans TC', 'Microsoft JhengHei', sans-serif; color: #162425; text-align: center; padding: 18px; }
    .card { border: 2px solid #0f766e; border-radius: 18px; padding: 24px 20px; max-width: 420px; margin: 0 auto; }
    h1 { margin: 0 0 6px; font-size: 24px; color: #115e59; }
    .sub { margin: 0 0 18px; font-size: 16px; color: #526668; }
    .qr svg { width: 250px; height: 250px; display: block; margin: 0 auto 14px; }
    .steps { text-align: left; background: #f3f7f6; border-radius: 12px; padding: 12px 16px; font-size: 15px; line-height: 1.7; margin: 14px 0; }
    .url { font-size: 13px; color: #526668; word-break: break-all; }
  </style>
</head>
<body>
  <div class="card">
    <h1>${title}｜診前快速問卷</h1>
    <p class="sub">候診期間掃碼填寫，讓醫師進診間更快了解您的狀況</p>
    <div class="qr">${svgText}</div>
    <div class="steps">
      <div>1. 開啟手機相機掃描上方 QR Code</div>
      <div>2. 輸入「出生年月日」＋「姓名或身分證末 4 碼」</div>
      <div>3. 約 2 分鐘完成，進診間時醫師即可直接檢視</div>
    </div>
    <div class="url">${url}</div>
  </div>
</body>
</html>`

    const iframe = document.createElement('iframe')
    iframe.style.position = 'fixed'
    iframe.style.right = '0'
    iframe.style.bottom = '0'
    iframe.style.width = '0'
    iframe.style.height = '0'
    iframe.style.border = '0'
    document.body.appendChild(iframe)

    const doc = iframe.contentDocument
    if (!doc || !iframe.contentWindow) {
      iframe.remove()
      throw new Error('無法開啟列印預覽')
    }
    doc.open()
    doc.write(html)
    doc.close()

    iframe.contentWindow.focus()
    iframe.contentWindow.print()
    setTimeout(() => iframe.remove(), 2000)
  } catch (err) {
    printError.value = err instanceof Error ? err.message : '列印失敗'
  } finally {
    printing.value = false
  }
}
</script>

<template>
  <div
    v-if="open"
    class="modal-backdrop"
    role="dialog"
    aria-modal="true"
    data-testid="staff-qr-modal"
    @click.self="emit('close')"
  >
    <div class="modal-card" style="text-align: center">
      <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px">
        <h2 style="margin: 0; font-size: 18px; color: var(--primary-dark)">
          {{ clinicName || '本診所' }}｜診前問卷 QR Code
        </h2>
        <button type="button" class="btn" style="padding: 4px 10px" @click="emit('close')">
          ✕
        </button>
      </div>

      <p style="margin: 0 0 14px; color: var(--muted); font-size: 13.5px">
        請病人手機掃描，或列印置於櫃台／候診區
      </p>

      <div
        style="
          display: inline-block;
          padding: 12px;
          border: 1.5px solid var(--border);
          border-radius: 14px;
          background: #fff;
          margin-bottom: 12px;
        "
      >
        <img
          :src="qrSvgUrl"
          alt="診前問卷 QR Code"
          width="240"
          height="240"
          style="display: block"
          data-testid="staff-qr-img"
        />
      </div>

      <div style="font-size: 13px; color: var(--muted); margin-bottom: 14px; word-break: break-all">
        {{ intakeUrl }}
      </div>

      <div v-if="printError" class="error-box">{{ printError }}</div>

      <div style="display: flex; gap: 8px; justify-content: center; flex-wrap: wrap">
        <button
          type="button"
          class="btn btn-primary"
          :disabled="printing"
          data-testid="staff-qr-print-btn"
          @click="printStandee"
        >
          {{ printing ? '準備列印…' : '列印 QR Code 立牌' }}
        </button>
        <button type="button" class="btn" data-testid="staff-qr-copy-btn" @click="copyUrl">
          {{ copied ? '✓ 已複製網址' : '複製問卷網址' }}
        </button>
      </div>
    </div>
  </div>
</template>
