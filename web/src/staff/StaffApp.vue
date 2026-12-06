<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue'
import {
  StaffApiError,
  apiStaffBoard,
  apiStaffLogin,
  apiStaffLogout,
  apiStaffMe,
  type HisMode,
  type StaffAuthMode,
  type StaffBoardResponse,
  type StaffRole,
} from './staff-api'
import BoardTab from './BoardTab.vue'
import MetricsTab from './MetricsTab.vue'
import FeedbackTab from './FeedbackTab.vue'
import SettingsTab from './SettingsTab.vue'
import QrModal from './QrModal.vue'
import SessionSummaryModal from './SessionSummaryModal.vue'

type Tab = 'board' | 'metrics' | 'feedback' | 'settings'

const embedded = new URLSearchParams(window.location.search).get('embedded') === '1'
const authChecked = ref(false)
const role = ref<StaffRole | null>(null)
const authMode = ref<StaffAuthMode>('cookie')
const sessionExpired = ref(false)
const feedbackEnabled = ref(false)
const intakeUrl = ref('')
const clinicName = ref('本診所')
const hisMode = ref<HisMode>('standalone')
const qrModalOpen = ref(false)
const activeSessionId = ref<string | null>(null)
const activeTab = ref<Tab>('board')

const loginRole = ref<StaffRole>('frontdesk')
const loginPassword = ref('')
const loginLoading = ref(false)
const loginError = ref('')

const board = ref<StaffBoardResponse | null>(null)
const boardLoading = ref(false)
const boardError = ref('')
const showFullName = ref(false)
const autoRefresh = ref(true)
let timer: ReturnType<typeof setInterval> | null = null

async function fetchBoard() {
  if (!role.value) return
  boardLoading.value = true
  boardError.value = ''
  try {
    board.value = await apiStaffBoard()
  } catch (err) {
    if (err instanceof StaffApiError && err.status === 401 && (embedded || authMode.value === 'trusted_proxy')) {
      stopPolling()
      role.value = null
      sessionExpired.value = true
      return
    }
    boardError.value = err instanceof Error ? err.message : '無法更新看診看板'
  } finally {
    boardLoading.value = false
  }
}

function startPolling() {
  stopPolling()
  timer = setInterval(() => {
    if (autoRefresh.value && activeTab.value === 'board' && role.value) {
      void fetchBoard()
    }
  }, 10_000)
}

function stopPolling() {
  if (timer) {
    clearInterval(timer)
    timer = null
  }
}

onMounted(async () => {
  const tabParam = new URLSearchParams(window.location.search).get('tab')
  try {
    const me = await apiStaffMe()
    if (me?.ok) {
      role.value = me.role
      authMode.value = me.authMode ?? 'cookie'
      feedbackEnabled.value = me.feedbackEnabled
      if (me.publicBaseUrl) intakeUrl.value = me.publicBaseUrl
      if (me.clinicName) {
        clinicName.value = me.clinicName
        document.title = `${me.clinicName}｜內網候診與問卷看板`
      }
      if (me.hisMode) hisMode.value = me.hisMode
      if (tabParam === 'feedback' && me.role === 'admin' && me.feedbackEnabled) {
        activeTab.value = 'feedback'
      } else if (tabParam === 'metrics') {
        activeTab.value = 'metrics'
      } else if (tabParam === 'settings' && me.role === 'admin') {
        activeTab.value = 'settings'
      }
      await fetchBoard()
      startPolling()
    } else if (embedded) {
      sessionExpired.value = true
    }
  } finally {
    authChecked.value = true
  }
})

function reloginHub() {
  if (window.top && window.top !== window) {
    window.top.location.href = '/ui/login'
  } else {
    window.location.href = '/ui/login'
  }
}

onBeforeUnmount(() => {
  stopPolling()
})

async function onLogin() {
  loginError.value = ''
  loginLoading.value = true
  try {
    const res = await apiStaffLogin(loginRole.value, loginPassword.value)
    role.value = res.role
    feedbackEnabled.value = res.feedbackEnabled
    if (res.publicBaseUrl) intakeUrl.value = res.publicBaseUrl
    if (res.clinicName) {
      clinicName.value = res.clinicName
      document.title = `${res.clinicName}｜內網候診與問卷看板`
    }
    if (res.hisMode) hisMode.value = res.hisMode
    loginPassword.value = ''
    await fetchBoard()
    startPolling()
  } catch (err) {
    loginError.value = err instanceof Error ? err.message : '登入失敗'
  } finally {
    loginLoading.value = false
  }
}

async function onLogout() {
  stopPolling()
  await apiStaffLogout()
  role.value = null
  board.value = null
  activeTab.value = 'board'
}
</script>

<template>
  <main class="staff-shell" :class="{ 'is-embedded': embedded }">
    <div v-if="!authChecked" style="text-align: center; padding: 60px; color: var(--muted)">
      檢查登入狀態中…
    </div>

    <section v-else-if="sessionExpired" class="login-box" data-testid="hub-session-expired">
      <h1 style="margin: 0 0 8px; font-size: 20px; color: var(--primary-dark)">
        中樞登入階段已逾時
      </h1>
      <p style="margin: 0 0 18px; color: var(--muted); font-size: 14px">
        請重新登入整合中樞後，再繼續使用候診問卷與回饋看板。
      </p>
      <button type="button" class="btn btn-primary" style="width: 100%; padding: 10px" @click="reloginHub">
        重新登入中樞
      </button>
    </section>

    <section v-else-if="!role" class="login-box">
      <h1 style="margin: 0 0 6px; font-size: 20px; color: var(--primary-dark)">
        {{ clinicName }}｜內網候診看板
      </h1>
      <p style="margin: 0 0 18px; color: var(--muted); font-size: 13px">
        僅限診所內網存取，請選擇角色並輸入密碼登入
      </p>

      <div v-if="loginError" class="error-box">{{ loginError }}</div>

      <form @submit.prevent="onLogin">
        <div style="margin-bottom: 12px">
          <label style="display: block; font-weight: 700; margin-bottom: 4px">角色</label>
          <select v-model="loginRole" class="select" style="width: 100%">
            <option value="frontdesk">櫃台／護理人員</option>
            <option value="admin">醫師／管理者</option>
          </select>
        </div>

        <div style="margin-bottom: 16px">
          <label style="display: block; font-weight: 700; margin-bottom: 4px">密碼</label>
          <input
            v-model="loginPassword"
            type="password"
            class="input"
            style="width: 100%"
            autocomplete="current-password"
            required
          />
        </div>

        <button
          type="submit"
          class="btn btn-primary"
          style="width: 100%; padding: 10px"
          :disabled="loginLoading"
        >
          {{ loginLoading ? '登入中…' : '登入系統' }}
        </button>
      </form>
    </section>

    <template v-else>
      <header class="topbar">
        <div class="topbar-title">
          <h1 v-if="!embedded">{{ clinicName }}｜候診問卷與回饋看板</h1>
          <span class="topbar-role-pill">
            {{ role === 'admin' ? '醫師／管理者' : '櫃台人員' }}
          </span>
        </div>

        <div class="tab-group">
          <button
            type="button"
            class="tab-btn"
            :class="{ active: activeTab === 'board' }"
            @click="activeTab = 'board'"
          >
            候診看板
          </button>
          <button
            type="button"
            class="tab-btn"
            :class="{ active: activeTab === 'metrics' }"
            @click="activeTab = 'metrics'"
          >
            成效指標
          </button>
          <button
            v-if="role === 'admin' && feedbackEnabled"
            type="button"
            class="tab-btn"
            :class="{ active: activeTab === 'feedback' }"
            @click="activeTab = 'feedback'"
          >
            回饋管理
          </button>
          <button
            v-if="role === 'admin'"
            type="button"
            class="tab-btn"
            :class="{ active: activeTab === 'settings' }"
            @click="activeTab = 'settings'"
          >
            設定
          </button>
          <button
            type="button"
            class="btn"
            data-testid="open-qr-modal-btn"
            @click="qrModalOpen = true"
          >
            問卷 QR Code
          </button>
          <button
            v-if="authMode !== 'trusted_proxy'"
            type="button"
            class="btn"
            data-testid="staff-logout-btn"
            @click="onLogout"
          >
            登出
          </button>
        </div>
      </header>

      <QrModal
        :open="qrModalOpen"
        :intake-url="intakeUrl"
        :clinic-name="clinicName"
        @close="qrModalOpen = false"
      />

      <SessionSummaryModal
        :session-id="activeSessionId"
        :feedback-enabled="feedbackEnabled"
        @close="activeSessionId = null"
        @updated="fetchBoard"
      />

      <BoardTab
        v-if="activeTab === 'board'"
        :board="board"
        :loading="boardLoading"
        :error="boardError"
        :show-full-name="showFullName"
        :auto-refresh="autoRefresh"
        :feedback-enabled="feedbackEnabled"
        @refresh="fetchBoard"
        @toggle-full-name="showFullName = !showFullName"
        @toggle-auto-refresh="autoRefresh = !autoRefresh"
        @open-session="(id) => (activeSessionId = id)"
      />
      <MetricsTab v-else-if="activeTab === 'metrics'" :his-mode="hisMode" />
      <FeedbackTab v-else-if="activeTab === 'feedback' && role === 'admin'" />
      <SettingsTab
        v-else-if="activeTab === 'settings' && role === 'admin'"
        :hide-password-section="authMode === 'trusted_proxy'"
        @settings-updated="
          (s) => {
            feedbackEnabled = s.feedbackEnabled
            clinicName = s.clinicName
            if (s.publicBaseUrl) intakeUrl = s.publicBaseUrl
          }
        "
      />
    </template>
  </main>
</template>
