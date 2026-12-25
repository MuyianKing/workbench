import { afterEach, describe, expect, it } from 'vitest'
import { codecsSupportH265, detectH265Support } from './h265'

describe('h265 能力检测', () => {
  afterEach(() => {
    delete (globalThis as { RTCRtpReceiver?: unknown }).RTCRtpReceiver
  })

  it('识别 H265 / HEVC 的 Main 8-bit 能力', () => {
    expect(codecsSupportH265([
      { mimeType: 'video/H265', sdpFmtpLine: 'level-id=150;profile-id=1;tier-flag=0;tx-mode=SRST' },
    ])).toBe(true)
    expect(codecsSupportH265([
      { mimeType: 'video/hevc' },
    ])).toBe(true)
  })

  it('只声明 Main 10（profile-id=2）或没有能力时返回 false', () => {
    expect(codecsSupportH265([
      { mimeType: 'video/H265', sdpFmtpLine: 'level-id=180;profile-id=2;tier-flag=0;tx-mode=SRST' },
    ])).toBe(false)
    expect(codecsSupportH265([
      { mimeType: 'video/H264', sdpFmtpLine: 'profile-level-id=42e01f' },
    ])).toBe(false)
    expect(codecsSupportH265(null)).toBe(false)
    expect(codecsSupportH265([])).toBe(false)
  })

  it('从 RTCRtpReceiver.getCapabilities 读取，缺失或抛错时安全回退 false', () => {
    ;(globalThis as unknown as { RTCRtpReceiver?: unknown }).RTCRtpReceiver = {
      getCapabilities: () => ({
        codecs: [
          { mimeType: 'video/H265', sdpFmtpLine: 'profile-id=1;level-id=150' },
        ],
      }),
    }
    expect(detectH265Support()).toBe(true)
    ;(globalThis as unknown as { RTCRtpReceiver?: unknown }).RTCRtpReceiver = {
      getCapabilities: () => {
        throw new Error('unsupported')
      },
    }
    expect(detectH265Support()).toBe(false)
  })
})
