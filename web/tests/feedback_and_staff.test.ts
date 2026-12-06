import { beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import DoneStep from '../src/components/DoneStep.vue'
import FeedbackPage from '../src/components/FeedbackPage.vue'
import IdentifyStep from '../src/components/IdentifyStep.vue'
import BoardTab from '../src/staff/BoardTab.vue'
import SessionSummaryModal from '../src/staff/SessionSummaryModal.vue'
import SettingsTab from '../src/staff/SettingsTab.vue'
import StaffApp from '../src/staff/StaffApp.vue'
import QrModal from '../src/staff/QrModal.vue'
import { staffUrl, type StaffBoardResponse } from '../src/staff/staff-api'

describe('Feedback & Staff Dashboard Components', () => {
  beforeEach(() => {
    vi.restoreAllMocks()
  })

  it('shows LINE one-tap opt-in on DoneStep when lineBound=true and submits cleanly', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/api/intake/feedback-prefill')) {
        return new Response(
          JSON.stringify({
            ok: true,
            enabled: true,
            alreadyOptedIn: false,
            lineBound: true,
            maskedPhone: '0912***678',
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/intake/feedback-opt-in')) {
        return new Response(JSON.stringify({ ok: true }), { status: 200 })
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(DoneStep)
    await flushPromises()

    expect(wrapper.find('[data-testid="feedback-optin-card"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="feedback-line-note"]').exists()).toBe(true)

    await wrapper.get('[data-testid="feedback-consent-checkbox"]').setValue(true)
    await wrapper.get('[data-testid="feedback-optin-submit"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="feedback-optin-done"]').exists()).toBe(true)
  })

  it('routes 5-star rating directly to Google CTA without showing comment box first', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url.endsWith('/api/feedback/tok123') && !init?.method) {
        return new Response(
          JSON.stringify({
            ok: true,
            clinicName: '範例診所',
            visitDate: '2026-12-06',
            status: 'sent',
            alreadyRated: false,
            rating: null,
            routedTo: null,
            expired: false,
            optedOut: false,
            googleReviewUrl: 'https://search.google.com/local/writereview?placeid=TEST',
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/feedback/tok123') && init?.method === 'POST') {
        return new Response(
          JSON.stringify({
            ok: true,
            rating: 5,
            routedTo: 'google_cta',
            googleReviewUrl: 'https://search.google.com/local/writereview?placeid=TEST',
          }),
          { status: 200 }
        )
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(FeedbackPage, { props: { token: 'tok123' } })
    await flushPromises()

    expect(wrapper.find('[data-testid="low-star-comment-box"]').exists()).toBe(false)
    await wrapper.get('[data-testid="star-btn-5"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="feedback-google-cta"]').exists()).toBe(true)
    expect(wrapper.get('[data-testid="google-review-cta-btn"]').attributes('href')).toContain(
      'writereview'
    )
  })

  it('expands comment box for 3-star rating and shows internal notice + subtle Google link', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url.endsWith('/api/feedback/tok456') && !init?.method) {
        return new Response(
          JSON.stringify({
            ok: true,
            clinicName: '範例診所',
            visitDate: '2026-12-06',
            status: 'sent',
            alreadyRated: false,
            rating: null,
            routedTo: null,
            expired: false,
            optedOut: false,
            googleReviewUrl: 'https://search.google.com/local/writereview?placeid=TEST',
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/feedback/tok456') && init?.method === 'POST') {
        return new Response(
          JSON.stringify({
            ok: true,
            rating: 3,
            routedTo: 'internal_with_link',
            googleReviewUrl: 'https://search.google.com/local/writereview?placeid=TEST',
          }),
          { status: 200 }
        )
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(FeedbackPage, { props: { token: 'tok456' } })
    await flushPromises()

    await wrapper.get('[data-testid="star-btn-3"]').trigger('click')
    expect(wrapper.find('[data-testid="low-star-comment-box"]').exists()).toBe(true)

    await wrapper.get('[data-testid="feedback-comment-input"]').setValue('冷氣有點冷')
    await wrapper.get('[data-testid="feedback-submit-low"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="feedback-internal-done"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="subtle-google-link"]').exists()).toBe(true)
  })

  it('displays red-flag banner and filters waiting unfilled patients on BoardTab', async () => {
    const board: StaffBoardResponse = {
      ok: true,
      visitDate: '2026-12-06',
      stats: {
        totalRegistered: 2,
        filledCount: 1,
        waitingUnfilledCount: 1,
        redFlagCount: 1,
        unmatchedCount: 0,
      },
      patients: [
        {
          kcstmr: '0000001',
          queueNo: '0001',
          maskedName: '王○明',
          fullName: '王小明',
          visitStatus: 'waiting',
          visitStatusRaw: 'E',
          regTime: '08:05',
          consultStartTime: null,
          consultEndTime: null,
          room: null,
          sessionId: 's1',
          intakeStatus: 'summary_ready',
          redFlags: [
            {
              code: 'RF_CHEST_PAIN',
              label: '病人勾選／提及「胸悶或胸痛」',
              source: 'step1',
              matchedExcerpt: '胸悶痛',
              ruleVersion: 'RF_V1',
            },
          ],
          chiefComplaintPreview: '胸悶痛',
          doctorViewed: false,
          lineBound: true,
        },
        {
          kcstmr: '0000002',
          queueNo: '0002',
          maskedName: '林○華',
          fullName: '林小華',
          visitStatus: 'waiting',
          visitStatusRaw: 'E',
          regTime: '08:10',
          consultStartTime: null,
          consultEndTime: null,
          room: null,
          sessionId: null,
          intakeStatus: null,
          redFlags: [],
          chiefComplaintPreview: null,
          doctorViewed: false,
          lineBound: false,
        },
      ],
      unmatchedSessions: [],
    }

    const wrapper = mount(BoardTab, {
      props: {
        board,
        loading: false,
        error: '',
        showFullName: false,
        autoRefresh: true,
      },
    })

    expect(wrapper.find('[data-testid="red-flag-banner"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="board-row-0000001"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="board-row-0000002"]').exists()).toBe(true)

    await wrapper.get('[data-testid="filter-waiting-unfilled"]').trigger('click')
    expect(wrapper.find('[data-testid="board-row-0000001"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="board-row-0000002"]').exists()).toBe(true)
  })

  it('guides unbound patients to join LINE OA when SMS is unavailable', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      if (String(input).endsWith('/api/intake/feedback-prefill')) {
        return new Response(
          JSON.stringify({
            ok: true,
            enabled: true,
            alreadyOptedIn: false,
            lineBound: false,
            maskedPhone: null,
            smsAvailable: false,
            hidePhoneWhenNoSms: true,
            clinicLineOaUrl: 'https://lin.ee/X7ucNlw',
          }),
          { status: 200 }
        )
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(DoneStep)
    await flushPromises()

    expect(wrapper.find('[data-testid="feedback-phone-input"]').exists()).toBe(false)
    const joinBtn = wrapper.get('[data-testid="feedback-join-line-btn"]')
    expect(joinBtn.attributes('href')).toBe('https://lin.ee/X7ucNlw')
  })

  it('loads and saves editable settings on SettingsTab', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url.endsWith('/api/staff/settings') && (!init?.method || init.method === 'GET')) {
        return new Response(
          JSON.stringify({
            ok: true,
            settings: {
              clinicName: '範例診所',
              feedbackEnabled: true,
              googleReviewUrl: 'https://g.page/r/CW-093_8o-8WEAE/review',
              feedbackDelayMinutes: 30,
              feedbackSendWindow: '09:00-21:00',
              feedbackMinDaysBetween: 30,
              feedbackAlertTo: 'alerts@clinic.example',
              clinicLineOaUrl: 'https://lin.ee/X7ucNlw',
              hidePhoneWhenNoSms: true,
            },
            status: {
              aiConfigured: true,
              aiModel: 'gpt-6-luna',
              aiSummaryModel: 'gpt-6.2-sol-healthcare',
              ddxAutoEnabled: true,
              lineGatewayConfigured: true,
              smtpConfigured: true,
              smsConfigured: false,
              smsProvider: '',
              usingCustomFrontdeskPassword: false,
              usingCustomAdminPassword: false,
            },
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/staff/settings') && init?.method === 'PUT') {
        const body = JSON.parse(String(init.body))
        return new Response(JSON.stringify({ ok: true, settings: body }), { status: 200 })
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(SettingsTab)
    await flushPromises()

    await wrapper.get('[data-testid="setting-clinic-name"]').setValue('範例旗艦診所')
    await wrapper.get('[data-testid="setting-delay-minutes"]').setValue('45')
    await wrapper.get('[data-testid="settings-save-btn"]').trigger('submit')
    await flushPromises()

    expect(wrapper.find('[data-testid="settings-saved-msg"]').exists()).toBe(true)
    expect(wrapper.emitted('settings-updated')?.[0]?.[0]).toMatchObject({
      clinicName: '範例旗艦診所',
      feedbackDelayMinutes: 45,
    })
  })

  it('renders dynamic clinic name and standalone prompt on IdentifyStep without HIS clause', async () => {
    const wrapper = mount(IdentifyStep, {
      props: {
        clinicName: '仁愛診所',
        hisMode: 'standalone',
      },
    })
    expect(wrapper.text()).toContain('本問卷協助仁愛診所醫師')
    expect(wrapper.text()).not.toContain('最近三次門診')
    expect(wrapper.text()).toContain('2. 姓名')
    expect(wrapper.text()).not.toContain('身分證後 4 碼')

    const visionWrapper = mount(IdentifyStep, {
      props: {
        clinicName: '範例診所',
        hisMode: 'vision_pg',
      },
    })
    expect(visionWrapper.text()).toContain('最近三次門診')
    expect(visionWrapper.text()).toContain('身分證後 4 碼')
  })

  it('displays standalone KPI grid and opens session summary modal cleanly', async () => {
    const board: StaffBoardResponse = {
      ok: true,
      visitDate: '2026-12-07',
      hisMode: 'standalone',
      stats: {
        totalRegistered: 0,
        filledCount: 0,
        waitingUnfilledCount: 0,
        redFlagCount: 1,
        unmatchedCount: 1,
      },
      patients: [],
      unmatchedSessions: [
        {
          sessionId: 'sess-standalone-1',
          maskedName: '王○明',
          status: 'summary_ready',
          redFlags: [
            {
              code: 'RF_CHEST_PAIN',
              label: '胸悶痛',
              source: 'step1',
              matchedExcerpt: '胸悶痛',
              ruleVersion: 'RF_V1',
            },
          ],
          chiefComplaintPreview: '胸悶痛',
          hasSummary: true,
          doctorViewed: false,
          feedbackStatus: 'waiting_visit',
          updatedAt: '2026-12-07T02:00:00Z',
        },
      ],
    }

    const wrapper = mount(BoardTab, {
      props: {
        board,
        loading: false,
        error: '',
        showFullName: false,
        autoRefresh: true,
        feedbackEnabled: true,
      },
    })

    expect(wrapper.find('[data-testid="standalone-kpi-grid"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="standalone-board-panel"]').exists()).toBe(true)
    await wrapper.get('[data-testid="open-session-sess-standalone-1"]').trigger('click')
    expect(wrapper.emitted('open-session')?.[0]).toEqual(['sess-standalone-1'])
  })

  it('loads session detail and triggers mark-finished on SessionSummaryModal', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url.endsWith('/api/staff/sessions/s123') && !init?.method) {
        return new Response(
          JSON.stringify({
            ok: true,
            detail: {
              sessionId: 's123',
              visitDate: '2026-12-07',
              kcstmr: null,
              matchMode: 'unmatched_fallback',
              maskedName: '王○明',
              status: 'summary_ready',
              redFlags: [],
              step1: null,
              step2Source: 'rule_fallback',
              step2Questions: [],
              step2Answers: [],
              summary: {
                chiefComplaintSummary: '咳嗽 3 天',
                homeMeasurementsSummary: '未提供',
                medicationAndChangesSummary: '無慢性用藥',
                patientTopQuestion: '是否需要照 X 光',
                historyContextBullets: [],
                historyGapsToAsk: [],
                subjectiveDraftText: '咳嗽 3 天，想問是否需要照 X 光',
              },
              copyableText: '咳嗽 3 天，想問是否需要照 X 光',
              doctorViewedAt: '2026-12-07T02:01:00Z',
              feedbackStatus: 'waiting_visit',
              createdAt: '2026-12-07T02:00:00Z',
              updatedAt: '2026-12-07T02:01:00Z',
            },
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/staff/sessions/s123/mark-finished') && init?.method === 'POST') {
        return new Response(JSON.stringify({ ok: true, scheduled: true }), { status: 200 })
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(SessionSummaryModal, {
      props: {
        sessionId: 's123',
        feedbackEnabled: true,
      },
    })
    await flushPromises()

    expect(wrapper.find('[data-testid="copyable-subjective-text"]').exists()).toBe(true)
    await wrapper.get('[data-testid="modal-mark-finished-btn"]').trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('已標記完診')
  })

  it('renders QR modal with image, public URL, and print button', async () => {
    const wrapper = mount(QrModal, {
      props: {
        open: true,
        intakeUrl: 'https://intake.example.com',
        clinicName: '範例診所',
      },
    })

    expect(wrapper.find('[data-testid="staff-qr-modal"]').exists()).toBe(true)
    expect(wrapper.get('[data-testid="staff-qr-img"]').attributes('src')).toBe('/api/staff/qr.svg')
    expect(wrapper.text()).toContain('https://intake.example.com')
    expect(wrapper.find('[data-testid="staff-qr-print-btn"]').exists()).toBe(true)
  })

  it('resolves staffUrl relative to root or /intake-app/ mount path', () => {
    window.history.replaceState({}, '', '/')
    expect(staffUrl('/api/staff/qr.svg')).toBe('/api/staff/qr.svg')

    window.history.replaceState({}, '', '/intake-app/')
    expect(staffUrl('/api/staff/qr.svg')).toBe('/intake-app/api/staff/qr.svg')
    expect(staffUrl('/api/staff/me')).toBe('/intake-app/api/staff/me')

    window.history.replaceState({}, '', '/')
  })

  it('hides standalone password section when hidePasswordSection is true', async () => {
    const fetchMock = vi.fn(async () => {
      return new Response(
        JSON.stringify({
          ok: true,
          settings: {
            clinicName: '範例診所',
            feedbackEnabled: true,
            googleReviewUrl: 'https://g.page/r/TEST/review',
            feedbackDelayMinutes: 30,
            feedbackSendWindow: '09:00-21:00',
            feedbackMinDaysBetween: 30,
            feedbackAlertTo: '',
            clinicLineOaUrl: '',
            hidePhoneWhenNoSms: true,
          },
          status: {
            hisMode: 'vision_pg',
            hisBridgeConfigured: false,
            aiConfigured: true,
            aiModel: 'gpt-4o-mini',
            aiSummaryModel: 'gpt-4o-mini',
            ddxAutoEnabled: false,
            lineGatewayConfigured: false,
            smtpConfigured: false,
            smsConfigured: false,
            smsProvider: '',
            usingCustomFrontdeskPassword: false,
            usingCustomAdminPassword: false,
          },
        }),
        { status: 200 }
      )
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(SettingsTab, { props: { hidePasswordSection: true } })
    await flushPromises()
    expect(wrapper.find('[data-testid="staff-password-section"]').exists()).toBe(false)
  })

  it('supports embedded trusted_proxy SSO mode and session expiry notice in StaffApp', async () => {
    window.history.replaceState({}, '', '/intake-app/?embedded=1&tab=feedback')
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url === '/intake-app/api/staff/me') {
        return new Response(
          JSON.stringify({
            ok: true,
            role: 'admin',
            authMode: 'trusted_proxy',
            actorId: 'usr_owner_01',
            feedbackEnabled: true,
            publicBaseUrl: 'https://intake.example.com',
            clinicName: '範例診所',
            hisMode: 'vision_pg',
          }),
          { status: 200 }
        )
      }
      if (url === '/intake-app/api/staff/board') {
        return new Response(
          JSON.stringify({
            ok: true,
            visitDate: '2026-12-07',
            hisMode: 'vision_pg',
            stats: {
              totalRegistered: 0,
              filledCount: 0,
              waitingUnfilledCount: 0,
              redFlagCount: 0,
              unmatchedCount: 0,
            },
            patients: [],
            unmatchedSessions: [],
          }),
          { status: 200 }
        )
      }
      if (url === '/intake-app/api/staff/feedback') {
        return new Response(
          JSON.stringify({
            ok: true,
            stats: {
              totalRequests: 0,
              sentCount: 0,
              ratedCount: 0,
              avgRating: null,
              fiveStarCount: 0,
              lowStarCount: 0,
              openLowStarCount: 0,
              lineSentCount: 0,
              smsSentCount: 0,
              googleClickCount: 0,
              starDistribution: [0, 0, 0, 0, 0],
            },
            items: [],
            lineQuota: null,
          }),
          { status: 200 }
        )
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(StaffApp)
    await flushPromises()

    expect(wrapper.find('.staff-shell.is-embedded').exists()).toBe(true)
    expect(wrapper.find('h1').exists()).toBe(false)
    expect(wrapper.find('[data-testid="staff-logout-btn"]').exists()).toBe(false)
    expect(wrapper.get('.tab-btn.active').text()).toContain('回饋管理')
    expect(wrapper.text()).toContain('平均星數／已評分數')

    wrapper.unmount()

    // Now simulate unauthenticated embedded load -> hub-session-expired card (no password form)
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(JSON.stringify({ ok: false, error: 'unauthorized' }), { status: 401 }))
    )
    const expiredWrapper = mount(StaffApp)
    await flushPromises()
    expect(expiredWrapper.find('[data-testid="hub-session-expired"]').exists()).toBe(true)
    expect(expiredWrapper.find('form').exists()).toBe(false)

    window.history.replaceState({}, '', '/')
  })

  it('supports expanded settings, AI provider presets, secret set/clear without blank overwrite, and test-ai', async () => {
    const putPayloads: Array<Record<string, unknown>> = []
    const fullSettings = {
      clinicName: '範例診所',
      feedbackEnabled: true,
      googleReviewUrl: 'https://g.page/r/TEST/review',
      feedbackDelayMinutes: 30,
      feedbackSendWindow: '09:00-21:00',
      feedbackMinDaysBetween: 30,
      feedbackAlertTo: 'owner@clinic.tw',
      clinicLineOaUrl: '',
      hidePhoneWhenNoSms: true,
      retentionDays: 30,
      includeCompletedRegistrations: false,
      publicBaseUrl: 'https://intake.example.tw',
      staffBaseUrl: 'https://hub.example.tw:8443/ui/intake',
      ddxAutoEnabled: false,
      aiProvider: 'openai',
      aiBaseUrl: 'https://api.openai.com/v1',
      aiModel: 'gpt-4o-mini',
      aiSummaryModel: 'gpt-4o-mini',
      aiStep2TimeoutMs: 8000,
      aiSummaryTimeoutMs: 20000,
      lineGatewayBaseUrl: 'https://gw.example.tw',
      smtpHost: 'smtp.gmail.com',
      smtpPort: 587,
      smtpUser: 'clinic@gmail.com',
      smtpFrom: '',
      smsProvider: 'mitake',
      smsApiUrl: 'https://smsapi.mitake.com.tw/api/mtk/SmSend',
      smsUser: 'mitake-acc',
    }
    const secretSources = {
      aiApiKey: 'env',
      smtpPassword: 'db',
      lineGatewayApiKey: 'unset',
      smsPassword: 'db',
      smsBearerToken: 'unset',
    }

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      if (url.endsWith('/api/staff/settings') && (!init?.method || init.method === 'GET')) {
        return new Response(
          JSON.stringify({
            ok: true,
            settings: fullSettings,
            secretSources,
            status: {
              hisMode: 'vision_pg',
              hisBridgeConfigured: false,
              aiConfigured: true,
              aiModel: fullSettings.aiModel,
              aiSummaryModel: fullSettings.aiSummaryModel,
              ddxAutoEnabled: fullSettings.ddxAutoEnabled,
              lineGatewayConfigured: false,
              smtpConfigured: true,
              smsConfigured: true,
              smsProvider: fullSettings.smsProvider,
              usingCustomFrontdeskPassword: false,
              usingCustomAdminPassword: false,
            },
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/staff/settings') && init?.method === 'PUT') {
        const body = JSON.parse(String(init.body ?? '{}')) as Record<string, unknown>
        putPayloads.push(body)
        return new Response(
          JSON.stringify({
            ok: true,
            settings: { ...fullSettings, ...body },
            secretSources: {
              ...secretSources,
              aiApiKey: 'db',
              smsPassword: 'unset',
            },
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/staff/settings/test-ai') && init?.method === 'POST') {
        return new Response(
          JSON.stringify({ ok: true, model: 'gemini-2.5-flash', latencyMs: 120 }),
          { status: 200 }
        )
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(SettingsTab)
    await flushPromises()

    // Provider preset pill updates Base URL + model
    await wrapper.get('[data-testid="ai-preset-gemini"]').trigger('click')
    expect((wrapper.get('[data-testid="setting-ai-base-url"]').element as HTMLInputElement).value).toBe(
      'https://generativelanguage.googleapis.com/v1beta/openai'
    )

    // Modify retention days, set aiApiKey, and clear mitake smsPassword while leaving smtpPassword blank (keep)
    await wrapper.get('[data-testid="setting-retention-days"]').setValue('60')
    await wrapper.get('[data-testid="setting-ai-api-key"]').setValue('synthetic-gemini-key')
    const clearButtons = wrapper.findAll('.channel-block button.btn-danger-ghost')
    // Wait: smtpPassword + smsPassword both have '清除'; the last one is smsPassword
    await clearButtons[clearButtons.length - 1].trigger('click')

    await wrapper.get('[data-testid="settings-save-btn"]').trigger('submit')
    await flushPromises()

    expect(putPayloads.length).toBe(1)
    expect(putPayloads[0].retentionDays).toBe(60)
    expect(putPayloads[0].aiProvider).toBe('gemini')
    expect(putPayloads[0].secrets).toEqual({
      aiApiKey: { action: 'set', value: 'synthetic-gemini-key' },
      smsPassword: { action: 'clear' },
    })
    expect((wrapper.get('[data-testid="setting-ai-api-key"]').element as HTMLInputElement).value).toBe('')
    expect(wrapper.find('[data-testid="settings-saved-msg"]').exists()).toBe(true)

    await wrapper.get('[data-testid="test-ai-btn"]').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('gemini-2.5-flash')
  })
})
