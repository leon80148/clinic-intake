<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import {
  apiStaffChangePassword,
  apiStaffGetSettings,
  apiStaffSaveSettings,
  apiStaffTestAi,
  apiStaffTestEmail,
  apiStaffTestHis,
  apiStaffTestLine,
  type EditableSettings,
  type IntegrationStatus,
  type SecretsPatch,
  type SecretSource,
  type SecretSources,
  type StaffRole,
} from './staff-api'

const props = defineProps<{
  hidePasswordSection?: boolean
}>()

const emit = defineEmits<{
  (e: 'settings-updated', settings: EditableSettings): void
}>()

type SecretKey = keyof SecretSources

const loading = ref(true)
const saving = ref(false)
const loadError = ref('')
const saveMsg = ref('')
const saveErr = ref('')

const form = reactive<EditableSettings>({
  clinicName: '本診所',
  feedbackEnabled: false,
  googleReviewUrl: '',
  feedbackDelayMinutes: 30,
  feedbackSendWindow: '09:00-21:00',
  feedbackMinDaysBetween: 30,
  feedbackAlertTo: '',
  clinicLineOaUrl: '',
  hidePhoneWhenNoSms: true,
  retentionDays: 30,
  includeCompletedRegistrations: false,
  publicBaseUrl: '',
  staffBaseUrl: '',
  ddxAutoEnabled: false,
  aiProvider: 'openai',
  aiBaseUrl: 'https://api.openai.com/v1',
  aiModel: 'gpt-4o-mini',
  aiSummaryModel: 'gpt-4o-mini',
  aiStep2TimeoutMs: 8000,
  aiSummaryTimeoutMs: 20000,
  lineGatewayBaseUrl: '',
  smtpHost: 'smtp.gmail.com',
  smtpPort: 587,
  smtpUser: '',
  smtpFrom: '',
  smsProvider: 'none',
  smsApiUrl: '',
  smsUser: '',
})

const secretSources = reactive<SecretSources>({
  aiApiKey: 'unset',
  smtpPassword: 'unset',
  lineGatewayApiKey: 'unset',
  smsPassword: 'unset',
  smsBearerToken: 'unset',
})

const secretDrafts = reactive<Record<SecretKey, string>>({
  aiApiKey: '',
  smtpPassword: '',
  lineGatewayApiKey: '',
  smsPassword: '',
  smsBearerToken: '',
})

const pendingClears = reactive<Record<SecretKey, boolean>>({
  aiApiKey: false,
  smtpPassword: false,
  lineGatewayApiKey: false,
  smsPassword: false,
  smsBearerToken: false,
})

const status = ref<IntegrationStatus | null>(null)

const testingAi = ref(false)
const aiTestMsg = ref('')
const testingEmail = ref(false)
const emailTestMsg = ref('')
const testingLine = ref(false)
const lineTestMsg = ref('')
const testingHis = ref(false)
const hisTestMsg = ref('')

const pwRole = ref<StaffRole>('frontdesk')
const pwNew = ref('')
const pwConfirm = ref('')
const pwSaving = ref(false)
const pwMsg = ref('')
const pwErr = ref('')

const AI_PRESETS: Array<{ id: string; label: string; baseUrl: string; model: string }> = [
  { id: 'openai', label: 'OpenAI', baseUrl: 'https://api.openai.com/v1', model: 'gpt-4o-mini' },
  {
    id: 'gemini',
    label: 'Gemini',
    baseUrl: 'https://generativelanguage.googleapis.com/v1beta/openai',
    model: 'gemini-2.5-flash',
  },
  {
    id: 'anthropic',
    label: 'Anthropic',
    baseUrl: 'https://api.anthropic.com/v1',
    model: 'claude-sonnet-4-5',
  },
  { id: 'custom', label: '自訂', baseUrl: '', model: '' },
]

function selectAiProvider(presetId: string) {
  form.aiProvider = presetId
  const preset = AI_PRESETS.find((p) => p.id === presetId)
  if (preset && preset.baseUrl) {
    form.aiBaseUrl = preset.baseUrl
    form.aiModel = preset.model
    form.aiSummaryModel = preset.model
  }
}

function sourceLabel(key: SecretKey): string {
  if (pendingClears[key]) return '將於儲存時清除'
  const src: SecretSource = secretSources[key]
  if (src === 'db') return '已加密儲存'
  if (src === 'env') return '環境變數'
  return '未設定'
}

function sourceClass(key: SecretKey): string {
  if (pendingClears[key]) return 'unset'
  return secretSources[key]
}

function secretPlaceholder(key: SecretKey): string {
  if (pendingClears[key]) return '儲存後將清除此密鑰'
  if (secretSources[key] !== 'unset') return '已設定（留空維持原值）'
  return '輸入新密鑰'
}

function onSecretInput(key: SecretKey) {
  if (secretDrafts[key].trim()) {
    pendingClears[key] = false
  }
}

function toggleClearSecret(key: SecretKey) {
  if (pendingClears[key]) {
    pendingClears[key] = false
  } else {
    secretDrafts[key] = ''
    pendingClears[key] = true
  }
}

const hasDirtySecrets = computed(() =>
  (Object.keys(secretDrafts) as SecretKey[]).some(
    (k) => pendingClears[k] || secretDrafts[k].trim().length > 0
  )
)

async function load(silent = false) {
  if (!silent) loading.value = true
  loadError.value = ''
  try {
    const res = await apiStaffGetSettings()
    Object.assign(form, res.settings)
    if (res.secretSources) {
      Object.assign(secretSources, res.secretSources)
    }
    status.value = res.status
  } catch (err) {
    if (!silent) {
      loadError.value = err instanceof Error ? err.message : '無法讀取設定'
    }
  } finally {
    if (!silent) loading.value = false
  }
}

onMounted(() => {
  void load()
})

async function onSaveSettings() {
  saving.value = true
  saveMsg.value = ''
  saveErr.value = ''
  try {
    const secretsPatch: SecretsPatch = {}
    for (const key of Object.keys(secretDrafts) as SecretKey[]) {
      if (pendingClears[key]) {
        secretsPatch[key] = { action: 'clear' }
      } else {
        const trimmed = secretDrafts[key].trim()
        if (trimmed) {
          secretsPatch[key] = { action: 'set', value: trimmed }
        }
      }
    }

    const payload: EditableSettings & { secrets?: SecretsPatch } = { ...form }
    if (Object.keys(secretsPatch).length > 0) {
      payload.secrets = secretsPatch
    }

    const res = await apiStaffSaveSettings(payload)
    Object.assign(form, res.settings)
    if (res.secretSources) {
      Object.assign(secretSources, res.secretSources)
    }
    for (const key of Object.keys(secretDrafts) as SecretKey[]) {
      secretDrafts[key] = ''
      pendingClears[key] = false
    }
    saveMsg.value = '✓ 已儲存並即時生效'
    emit('settings-updated', res.settings)
    await load(true)
  } catch (err) {
    saveErr.value = err instanceof Error ? err.message : '儲存失敗'
  } finally {
    saving.value = false
  }
}

async function onTestAi() {
  testingAi.value = true
  aiTestMsg.value = ''
  try {
    const res = await apiStaffTestAi()
    aiTestMsg.value = `✓ ${res.model ?? form.aiModel}（${res.latencyMs ?? 0}ms）`
  } catch (err) {
    aiTestMsg.value = `✕ ${err instanceof Error ? err.message : '連線失敗'}`
  } finally {
    testingAi.value = false
  }
}

async function onTestLine() {
  testingLine.value = true
  lineTestMsg.value = ''
  try {
    const res = await apiStaffTestLine()
    const rem = res.quota?.remaining
    const val = res.quota?.value
    lineTestMsg.value =
      rem !== null && rem !== undefined ? `✓ 剩餘 ${rem} / ${val ?? '?'} 則` : '✓ 連線正常'
  } catch (err) {
    lineTestMsg.value = `✕ ${err instanceof Error ? err.message : '連線失敗'}`
  } finally {
    testingLine.value = false
  }
}

async function onTestEmail() {
  testingEmail.value = true
  emailTestMsg.value = ''
  try {
    const res = await apiStaffTestEmail()
    emailTestMsg.value = `✓ 已寄至 ${res.sentTo.join('、')}`
  } catch (err) {
    emailTestMsg.value = `✕ ${err instanceof Error ? err.message : '寄送失敗'}`
  } finally {
    testingEmail.value = false
  }
}

async function onTestHis() {
  testingHis.value = true
  hisTestMsg.value = ''
  try {
    const res = await apiStaffTestHis()
    hisTestMsg.value = `${res.ok ? '✓' : '✕'} [${res.mode}] ${res.detail}`
  } catch (err) {
    hisTestMsg.value = `✕ ${err instanceof Error ? err.message : '連線失敗'}`
  } finally {
    testingHis.value = false
  }
}

async function onChangePassword() {
  pwMsg.value = ''
  pwErr.value = ''
  if (pwNew.value.trim().length < 8) {
    pwErr.value = '新密碼至少 8 字元'
    return
  }
  if (pwNew.value !== pwConfirm.value) {
    pwErr.value = '兩次輸入密碼不一致'
    return
  }
  pwSaving.value = true
  try {
    await apiStaffChangePassword(pwRole.value, pwNew.value.trim())
    pwNew.value = ''
    pwConfirm.value = ''
    pwMsg.value = `✓ 已更新${pwRole.value === 'admin' ? '管理者' : '櫃台'}密碼`
  } catch (err) {
    pwErr.value = err instanceof Error ? err.message : '密碼更新失敗'
  } finally {
    pwSaving.value = false
  }
}
</script>

<template>
  <div>
    <div v-if="loadError" class="error-box">{{ loadError }}</div>
    <div v-if="loading" class="panel" style="color: var(--muted)">載入設定中…</div>

    <template v-else>
      <div class="status-strip" v-if="status">
        <span class="badge badge-info">HIS：{{ status.hisMode }}</span>
        <span class="badge" :class="status.aiConfigured ? 'badge-ok' : 'badge-muted'">
          AI：{{ status.aiConfigured ? status.aiModel : '未設定' }}
        </span>
        <span class="badge" :class="status.lineGatewayConfigured ? 'badge-ok' : 'badge-muted'">
          LINE：{{ status.lineGatewayConfigured ? '就緒' : '未設定' }}
        </span>
        <span class="badge" :class="status.smtpConfigured ? 'badge-ok' : 'badge-muted'">
          Email：{{ status.smtpConfigured ? '就緒' : '未設定' }}
        </span>
        <span class="badge" :class="status.smsConfigured ? 'badge-ok' : 'badge-muted'">
          SMS：{{ status.smsConfigured ? status.smsProvider : '停用' }}
        </span>
      </div>

      <form @submit.prevent="onSaveSettings">
      <!-- 1. Clinic & Operations -->
      <section class="settings-card">
        <div class="settings-card-head">
          <h2>診所與基本運作</h2>
          <div style="display: flex; gap: 8px; align-items: center; flex-wrap: wrap">
            <span v-if="hisTestMsg" class="field-hint">{{ hisTestMsg }}</span>
            <button
              type="button"
              class="btn"
              :disabled="testingHis"
              data-testid="test-his-btn"
              @click="onTestHis"
            >
              {{ testingHis ? '測試中…' : '測試 HIS' }}
            </button>
          </div>
        </div>

        <div class="settings-grid">
          <div class="field">
            <label>診所名稱</label>
            <input
              v-model="form.clinicName"
              type="text"
              class="input"
              data-testid="setting-clinic-name"
            />
          </div>

          <div class="field">
            <label>資料保留天數</label>
            <input
              v-model.number="form.retentionDays"
              type="number"
              min="1"
              max="3650"
              class="input"
              data-testid="setting-retention-days"
            />
          </div>

          <div class="field">
            <label>病人公開網址</label>
            <input
              v-model="form.publicBaseUrl"
              type="url"
              class="input"
              placeholder="https://intake.example.tw"
            />
          </div>

          <div class="field">
            <label>工作人員網址</label>
            <input
              v-model="form.staffBaseUrl"
              type="url"
              class="input"
              placeholder="https://hub.example.tw:8443/ui/intake"
            />
          </div>

          <div class="field">
            <label class="check-row">
              <input v-model="form.includeCompletedRegistrations" type="checkbox" />
              <span>已完診當日掛號仍可填寫問卷</span>
            </label>
          </div>

          <div class="field">
            <label class="check-row">
              <input v-model="form.ddxAutoEnabled" type="checkbox" />
              <span>背景自動產生鑑別診斷參考</span>
            </label>
          </div>
        </div>
      </section>

      <!-- 2. AI Engine -->
      <section class="settings-card">
        <div class="settings-card-head">
          <h2>AI 問卷與摘要</h2>
          <div style="display: flex; gap: 8px; align-items: center; flex-wrap: wrap">
            <span v-if="aiTestMsg" class="field-hint">{{ aiTestMsg }}</span>
            <button
              type="button"
              class="btn"
              :disabled="testingAi"
              data-testid="test-ai-btn"
              @click="onTestAi"
            >
              {{ testingAi ? '測試中…' : '測試 AI' }}
            </button>
          </div>
        </div>

        <div class="settings-grid">
          <div class="field field-full">
            <label>AI 供應商預設</label>
            <div class="provider-pills" data-testid="setting-ai-provider">
              <button
                v-for="p in AI_PRESETS"
                :key="p.id"
                type="button"
                class="pill-btn"
                :class="{ active: form.aiProvider === p.id }"
                :data-testid="`ai-preset-${p.id}`"
                @click="selectAiProvider(p.id)"
              >
                {{ p.label }}
              </button>
            </div>
          </div>

          <div class="field">
            <label>API Base URL</label>
            <input
              v-model="form.aiBaseUrl"
              type="url"
              class="input"
              placeholder="https://api.openai.com/v1"
              data-testid="setting-ai-base-url"
            />
          </div>

          <div class="field">
            <label>
              <span>API Key</span>
              <span class="source-chip" :class="sourceClass('aiApiKey')">
                {{ sourceLabel('aiApiKey') }}
              </span>
            </label>
            <div class="secret-row">
              <input
                v-model="secretDrafts.aiApiKey"
                type="password"
                autocomplete="new-password"
                class="input"
                :placeholder="secretPlaceholder('aiApiKey')"
                data-testid="setting-ai-api-key"
                @input="onSecretInput('aiApiKey')"
              />
              <button
                v-if="
                  secretSources.aiApiKey !== 'unset' ||
                  secretDrafts.aiApiKey.length > 0 ||
                  pendingClears.aiApiKey
                "
                type="button"
                class="btn btn-danger-ghost"
                data-testid="clear-ai-api-key-btn"
                @click="toggleClearSecret('aiApiKey')"
              >
                {{ pendingClears.aiApiKey ? '取消清除' : '清除' }}
              </button>
            </div>
          </div>

          <div class="field">
            <label>第 2 頁問答模型</label>
            <input v-model="form.aiModel" type="text" class="input" placeholder="gpt-4o-mini" />
          </div>

          <div class="field">
            <label>醫師摘要模型</label>
            <input
              v-model="form.aiSummaryModel"
              type="text"
              class="input"
              placeholder="同主模型"
            />
          </div>

          <div class="field">
            <label>互動問卷逾時（ms）</label>
            <input
              v-model.number="form.aiStep2TimeoutMs"
              type="number"
              min="1000"
              max="120000"
              step="500"
              class="input"
            />
          </div>

          <div class="field">
            <label>摘要生成逾時（ms）</label>
            <input
              v-model.number="form.aiSummaryTimeoutMs"
              type="number"
              min="1000"
              max="120000"
              step="500"
              class="input"
            />
          </div>
        </div>
      </section>

      <!-- 3. Post-visit Feedback -->
      <section class="settings-card">
        <div class="settings-card-head">
          <h2>看診回饋與導流</h2>
          <label class="check-row" style="padding: 0">
            <input
              v-model="form.feedbackEnabled"
              type="checkbox"
              data-testid="setting-feedback-enabled"
            />
            <span>啟用看診後回饋</span>
          </label>
        </div>

        <div class="settings-grid">
          <div class="field">
            <label>Google 評論連結</label>
            <input
              v-model="form.googleReviewUrl"
              type="url"
              class="input"
              placeholder="https://g.page/r/.../review"
              data-testid="setting-google-url"
            />
          </div>

          <div class="field">
            <label>診所官方 LINE 連結</label>
            <input
              v-model="form.clinicLineOaUrl"
              type="url"
              class="input"
              placeholder="https://lin.ee/..."
            />
          </div>

          <div class="field">
            <label>完診後延遲發送（分鐘）</label>
            <input
              v-model.number="form.feedbackDelayMinutes"
              type="number"
              min="0"
              max="1440"
              class="input"
              data-testid="setting-delay-minutes"
            />
          </div>

          <div class="field">
            <label>允許發送時段（HH:MM-HH:MM）</label>
            <input
              v-model="form.feedbackSendWindow"
              type="text"
              class="input"
              placeholder="09:00-21:00"
            />
          </div>

          <div class="field">
            <label>重複邀請冷卻天數</label>
            <input
              v-model.number="form.feedbackMinDaysBetween"
              type="number"
              min="1"
              max="365"
              class="input"
            />
          </div>

          <div class="field">
            <label>低星告警收件信箱（逗號分隔）</label>
            <input
              v-model="form.feedbackAlertTo"
              type="text"
              class="input"
              placeholder="owner@clinic.tw"
            />
          </div>

          <div class="field field-full">
            <label class="check-row">
              <input v-model="form.hidePhoneWhenNoSms" type="checkbox" />
              <span>未啟用簡訊或未綁定 LINE 時隱藏手機欄位</span>
            </label>
          </div>
        </div>
      </section>

      <!-- 4. Messaging Channels -->
      <section class="settings-card">
        <div class="settings-card-head">
          <h2>通知通道（LINE / Email / SMS）</h2>
        </div>

        <!-- LINE Gateway -->
        <div class="channel-block">
          <div class="channel-head">
            <span>LINE Gateway</span>
            <div style="display: flex; gap: 8px; align-items: center">
              <span v-if="lineTestMsg" class="field-hint">{{ lineTestMsg }}</span>
              <button type="button" class="btn" :disabled="testingLine" @click="onTestLine">
                {{ testingLine ? '測試中…' : '測試 LINE' }}
              </button>
            </div>
          </div>
          <div class="settings-grid">
            <div class="field">
              <label>Gateway URL</label>
              <input
                v-model="form.lineGatewayBaseUrl"
                type="url"
                class="input"
                placeholder="https://line-gateway.yourclinic.example"
              />
            </div>
            <div class="field">
              <label>
                <span>Gateway API Key</span>
                <span class="source-chip" :class="sourceClass('lineGatewayApiKey')">
                  {{ sourceLabel('lineGatewayApiKey') }}
                </span>
              </label>
              <div class="secret-row">
                <input
                  v-model="secretDrafts.lineGatewayApiKey"
                  type="password"
                  autocomplete="new-password"
                  class="input"
                  :placeholder="secretPlaceholder('lineGatewayApiKey')"
                  @input="onSecretInput('lineGatewayApiKey')"
                />
                <button
                  v-if="
                    secretSources.lineGatewayApiKey !== 'unset' ||
                    secretDrafts.lineGatewayApiKey.length > 0 ||
                    pendingClears.lineGatewayApiKey
                  "
                  type="button"
                  class="btn btn-danger-ghost"
                  @click="toggleClearSecret('lineGatewayApiKey')"
                >
                  {{ pendingClears.lineGatewayApiKey ? '取消清除' : '清除' }}
                </button>
              </div>
            </div>
          </div>
        </div>

        <!-- Email SMTP -->
        <div class="channel-block">
          <div class="channel-head">
            <span>Email（SMTP）</span>
            <div style="display: flex; gap: 8px; align-items: center">
              <span v-if="emailTestMsg" class="field-hint">{{ emailTestMsg }}</span>
              <button type="button" class="btn" :disabled="testingEmail" @click="onTestEmail">
                {{ testingEmail ? '寄送中…' : '測試寄信' }}
              </button>
            </div>
          </div>
          <div class="settings-grid">
            <div class="field">
              <label>SMTP 主機</label>
              <input
                v-model="form.smtpHost"
                type="text"
                class="input"
                placeholder="smtp.gmail.com"
                data-testid="setting-smtp-host"
              />
            </div>
            <div class="field">
              <label>SMTP 連接埠</label>
              <input v-model.number="form.smtpPort" type="number" min="1" max="65535" class="input" />
            </div>
            <div class="field">
              <label>SMTP 帳號</label>
              <input
                v-model="form.smtpUser"
                type="text"
                class="input"
                placeholder="clinic@gmail.com"
              />
            </div>
            <div class="field">
              <label>寄件者顯示信箱（選填）</label>
              <input v-model="form.smtpFrom" type="email" class="input" placeholder="預設同帳號" />
            </div>
            <div class="field field-full">
              <label>
                <span>SMTP 密碼／應用程式密碼</span>
                <span class="source-chip" :class="sourceClass('smtpPassword')">
                  {{ sourceLabel('smtpPassword') }}
                </span>
              </label>
              <div class="secret-row">
                <input
                  v-model="secretDrafts.smtpPassword"
                  type="password"
                  autocomplete="new-password"
                  class="input"
                  :placeholder="secretPlaceholder('smtpPassword')"
                  @input="onSecretInput('smtpPassword')"
                />
                <button
                  v-if="
                    secretSources.smtpPassword !== 'unset' ||
                    secretDrafts.smtpPassword.length > 0 ||
                    pendingClears.smtpPassword
                  "
                  type="button"
                  class="btn btn-danger-ghost"
                  @click="toggleClearSecret('smtpPassword')"
                >
                  {{ pendingClears.smtpPassword ? '取消清除' : '清除' }}
                </button>
              </div>
            </div>
          </div>
        </div>

        <!-- SMS -->
        <div class="channel-block">
          <div class="channel-head">
            <span>簡訊備援（SMS）</span>
          </div>
          <div class="settings-grid">
            <div class="field">
              <label>簡訊供應商</label>
              <select
                v-model="form.smsProvider"
                class="select"
                data-testid="setting-sms-provider"
              >
                <option value="none">停用</option>
                <option value="mitake">三竹簡訊（Mitake）</option>
                <option value="webhook">自訂 Webhook</option>
              </select>
            </div>

            <div v-if="form.smsProvider !== 'none'" class="field">
              <label>簡訊 API URL</label>
              <input
                v-model="form.smsApiUrl"
                type="url"
                class="input"
                placeholder="https://smsapi.mitake.com.tw/api/mtk/SmSend"
              />
            </div>

            <template v-if="form.smsProvider === 'mitake'">
              <div class="field">
                <label>三竹帳號</label>
                <input v-model="form.smsUser" type="text" class="input" />
              </div>
              <div class="field">
                <label>
                  <span>三竹密碼</span>
                  <span class="source-chip" :class="sourceClass('smsPassword')">
                    {{ sourceLabel('smsPassword') }}
                  </span>
                </label>
                <div class="secret-row">
                  <input
                    v-model="secretDrafts.smsPassword"
                    type="password"
                    autocomplete="new-password"
                    class="input"
                    :placeholder="secretPlaceholder('smsPassword')"
                    @input="onSecretInput('smsPassword')"
                  />
                  <button
                    v-if="
                      secretSources.smsPassword !== 'unset' ||
                      secretDrafts.smsPassword.length > 0 ||
                      pendingClears.smsPassword
                    "
                    type="button"
                    class="btn btn-danger-ghost"
                    @click="toggleClearSecret('smsPassword')"
                  >
                    {{ pendingClears.smsPassword ? '取消清除' : '清除' }}
                  </button>
                </div>
              </div>
            </template>

            <div v-if="form.smsProvider === 'webhook'" class="field field-full">
              <label>
                <span>Webhook Bearer Token（選填）</span>
                <span class="source-chip" :class="sourceClass('smsBearerToken')">
                  {{ sourceLabel('smsBearerToken') }}
                </span>
              </label>
              <div class="secret-row">
                <input
                  v-model="secretDrafts.smsBearerToken"
                  type="password"
                  autocomplete="new-password"
                  class="input"
                  :placeholder="secretPlaceholder('smsBearerToken')"
                  @input="onSecretInput('smsBearerToken')"
                />
                <button
                  v-if="
                    secretSources.smsBearerToken !== 'unset' ||
                    secretDrafts.smsBearerToken.length > 0 ||
                    pendingClears.smsBearerToken
                  "
                  type="button"
                  class="btn btn-danger-ghost"
                  @click="toggleClearSecret('smsBearerToken')"
                >
                  {{ pendingClears.smsBearerToken ? '取消清除' : '清除' }}
                </button>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Save Bar -->
      <div class="save-bar">
        <div style="display: flex; align-items: center; gap: 10px; flex-wrap: wrap">
          <span
            v-if="saveMsg"
            style="color: var(--ok); font-weight: 600"
            data-testid="settings-saved-msg"
          >
            {{ saveMsg }}
          </span>
          <span v-else-if="saveErr" style="color: var(--danger); font-weight: 600">
            {{ saveErr }}
          </span>
          <span v-else-if="hasDirtySecrets" class="field-hint">
            密鑰已修改，點擊「儲存設定」後加密寫入並立即生效
          </span>
          <span v-else class="field-hint">所有變更於儲存後即時生效，無需重啟容器</span>
        </div>

        <button
          type="submit"
          class="btn btn-primary"
          :disabled="saving"
          data-testid="settings-save-btn"
        >
          {{ saving ? '儲存中…' : '儲存設定' }}
        </button>
      </div>
      </form>

      <!-- 5. Local Passwords (hidden when embedded in Hub SSO) -->
      <section v-if="!props.hidePasswordSection" class="settings-card" data-testid="staff-password-section">
        <div class="settings-card-head">
          <h2>變更內網密碼</h2>
        </div>

        <div class="settings-grid">
          <div class="field">
            <label>對象角色</label>
            <select v-model="pwRole" class="select">
              <option value="frontdesk">櫃台／護理人員</option>
              <option value="admin">醫師／管理者</option>
            </select>
          </div>
          <div class="field">
            <label>新密碼（至少 8 字元）</label>
            <input v-model="pwNew" type="password" autocomplete="new-password" class="input" />
          </div>
          <div class="field">
            <label>確認新密碼</label>
            <input v-model="pwConfirm" type="password" autocomplete="new-password" class="input" />
          </div>
          <div class="field" style="justify-content: flex-end">
            <button type="button" class="btn" :disabled="pwSaving" @click="onChangePassword">
              {{ pwSaving ? '更新中…' : '更新密碼' }}
            </button>
          </div>
        </div>

        <div v-if="pwMsg" style="color: var(--ok); margin-top: 8px; font-weight: 600">
          {{ pwMsg }}
        </div>
        <div v-if="pwErr" style="color: var(--danger); margin-top: 8px; font-weight: 600">
          {{ pwErr }}
        </div>
      </section>
    </template>
  </div>
</template>
