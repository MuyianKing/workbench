/**
 * 网页控制端判断当前浏览器 / WebView 的 WebRTC 能不能收 H.265（HEVC）。
 *
 * 被控端在认证消息里收到 `h265: true` 才会选 H.265 编码（见 `ppdesk-core` 的 `on_host_auth` /
 * `ppdesk-host` 的 `select_video_codec`）；旧浏览器不认识该字段、或能力列表里没有 H.265 时仍走 H.264。
 * Chrome / Android WebView 较新版本支持 HEVC WebRTC 时会在 `RTCRtpReceiver.getCapabilities('video')`
 * 里列出 `video/H265`（profile-id=1 即被控端使用的 Main 8-bit）；旧内核没有该 API 时返回 false。
 */

export interface RtpVideoCodecCapability {
  mimeType?: string
  sdpFmtpLine?: string
}

/** 从 codec 能力列表里判断是否支持 H.265 Main 8-bit（profile-id=1；没带 profile-id 时按 mime 认） */
export function codecsSupportH265(codecs: readonly RtpVideoCodecCapability[] | null | undefined): boolean {
  if (!codecs)
    return false
  return codecs.some((codec) => {
    const mime = (codec.mimeType || '').toLowerCase()
    if (mime !== 'video/h265' && mime !== 'video/hevc')
      return false
    const match = /(?:^|;)\s*profile-id=(\d+)/i.exec(codec.sdpFmtpLine || '')
    return !match || match[1] === '1'
  })
}

interface ReceiverCapabilitiesLike {
  codecs?: RtpVideoCodecCapability[]
}

interface RtpReceiverLike {
  getCapabilities?: (kind: string) => ReceiverCapabilitiesLike | null
}

export function detectH265Support(): boolean {
  try {
    const ctor = (globalThis as unknown as { RTCRtpReceiver?: RtpReceiverLike }).RTCRtpReceiver
    return codecsSupportH265(ctor?.getCapabilities?.('video')?.codecs)
  }
  catch {
    return false
  }
}
