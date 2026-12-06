import { describe, expect, it, vi, beforeEach } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import App from '../src/App.vue'
import Step1Form from '../src/components/Step1Form.vue'
import type { IntakeStep1Data } from '../src/types/intake'

describe('Patient Intake Web Flow', () => {
  beforeEach(() => {
    vi.restoreAllMocks()
    window.scrollTo = vi.fn()
  })

  it('records the glucose timing only when the patient supplies it with a measurement', async () => {
    const wrapper = mount(Step1Form, { props: { loading: false, expandSafetyBackground: false } })
    const glucose = wrapper.get('input[placeholder="如 110"]')
    const submitMeasurements = async () => {
      await wrapper.get('form').trigger('submit')
      return wrapper.emitted<[IntakeStep1Data]>('submit')!.at(-1)![0].homeMeasurements
    }
    await glucose.setValue('110')
    expect(await submitMeasurements()).toMatchObject({ bloodGlucose: 110, glucoseTiming: null })
    await wrapper.get('select').setValue('postprandial')
    expect(await submitMeasurements()).toMatchObject({ bloodGlucose: 110, glucoseTiming: 'postprandial' })
    await glucose.setValue('')
    expect(await submitMeasurements()).toMatchObject({ bloodGlucose: null, glucoseTiming: null })
  })

  it('walks through identify -> masked confirm -> step1 -> step2 -> done without showing medical advice', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/api/intake/session')) {
        return new Response(JSON.stringify({ ok: false }), { status: 401 })
      }
      if (url.endsWith('/api/intake/identify')) {
        return new Response(
          JSON.stringify({
            ok: true,
            sessionId: 'sess-1',
            mode: 'matched',
            requiresNameConfirm: true,
            maskedName: '王○明',
            requiresNameInput: false,
            requiresDisambiguation: false,
            expandSafetyBackground: false,
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/intake/confirm-identity')) {
        return new Response(JSON.stringify({ ok: true, mode: 'matched', confirmed: true }), { status: 200 })
      }
      if (url.endsWith('/api/intake/step1')) {
        return new Response(
          JSON.stringify({
            ok: true,
            status: 'step2_ready',
            step2Source: 'ai_personalized',
            questions: [
              {
                id: 'q1',
                prompt: '最近早上起床有頭暈嗎？',
                type: 'single_choice',
                options: ['沒有', '偶爾', '經常'],
              },
            ],
          }),
          { status: 200 }
        )
      }
      if (url.endsWith('/api/intake/step2')) {
        return new Response(JSON.stringify({ ok: true, status: 'completed' }), { status: 200 })
      }
      return new Response('{}', { status: 404 })
    })
    vi.stubGlobal('fetch', fetchMock)

    const wrapper = mount(App)
    await flushPromises()

    await wrapper.get('[data-testid="consent-checkbox"]').setValue(true)
    await wrapper.get('[data-testid="birth-input"]').setValue('520315')
    await wrapper.get('[data-testid="identifier-input"]').setValue('6789')
    await wrapper.get('form').trigger('submit')
    await flushPromises()

    expect(wrapper.get('[data-testid="masked-confirm-box"]').text()).toContain('王○明')
    await wrapper.get('[data-testid="confirm-yes"]').trigger('click')
    await flushPromises()

    // Now on Step 1
    await wrapper.get('[data-testid="top-question-input"]').setValue('血壓藥需要調整嗎？')
    await wrapper.get('form').trigger('submit')
    await flushPromises()

    // Now on Step 2
    expect(wrapper.text()).toContain('最近早上起床有頭暈嗎？')
    await wrapper.get('form').trigger('submit')
    await flushPromises()

    // Now on Done screen (no diagnostic content)
    const doneText = wrapper.get('[data-testid="done-screen"]').text()
    expect(doneText).toContain('問卷已送出')
    expect(doneText).not.toContain('診斷')
  })
})
