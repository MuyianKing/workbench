import type { ParsedAttachment } from './parse'

import { base64ToBytes, bytesToBase64 } from '@workbench/core'
import { describe, expect, it } from 'vitest'
import { countUnreadMails, isBulkMail, sanitizeMailBulkSenders } from './bulk'
import { contactLabel, contactOf, MAIL_CONTACT_NAME_MAX, MAIL_CONTACTS_MAX, sanitizeMailContact, sanitizeMailContacts, splitTypedAddresses } from './contacts'
import { MAIL_ACCOUNTS_MAX, MAIL_POLL_DEFAULT, MAIL_POLL_MAX, MAIL_POLL_MIN, mailAccountReady, presetForAddress, sanitizeMailAccount, sanitizeMailAccounts, sanitizeMailAddress, sanitizeMailHost, sanitizeMailPollMinutes, sanitizeMailPort } from './mail'
import { buildMime } from './mime'
import { accountTag, attachmentBadge, attachmentDataUrl, attachmentHint, attachmentHtml, attachmentKind, attachmentOpenable, attachmentSizeText, attachmentText, attachmentTint, displayDate, displayListDate, displayRecipients, displaySender, htmlBody, isImageAttachment, mailTime, parseMessage, preferExtendedFilenames, recipientAddress, recipientDisplay, senderAddress } from './parse'
import { decodeEncodedWords, encodeRfc2047Word } from './rfc2047'

describe('账户配置收敛', () => {
  it('地址 trim、小写，没有 @ 就当没填', () => {
    expect(sanitizeMailAddress(' User@163.COM ')).toBe('user@163.com')
    expect(sanitizeMailAddress('not-an-address')).toBe('')
    expect(sanitizeMailAddress(undefined)).toBe('')
    // 过长的串（前 80 字符里都没有 @）整条当没填
    expect(sanitizeMailAddress(`${'x'.repeat(100)}@163.com`)).toBe('')
  })

  it('主机名剥掉协议头与路径', () => {
    expect(sanitizeMailHost('ssl://imap.163.com/')).toBe('imap.163.com')
    expect(sanitizeMailHost('  SMTP.126.com ')).toBe('smtp.126.com')
    expect(sanitizeMailHost('')).toBe('')
  })

  it('端口收敛成 0-65535 的整数，0 表示没填', () => {
    expect(sanitizeMailPort(993)).toBe(993)
    expect(sanitizeMailPort('465')).toBe(465)
    expect(sanitizeMailPort(0)).toBe(0)
    expect(sanitizeMailPort(-1)).toBe(0)
    expect(sanitizeMailPort(99999)).toBe(0)
    expect(sanitizeMailPort('abc')).toBe(0)
  })

  it('163 地址自动带出官方服务器预设', () => {
    const account = sanitizeMailAccount({ address: 'Someone@163.com' })
    expect(account.address).toBe('someone@163.com')
    expect(account.imapHost).toBe('imap.163.com')
    expect(account.imapPort).toBe(993)
    expect(account.smtpHost).toBe('smtp.163.com')
    expect(account.smtpPort).toBe(465)
  })

  it('126 地址走 126 的预设；认不出的域名不瞎猜', () => {
    expect(presetForAddress('a@126.com')?.imapHost).toBe('imap.126.com')
    expect(presetForAddress('a@example.com')).toBeNull()
    const account = sanitizeMailAccount({ address: 'a@example.com' })
    expect(account.imapHost).toBe('')
    expect(account.imapPort).toBe(0)
  })

  it('qQ 地址（含 foxmail.com）走腾讯那套收发服务器', () => {
    const account = sanitizeMailAccount({ address: 'Someone@QQ.com' })
    expect(account.imapHost).toBe('imap.qq.com')
    expect(account.imapPort).toBe(993)
    expect(account.smtpHost).toBe('smtp.qq.com')
    expect(account.smtpPort).toBe(465)
    // foxmail.com 的邮箱也是同一套服务器、同一把授权码
    expect(presetForAddress('a@foxmail.com')?.imapHost).toBe('imap.qq.com')
  })

  it('用户自己填过的服务器不被预设覆盖', () => {
    const account = sanitizeMailAccount({
      address: 'a@163.com',
      imapHost: 'imap.example.com',
      imapPort: 10993,
      smtpHost: 'smtp.example.com',
      smtpPort: 10465,
    })
    expect(account.imapHost).toBe('imap.example.com')
    expect(account.imapPort).toBe(10993)
  })

  it('配置齐不齐的判断', () => {
    expect(mailAccountReady(sanitizeMailAccount({ address: 'a@163.com' }))).toBe(true)
    expect(mailAccountReady(sanitizeMailAccount({ address: 'a@example.com' }))).toBe(false)
    expect(mailAccountReady(sanitizeMailAccount({}))).toBe(false)
  })

  it('账户清单的收敛：没地址的丢、按地址去重、超上限截断', () => {
    const accounts = sanitizeMailAccounts([
      { address: ' A@163.com ' },
      { address: 'a@163.com', imapHost: 'imap.example.com' }, // 同地址：保留前一条，后面的丢
      { address: 'b@qq.com' },
      { imapHost: 'imap.example.com' }, // 没地址的半截，丢
      'not-an-object',
    ])
    expect(accounts.map(account => account.address)).toEqual(['a@163.com', 'b@qq.com'])
    expect(accounts[0].imapHost).toBe('imap.163.com')

    const full = Array.from({ length: MAIL_ACCOUNTS_MAX + 2 }, (_, index) => ({ address: `u${index}@163.com` }))
    expect(sanitizeMailAccounts(full)).toHaveLength(MAIL_ACCOUNTS_MAX)
    expect(sanitizeMailAccounts(undefined)).toEqual([])
    expect(sanitizeMailAccounts('a@163.com')).toEqual([])
  })

  it('后台检查周期：0 = 关闭，其余夹进 1..1440，非数字回默认', () => {
    expect(sanitizeMailPollMinutes(0)).toBe(0)
    expect(sanitizeMailPollMinutes(30)).toBe(30)
    expect(sanitizeMailPollMinutes(2.4)).toBe(2) // 四舍五入取整
    expect(sanitizeMailPollMinutes(0.4)).toBe(0) // 取整后 0，当关闭而不是夹回下限
    expect(sanitizeMailPollMinutes(MAIL_POLL_MAX + 500)).toBe(MAIL_POLL_MAX)
    expect(sanitizeMailPollMinutes(-10)).toBe(MAIL_POLL_MIN)
    expect(sanitizeMailPollMinutes(undefined)).toBe(MAIL_POLL_DEFAULT)
    expect(sanitizeMailPollMinutes('30')).toBe(MAIL_POLL_DEFAULT)
    expect(sanitizeMailPollMinutes(Number.NaN)).toBe(MAIL_POLL_DEFAULT)
  })
})

describe('rFC 2047 编码词', () => {
  it('解 B 编码的 UTF-8 中文', () => {
    // "测试" 的 UTF-8 字节经 B 编码
    expect(decodeEncodedWords('=?utf-8?B?5rWL6K+V?=')).toBe('测试')
  })

  it('解 Q 编码', () => {
    // "测试" 的 Q 编码（UTF-8）
    expect(decodeEncodedWords('=?utf-8?Q?=E6=B5=8B=E8=AF=95?=')).toBe('测试')
    // 下划线当空格
    expect(decodeEncodedWords('=?utf-8?Q?hello_world?=')).toBe('hello world')
  })

  it('解 gb2312 的中文', () => {
    // "中文" 的 GBK 字节（D6 D0 CE C4）经 B 编码
    expect(decodeEncodedWords('=?gb2312?B?1tDOxA==?=')).toBe('中文')
  })

  it('相邻编码词之间的空白缝掉', () => {
    // "测" 与 "试" 各编一词
    expect(decodeEncodedWords('=?utf-8?B?5rWL?= =?utf-8?B?6K+V?=')).toBe('测试')
    expect(decodeEncodedWords('=?utf-8?B?5rWL?=\r\n\t=?utf-8?B?6K+V?=')).toBe('测试')
  })

  it('认不出的字符集原样保留', () => {
    const raw = '=?x-unknown?B?5rWL6K+V?='
    expect(decodeEncodedWords(raw)).toBe(raw)
  })

  it('坏 base64 原样保留', () => {
    const raw = '=?utf-8?B?%%%not-base64%%%?='
    expect(decodeEncodedWords(raw)).toBe(raw)
  })

  it('中文主题 B 编码回去、纯 ASCII 不编码', () => {
    const encoded = encodeRfc2047Word('测试')
    expect(encoded).toMatch(/^=\?utf-8\?B\?[A-Za-z0-9+/]*={0,2}\?=$/)
    expect(decodeEncodedWords(encoded)).toBe('测试')
    expect(encodeRfc2047Word('plain subject')).toBe('plain subject')
  })
})

describe('发信报文构建', () => {
  it('无附件：text/plain 单段', () => {
    const mime = buildMime({
      from: 'me@163.com',
      to: ['you@qq.com'],
      subject: '你好',
      text: '第一行\n第二行',
    })
    expect(mime).toContain('From: me@163.com')
    expect(mime).toContain('To: you@qq.com')
    expect(mime).toMatch(/^Subject: =\?utf-8\?B\?/m)
    expect(mime).toContain('Content-Type: text/plain; charset=utf-8')
    expect(mime).not.toContain('multipart/mixed')
    // 换行归一成 CRLF，且整体是 CRLF 分行
    expect(mime).not.toMatch(/(?<!\r)\n/)
  })

  it('有附件：multipart/mixed 包住文本与文件，文件名走 RFC 2231', () => {
    const mime = buildMime({
      from: 'me@163.com',
      to: ['you@qq.com'],
      subject: '带附件',
      text: '见附件',
      attachments: [
        {
          name: '报告.pdf',
          contentType: 'application/pdf',
          bytesBase64: bytesToBase64(new TextEncoder().encode('pdf-bytes')),
        },
      ],
    })
    expect(mime).toContain('multipart/mixed; boundary=')
    expect(mime).toContain('Content-Type: application/pdf')
    // ASCII 兜底名把非 ASCII 换成下划线（两个中文字符两个下划线），RFC 2231 的是完整百分号编码
    expect(mime).toMatch(/Content-Disposition: attachment; filename="__\.pdf"; filename\*=utf-8''%E6%8A%A5%E5%91%8A\.pdf/)
    expect(mime).toContain(`--${mime.match(/boundary="([^"]+)"/)![1]}--`)
  })

  it('带 HTML：multipart/alternative，纯文本在前、HTML 在后', () => {
    const htmlBody = '<h1>标题</h1><ul><li>☑ 一条</li></ul>'
    const mime = buildMime({
      from: 'me@163.com',
      to: ['me@163.com'],
      subject: '工作日志',
      text: '# 标题\n- [x] 一条',
      html: htmlBody,
    })
    expect(mime).toContain('Content-Type: multipart/alternative; boundary=')
    expect(mime).not.toContain('multipart/mixed')
    const alt = mime.match(/multipart\/alternative; boundary="([^"]+)"/)![1]
    expect(mime).toContain(`--${alt}--`)
    // 收件端挑认得的那一档：纯文本在前、HTML 在后
    const plainAt = mime.indexOf('Content-Type: text/plain; charset=utf-8')
    const htmlAt = mime.indexOf('Content-Type: text/html; charset=utf-8')
    expect(plainAt).toBeGreaterThan(-1)
    expect(htmlAt).toBeGreaterThan(plainAt)
    // HTML 也是 base64：解回来就是传进去的那份
    const start = mime.indexOf('\r\n\r\n', htmlAt) + 4
    const end = mime.indexOf('\r\n--', start)
    const htmlBytes = base64ToBytes(mime.slice(start, end).replace(/\r\n/g, ''))
    expect(htmlBytes).not.toBeNull()
    const decoded = new TextDecoder().decode(htmlBytes ?? new Uint8Array())
    expect(decoded).toBe(htmlBody)
  })

  it('html 正文 + 附件：multipart/mixed 里先正文的 alternative、再文件', () => {
    const mime = buildMime({
      from: 'me@163.com',
      to: ['me@163.com'],
      subject: '带附件',
      text: '文本',
      html: '<p>文本</p>',
      attachments: [
        {
          name: 'a.txt',
          contentType: 'text/plain',
          bytesBase64: bytesToBase64(new TextEncoder().encode('x')),
        },
      ],
    })
    expect(mime).toContain('multipart/mixed; boundary=')
    expect(mime).toContain('multipart/alternative; boundary=')
    expect(mime.indexOf('multipart/alternative')).toBeLessThan(mime.indexOf('Content-Disposition: attachment'))
    // 两层边界各是各的
    const mixed = mime.match(/multipart\/mixed; boundary="([^"]+)"/)![1]
    const alt = mime.match(/multipart\/alternative; boundary="([^"]+)"/)![1]
    expect(mixed).not.toBe(alt)
    expect(mime).toContain(`--${mixed}--`)
    expect(mime).toContain(`--${alt}--`)
  })

  it('超 30 MB 直接拒', () => {
    const big = bytesToBase64(new Uint8Array(31 * 1024 * 1024 / 4 * 3)).slice(0, 31 * 1024 * 1024)
    expect(() =>
      buildMime({
        from: 'me@163.com',
        to: ['you@qq.com'],
        subject: 'too big',
        text: 'x',
        attachments: [
          { name: 'a.bin', contentType: 'application/octet-stream', bytesBase64: big },
        ],
      }),
    ).toThrow(/30 MB/)
  })
})

describe('收信侧解析', () => {
  /** 拼一份最小的 multipart 报文：正文 + 一个内联图 + 一个附件 */
  function sampleMessageBase64(): string {
    const raw = [
      'From: =?utf-8?B?5byg5LiJ?= <alice@example.com>',
      'To: me@163.com',
      'Subject: =?gb2312?B?1tDOxA==?=',
      'Date: Mon, 5 Oct 2026 10:00:00 +0800',
      'MIME-Version: 1.0',
      'Content-Type: multipart/mixed; boundary="BB"',
      '',
      '--BB',
      'Content-Type: multipart/alternative; boundary="AA"',
      '',
      '--AA',
      'Content-Type: text/plain; charset=utf-8',
      '',
      '纯文本正文',
      '--AA',
      'Content-Type: text/html; charset=utf-8',
      '',
      '<p>富文本 <img src="cid:pic1"></p>',
      '--AA--',
      '--BB',
      'Content-Type: image/png',
      'Content-Transfer-Encoding: base64',
      'Content-ID: <pic1>',
      'Content-Disposition: inline',
      '',
      'iVBORw0KGgo=',
      '--BB',
      'Content-Type: application/pdf; name="a.pdf"',
      'Content-Transfer-Encoding: base64',
      'Content-Disposition: attachment; filename="a.pdf"',
      '',
      'JVBERi0=',
      '--BB--',
      '',
    ].join('\r\n')
    return bytesToBase64(new TextEncoder().encode(raw))
  }

  it('parseMessage 拆出文本、HTML、附件与内联图', async () => {
    const parsed = await parseMessage(sampleMessageBase64())
    expect(parsed.subject).toBe('中文')
    expect(parsed.from?.name).toBe('张三')
    expect(parsed.from?.address).toBe('alice@example.com')
    expect(parsed.text).toContain('纯文本正文')
    expect(parsed.html).toContain('富文本')
    expect(parsed.attachments).toHaveLength(1)
    expect(parsed.attachments[0].name).toBe('a.pdf')
    expect(parsed.inline).toHaveLength(1)
    expect(parsed.inline[0].contentId).toBe('pic1')
  })

  it('htmlBody 注入 CSP 与 no-referrer 并把 cid 换成 data URL', async () => {
    const parsed = await parseMessage(sampleMessageBase64())
    const html = htmlBody(parsed)
    expect(html).toContain('Content-Security-Policy')
    expect(html).toContain('img-src * data:')
    expect(html).toContain('name="referrer" content="no-referrer"')
    expect(html).toContain('src="data:image/png;base64,iVBORw0KGgo="')
    expect(html).not.toContain('cid:')
  })

  it('没有 HTML 正文时返回 null', () => {
    expect(htmlBody({
      subject: '',
      from: null,
      text: 'x',
      html: '',
      attachments: [],
      inline: [],
    })).toBeNull()
  })

  it('dark 选项注入整页反色（默认不给），注入的只是样式 —— CSP 一字不动、依旧没有 script-src', async () => {
    const parsed = await parseMessage(sampleMessageBase64())
    expect(htmlBody(parsed)).not.toContain('invert(')
    const dark = htmlBody(parsed, { dark: true })
    // html 的结构样式带 !important；图片那档连底色一起二重反色（透明像素底下还是白纸）
    expect(dark).toContain('html{background:#fff!important;filter:invert(1) hue-rotate(180deg)!important}')
    expect(dark).toContain('img,video,canvas{filter:invert(1) hue-rotate(180deg)!important;background-color:#fff}')
    expect(dark).toContain('img-src * data:')
    expect(dark).not.toContain('script-src')
  })

  it('外链图片放行加载（CSP img-src *），标记不动', async () => {
    const raw = [
      'From: a@b.com',
      'Subject: tracking',
      'Content-Type: text/html; charset=utf-8',
      '',
      '<img src="https://tracker.example.com/pixel">',
      '',
    ].join('\r\n')
    const parsed = await parseMessage(bytesToBase64(new TextEncoder().encode(raw)))
    expect(htmlBody(parsed)).toContain('https://tracker.example.com/pixel')
  })

  it('链接统一改成 target="_top"（点击转交系统浏览器，见 main.rs on_navigation）', async () => {
    const raw = [
      'From: a@b.com',
      'Subject: links',
      'Content-Type: text/html; charset=utf-8',
      '',
      '<a href="https://tr.jd.com/jump?kid=1">没写 target 的</a>',
      '<a href="https://www.jd.com" target="_blank">写了新开窗口的</a>',
      '<a href=\'https://mail.example.com\' target=\'_self\'>单引号的</a>',
      '',
    ].join('\r\n')
    const parsed = await parseMessage(bytesToBase64(new TextEncoder().encode(raw)))
    const html = htmlBody(parsed)
    expect(html).toContain('<a href="https://tr.jd.com/jump?kid=1" target="_top">')
    expect(html).toContain('<a href="https://www.jd.com" target="_top">')
    expect(html).toContain('<a href=\'https://mail.example.com\' target="_top">')
    expect(html).not.toContain('_blank')
  })
})

describe('附件：图片判定与预览地址', () => {
  const part = (contentType: string): ParsedAttachment => ({
    name: 'x',
    contentType,
    contentId: '',
    base64: 'AAA',
  })

  it('按 contentType 的 image/ 前缀判图（大小写不敏感）', () => {
    expect(isImageAttachment(part('image/jpeg'))).toBe(true)
    expect(isImageAttachment(part('IMAGE/PNG'))).toBe(true)
    expect(isImageAttachment(part('application/pdf'))).toBe(false)
    // 信里没写类型的给的就是这个 —— 当普通文件，不往 <img> 里塞二进制
    expect(isImageAttachment(part('application/octet-stream'))).toBe(false)
  })

  it('预览地址是手里的 base64 拼出的 data URL，不落盘', () => {
    expect(attachmentDataUrl(part('image/png'))).toBe('data:image/png;base64,AAA')
  })
})

describe('附件在应用里怎么打开', () => {
  const part = (name: string, contentType = 'application/octet-stream'): ParsedAttachment =>
    ({
      name,
      contentType,
      contentId: '',
      base64: 'AAA',
    })

  it('图、md、html、docx、pptx、pdf、Excel 各归一类，其余是只能另存的普通文件', () => {
    expect(attachmentKind(part('图.png', 'image/png'))).toBe('image')
    expect(attachmentKind(part('说明.md', 'text/markdown'))).toBe('markdown')
    // 服务器把类型改成八位字节流时还得靠扩展名认出来（两条判据互为兜底）
    expect(attachmentKind(part('说明.MD'))).toBe('markdown')
    expect(attachmentKind(part('呼吸.html', 'text/html'))).toBe('html')
    expect(attachmentKind(part('呼吸.HTM'))).toBe('html')
    expect(attachmentKind(part('报告.docx'))).toBe('docx')
    expect(attachmentKind(part('讲稿.pptx'))).toBe('pptx')
    expect(attachmentKind(part('合同.pdf'))).toBe('pdf')
    expect(attachmentKind(part('合同.PDF'))).toBe('pdf')
    expect(attachmentKind(part('统计.xlsx'))).toBe('sheet')
    expect(attachmentKind(part('统计.XLS'))).toBe('sheet')
    expect(attachmentKind(part('统计.xlsm'))).toBe('sheet')
    expect(attachmentKind(part('老文档.doc'))).toBe('file')
    expect(attachmentKind(part('老讲稿.ppt'))).toBe('file')
    expect(attachmentKind(part('打包.zip'))).toBe('file')
    expect(attachmentKind(part('没有扩展名'))).toBe('file')
    expect(attachmentKind(part('.md'))).toBe('file')
  })

  it('没写扩展名时按 contentType 认（长 MIME 那两种与 pdf、html）', () => {
    expect(attachmentKind(part('未命名', 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'))).toBe('docx')
    expect(attachmentKind(part('未命名', 'application/vnd.openxmlformats-officedocument.presentationml.presentation'))).toBe('pptx')
    expect(attachmentKind(part('未命名', 'application/pdf'))).toBe('pdf')
    expect(attachmentKind(part('未命名', 'text/html'))).toBe('html')
    expect(attachmentKind(part('未命名', 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'))).toBe('sheet')
    expect(attachmentKind(part('未命名', 'application/vnd.ms-excel'))).toBe('sheet')
  })

  it('每类给一个色（唯一按文件类型着色的一处，见 attachmentTint 的说明）', () => {
    const kinds = [
      'pdf',
      'docx',
      'pptx',
      'markdown',
      'html',
      'image',
      'sheet',
      'file',
    ] as const
    const colors = kinds.map(kind => attachmentTint(kind))
    // 八类各有各的色，认不出的那种是中性灰
    expect(new Set(colors).size).toBe(kinds.length)
    for (const color of colors) expect(color).toMatch(/^#[0-9a-f]{6}$/)
    expect(attachmentTint('file')).toBe('#8a8a8a')
  })

  it('角标取扩展名（大写、最多 4 个字符），认不出给 FILE', () => {
    expect(attachmentBadge(part('需求.md'))).toBe('MD')
    expect(attachmentBadge(part('新建 DOCX 文档.docx'))).toBe('DOCX')
    expect(attachmentBadge(part('说明.markdown'))).toBe('MARK')
    expect(attachmentBadge(part('呼吸.html'))).toBe('HTML')
    expect(attachmentBadge(part('没有扩展名'))).toBe('FILE')
    expect(attachmentBadge(part('.md'))).toBe('FILE')
  })

  it('文本读出来是 UTF-8（markdown 预览用），坏 base64 给空串', () => {
    const text = bytesToBase64(new TextEncoder().encode('# 标题\n正文'))
    expect(attachmentText({
      ...part('说明.md'),
      base64: text,
    })).toBe('# 标题\n正文')
    expect(attachmentText({
      ...part('说明.md'),
      base64: '不是 base64',
    })).toBe('')
  })
})

describe('hTML 附件的预览文档', () => {
  const page = (markup: string): ParsedAttachment => ({
    name: '呼吸.html',
    contentType: 'text/html',
    contentId: '',
    base64: bytesToBase64(new TextEncoder().encode(markup)),
  })

  it('戴上与正文同一套沙箱头（CSP + no-referrer），头部之外的东西一个字节不动', () => {
    const doc = attachmentHtml(page('<html><head><title>呼吸</title></head><body><img src="https://cdn.example.com/hero.png"></body></html>'))
    expect(doc).toContain('Content-Security-Policy')
    expect(doc).toContain(`default-src 'none'`)
    expect(doc).toContain('img-src * data:')
    expect(doc).toContain('name="referrer" content="no-referrer"')
    // 外链图片照旧留在文档里（与正文那条口子同一个口径），正文本身原样
    expect(doc).toContain('https://cdn.example.com/hero.png')
    expect(doc).toContain('<title>呼吸</title>')
    // 声明进 head 里，不在文档外面挂着
    expect(doc.indexOf('Content-Security-Policy')).toBeLessThan(doc.indexOf('<body>'))
  })

  it('只有片段、没有 head / html 的也照样戴得上沙箱头', () => {
    expect(attachmentHtml(page('<p>一段</p>'))).toContain('<meta http-equiv="Content-Security-Policy"')
  })

  it('放行内联脚本、但不放行任何外链脚本（跑自己带的代码可以，去 CDN 取不行）', () => {
    const script = '<script>document.title = "跑起来了"</scr' + 'ipt>'
    const doc = attachmentHtml(page(script))
    const csp = doc.match(/Content-Security-Policy" content="([^"]+)"/)?.[1] ?? ''
    expect(csp).toContain(`script-src 'unsafe-inline'`)
    // 这条指令里不许再冒出别的来源（http(s) / 'self' / 通配）
    expect(csp).not.toMatch(/script-src[^;]*(https?:|'self'|\*)/)
    // connect-src 跟着 default-src 'none'：脚本也去不了外网、打不到 IPC 那一条
    expect(csp).toContain(`default-src 'none'`)
    expect(csp).toContain('font-src data:')
  })

  it('正文那一档照旧一行脚本都不跑（脚本只在 HTML 附件那一档放行）', async () => {
    const raw = [
      'From: a@b.com',
      'Subject: 带脚本的信',
      'Content-Type: text/html; charset=utf-8',
      '',
      `<script>alert(1)</scr${'ipt'}><p>正文</p>`,
      '',
    ].join('\r\n')
    const body = htmlBody(await parseMessage(bytesToBase64(new TextEncoder().encode(raw))))
    expect(body).toContain('Content-Security-Policy')
    // 正文那份 CSP 里根本没有 script-src 这一条 —— 脚本落回 default-src 'none'
    expect(body).not.toContain('script-src')
  })

  it('链接统一 target="_top"（沙箱里点击转交系统浏览器）', () => {
    const doc = attachmentHtml(page('<a href="https://example.com/x">点我</a>'))
    expect(doc).toContain('<a href="https://example.com/x" target="_top">')
  })

  it('按文档声明的字符集解（国内工具的产物常是 GBK），没声明才按 UTF-8', () => {
    // 头一句是 ASCII（GBK 与 UTF-8 同序），后面那四字节是「呼吸」的 GBK 编码
    const bytes = new Uint8Array([
      ...new TextEncoder().encode('<meta charset="gbk"><p>'),
      0xBA,
      0xF4,
      0xCE,
      0xFC,
      ...new TextEncoder().encode('</p>'),
    ])
    const doc = attachmentHtml({
      name: '呼吸.html',
      contentType: 'text/html',
      contentId: '',
      base64: bytesToBase64(bytes),
    })
    expect(doc).toContain('<p>呼吸</p>')
    // 同样的字节按 UTF-8 解就是一堆替换符 —— 声明没被认的话这里会露出来
    expect(doc).not.toContain('\uFFFD')
  })

  it('坏 base64 给空文档（弹层里就是一块白）', () => {
    const doc = attachmentHtml({
      name: '呼吸.html',
      contentType: 'text/html',
      contentId: '',
      base64: '不是 base64',
    })
    // 沙箱头仍在（任何输出都得带），但正文必须是空的：坏 base64 解不出字节，解出来是垃圾的话这里会露出来
    expect(doc).toContain('Content-Security-Policy')
    const body = doc.replace(/<meta[^>]*>/g, '')
    expect(body.trim()).toBe('')
  })
})

describe('附件名的归一（RFC 2231 扩展参数优先）', () => {
  const header = (line: string): string => `Subject: x\r\n${line}\r\n\r\nbody`

  it('两份都在时摘掉纯参数，扩展那份留给 postal-mime 解', () => {
    const raw = header(`Content-Disposition: attachment; filename="__ DOCX __.docx"; filename*=utf-8''%E6%B5%8B%E8%AF%95.docx`)
    expect(preferExtendedFilenames(raw)).toContain(`Content-Disposition: attachment; filename*=utf-8''%E6%B5%8B%E8%AF%95.docx`)
    expect(preferExtendedFilenames(raw)).not.toContain(`filename="__ DOCX __.docx"`)
  })

  it('续行写法（filename*0*）同样认，Content-Type 的 name 一并管', () => {
    const raw = header(`Content-Type: application/pdf; name="__.pdf"; name*0*=utf-8''%E6%B5%8B; name*1*=%E8%AF%95.pdf`)
    const fixed = preferExtendedFilenames(raw)
    expect(fixed).toContain('name*0*=')
    expect(fixed).not.toContain('name="__.pdf"')
  })

  it('只有扩展参数、或只有纯参数时一个字都不动', () => {
    const onlyStarred = header(`Content-Disposition: attachment; filename*=utf-8''%E6%B5%8B%E8%AF%95.docx`)
    const onlyPlain = header('Content-Disposition: attachment; filename="__.docx"')
    expect(preferExtendedFilenames(onlyStarred)).toBe(onlyStarred)
    expect(preferExtendedFilenames(onlyPlain)).toBe(onlyPlain)
  })

  it('引号串里的分号不当分隔符，别的参数原样留着', () => {
    const raw = header(`Content-Disposition: attachment; filename="a;b.docx"; filename*=utf-8''c%3Bd.docx; size=1`)
    expect(preferExtendedFilenames(raw)).toBe(header(`Content-Disposition: attachment; filename*=utf-8''c%3Bd.docx; size=1`))
  })

  it('只有扩展参数的来信（别人发的）也解得出来', async () => {
    const raw = [
      'From: a@b.com',
      'Subject: 附件',
      'MIME-Version: 1.0',
      'Content-Type: multipart/mixed; boundary="BB"',
      '',
      '--BB',
      'Content-Type: text/plain; charset=utf-8',
      '',
      '正文',
      '--BB',
      `Content-Disposition: attachment; filename*=utf-8''%E6%B5%8B%E8%AF%95%E6%8A%A5%E5%91%8A.md`,
      'Content-Type: text/markdown',
      '',
      '# hi',
      '--BB--',
      '',
    ].join('\r\n')
    const parsed = await parseMessage(bytesToBase64(new TextEncoder().encode(raw)))
    expect(parsed.attachments.map(attachment => attachment.name)).toEqual(['测试报告.md'])
  })

  it('续行写法（filename*0*）解出来也是完整名字', async () => {
    const raw = [
      'From: a@b.com',
      'Subject: 附件',
      'MIME-Version: 1.0',
      'Content-Type: multipart/mixed; boundary="BB"',
      '',
      '--BB',
      'Content-Type: text/plain; charset=utf-8',
      '',
      '正文',
      '--BB',
      `Content-Disposition: attachment; filename="__.md"; filename*0*=utf-8''%E6%B5%8B%E8%AF%95; filename*1*=%E6%8A%A5%E5%91%8A.md`,
      'Content-Type: text/markdown',
      '',
      '# hi',
      '--BB--',
      '',
    ].join('\r\n')
    const parsed = await parseMessage(bytesToBase64(new TextEncoder().encode(raw)))
    expect(parsed.attachments.map(attachment => attachment.name)).toEqual(['测试报告.md'])
  })

  it('自己发的信读回来是原名（发信构建 → 收信解析整条路）', async () => {
    const raw = buildMime({
      from: 'me@163.com',
      to: ['you@qq.com'],
      subject: '测试附件',
      text: '正文',
      attachments: [
        {
          name: '测试 DOCX 文档.docx',
          contentType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
          bytesBase64: bytesToBase64(new TextEncoder().encode('x')),
        },
        {
          name: '测试.md',
          contentType: 'text/markdown',
          bytesBase64: bytesToBase64(new TextEncoder().encode('# hi')),
        },
      ],
    })
    // 报文里是「纯参数 + filename*」两份都在 —— 这正是以前读回来变 `__` 的那种
    expect(raw).toContain('filename="__ DOCX __.docx"')
    const parsed = await parseMessage(bytesToBase64(new TextEncoder().encode(raw)))
    expect(parsed.attachments.map(attachment => attachment.name)).toEqual(['测试 DOCX 文档.docx', '测试.md'])
  })
})

describe('展示层的拆解', () => {
  it('发件人名字优先，编码词解码；没名字退回地址', () => {
    expect(displaySender('Alice <alice@example.com>')).toBe('Alice')
    expect(displaySender('=?utf-8?B?5byg5LiJ?= <alice@example.com>')).toBe('张三')
    expect(displaySender('bob@example.com')).toBe('bob@example.com')
    expect(senderAddress('Alice <alice@example.com>')).toBe('alice@example.com')
    expect(senderAddress('bob@example.com')).toBe('bob@example.com')
  })

  it('收件人列表：逐个展示名顿号连接，引号里的逗号不当分隔符', () => {
    expect(displayRecipients('Alice <alice@example.com>, 李四 <lisi@qq.com>')).toBe('Alice、李四')
    expect(displayRecipients('"Doe, John" <john@example.com>, a@b.com')).toBe('Doe, John、a@b.com')
    expect(displayRecipients('bob@example.com')).toBe('bob@example.com')
    expect(displayRecipients('')).toBe('')
    expect(displayRecipients(', ,')).toBe('')
  })

  it('收件人地址取第一个（发件箱里回信的落点）', () => {
    expect(recipientAddress('Alice <alice@example.com>, b@c.com')).toBe('alice@example.com')
    expect(recipientAddress('a@b.com')).toBe('a@b.com')
    expect(recipientAddress('')).toBe('')
  })

  it('第一个收件人的展示名（发件箱里「存为联系人」用它当名字）', () => {
    expect(recipientDisplay('Alice <alice@example.com>, b@c.com')).toBe('Alice')
    expect(recipientDisplay('bob@example.com')).toBe('bob@example.com')
    expect(recipientDisplay('')).toBe('')
  })

  it('日期解析成短串，解析不动原样给', () => {
    expect(displayDate('Mon, 5 Oct 2026 10:00:00 +0800')).toMatch(/^\d{2}\/\d{2} \d{2}:\d{2}$/)
    expect(displayDate('not a date')).toBe('not a date')
    expect(displayDate('')).toBe('')
  })

  it('清单日期：今天给时刻、昨天给昨天、同年给月日、跨年给年月日', () => {
    const now = new Date(2026, 10, 11, 20, 0)
    expect(displayListDate('2026-11-11T19:35:00', now)).toBe('19:35')
    expect(displayListDate('2026-11-10T12:22:00', now)).toBe('昨天')
    expect(displayListDate('2026-11-07T15:08:00', now)).toBe('11/07')
    expect(displayListDate('2025-12-31T22:00:00', now)).toBe('2025/12/31')
    // 跨年那一刻的「昨天」照旧按日历日算，不按年份拆开
    expect(displayListDate('2025-12-31T22:00:00', new Date(2026, 0, 1, 1, 0))).toBe('昨天')
    expect(displayListDate('not a date', now)).toBe('not a date')
    expect(displayListDate('', now)).toBe('')
  })

  it('日期的时间戳给排序用：解析不动给 0', () => {
    const older = mailTime('Mon, 5 Oct 2026 10:00:00 +0800')
    const newer = mailTime('Tue, 6 Oct 2026 09:00:00 +0800')
    expect(older).toBeGreaterThan(0)
    expect(newer).toBeGreaterThan(older)
    expect(mailTime('not a date')).toBe(0)
    expect(mailTime('')).toBe(0)
  })

  it('来源标注：本地部分 + 域名第一段，拆不动的原样给', () => {
    expect(accountTag('ZhangSan@163.com')).toBe('ZhangSan@163')
    expect(accountTag('lisi@qq.com')).toBe('lisi@qq')
    expect(accountTag('a@mail.corp.example.com')).toBe('a@mail')
    expect(accountTag('no-at-sign')).toBe('no-at-sign')
    expect(accountTag('@163.com')).toBe('@163.com')
  })
})

describe('广告邮件的识别', () => {
  const base = { subject: '周末的照片', from: 'alice@example.com' }

  it('黑名单说了算：用户标记过的发件人，过去将来的信都算广告', () => {
    expect(isBulkMail({ ...base, subject: 'Re: 项目排期', from: '张三 <zhang@corp.com>' }, ['zhang@corp.com'])).toBe(true)
    // 发件人头部带着显示名也认得出地址（senderAddress 提取）
    expect(isBulkMail(base, ['alice@example.com'])).toBe(true)
    expect(isBulkMail(base, [])).toBe(false)
    // 别的发件人不连坐
    expect(isBulkMail({ ...base, from: 'bob@example.com' }, ['alice@example.com'])).toBe(false)
  })

  it('带通知类 List-Unsubscribe 场景不再误拦（该信号已弃用：正常通知邮件也带）', () => {
    // 网易收件箱实测：注册确认、订单提醒这类都带 List-Unsubscribe —— 只凭它拦会误伤一片。
    // isBulkMail 不再收这个字段；这类信只有发件人进黑名单或撞上启发式才算广告。
    expect(isBulkMail({ subject: '你的帐号创建成功', from: 'noreply@github.com' })).toBe(false)
    expect(isBulkMail({ subject: '订单已发货', from: 'order@shop.example.com' })).toBe(false)
  })

  it('发件人地址一眼是批量发的算；事务性前缀不误伤', () => {
    expect(isBulkMail({ ...base, from: 'promo@shop.example.com' })).toBe(true)
    expect(isBulkMail({ ...base, from: '京东会员 <newsletter@mail.jd.com>' })).toBe(true)
    expect(isBulkMail({ ...base, from: 'no-reply@service.example.com' })).toBe(false)
    // 订单确认这类走 service / order 前缀 —— 不能拦
    expect(isBulkMail({ ...base, from: 'order@shop.example.com', subject: '订单已发货' })).toBe(false)
    // 裸的 news 前缀不收：LinkedIn 这类正常通知就从 news@ 发
    expect(isBulkMail({ ...base, from: 'LinkedIn <news@linkedin.com>', subject: '你出现了新的职位推荐' })).toBe(false)
  })

  it('主题里的广告词算（中文包含、英文整词）', () => {
    expect(isBulkMail({ ...base, subject: '【京东】限时秒杀 全场 5 折' })).toBe(true)
    expect(isBulkMail({ ...base, subject: '双11 狂欢节提前购' })).toBe(true)
    // wholesale 不是 sale；整词匹配不误伤
    expect(isBulkMail({ ...base, subject: 'wholesale price inquiry' })).toBe(false)
    expect(isBulkMail({ ...base, subject: '周末拍的照片已修好' })).toBe(false)
    expect(isBulkMail({ ...base, subject: '关于项目排期的一封信' })).toBe(false)
  })

  it('事务信里也常见的词不收进词表：续费提醒、券过期通知、订阅的周刊不算广告', () => {
    expect(isBulkMail({ ...base, subject: '您的会员即将到期，续费享限时优惠' })).toBe(false)
    expect(isBulkMail({ ...base, subject: '您的优惠券还有 3 天过期' })).toBe(false)
    expect(isBulkMail({ ...base, subject: '科技爱好者周刊（第 200 期）' })).toBe(false)
    expect(isBulkMail({ ...base, subject: '【支付宝】红包到账通知' })).toBe(false)
    expect(isBulkMail({ ...base, subject: 'New comment on your post' })).toBe(false)
  })

  it('黑名单的收敛：trim、小写、去重，认不出像地址的丢掉', () => {
    expect(sanitizeMailBulkSenders([
      ' A@B.com ',
      'a@b.com',
      'not-an-address',
      '',
      42,
      null,
    ])).toEqual(['a@b.com'])
    expect(sanitizeMailBulkSenders(undefined)).toEqual([])
    expect(sanitizeMailBulkSenders('a@b.com')).toEqual([])
  })

  it('角标只数正常未读：已读不算，推广段与黑名单发件人都不算', () => {
    const mails = [
      { seen: false, subject: '项目排期', from: '张三 <zhang@corp.com>' },
      { seen: true, subject: '已读的信', from: 'li@corp.com' },
      { seen: false, subject: '【京东】限时秒杀 全场 5 折', from: 'ad@mail.jd.com' },
      { seen: false, subject: '推广通知', from: 'promo@shop.example.com' },
      { seen: false, subject: '周报', from: 'spam@corp.com' },
    ]
    expect(countUnreadMails(mails)).toBe(2)
    // 用户亲手标过的发件人也不进角标（与清单的推广段同一口径）
    expect(countUnreadMails(mails, ['spam@corp.com'])).toBe(1)
    expect(countUnreadMails([])).toBe(0)
  })
})

describe('通讯录', () => {
  it('联系人收敛：地址 trim / 小写，没 @ 的整条作废，名字 trim 后限长', () => {
    expect(sanitizeMailContact({ name: ' 张三 ', address: ' Zhang@163.COM ' })).toEqual({
      name: '张三',
      address: 'zhang@163.com',
    })
    expect(sanitizeMailContact({ name: 'x', address: 'not-an-address' }).address).toBe('')
    expect(sanitizeMailContact(undefined)).toEqual({ name: '', address: '' })
    expect(sanitizeMailContact({
      name: 'x'.repeat(100),
      address: 'a@b.com',
    }).name).toHaveLength(MAIL_CONTACT_NAME_MAX)
  })

  it('整份通讯录：没地址的丢、按地址去重（先来的名字留着）、超上限截断', () => {
    const contacts = sanitizeMailContacts([
      { name: '张三', address: 'a@b.com' },
      { name: '别名', address: 'A@B.com' },
      { name: '没地址' },
      { name: '李四', address: 'c@d.com' },
      null,
    ])
    expect(contacts).toEqual([
      { name: '张三', address: 'a@b.com' },
      { name: '李四', address: 'c@d.com' },
    ])
    expect(sanitizeMailContacts(undefined)).toEqual([])
    expect(sanitizeMailContacts('a@b.com')).toEqual([])
    const full = Array.from({ length: MAIL_CONTACTS_MAX + 2 }, (_, index) => ({ address: `u${index}@163.com` }))
    expect(sanitizeMailContacts(full)).toHaveLength(MAIL_CONTACTS_MAX)
  })

  it('怎么叫一个人：有名字给「名字 <地址>」，没名字只给地址', () => {
    expect(contactLabel({ name: '张三', address: 'a@b.com' })).toBe('张三 <a@b.com>')
    expect(contactLabel({ name: '', address: 'a@b.com' })).toBe('a@b.com')
  })

  it('按地址找人：大小写不敏感，空地址找不到', () => {
    const contacts = [
      { name: '张三', address: 'a@b.com' },
    ]
    expect(contactOf(contacts, ' A@B.com ')?.name).toBe('张三')
    expect(contactOf(contacts, '')).toBeUndefined()
    expect(contactOf(contacts, 'c@d.com')).toBeUndefined()
  })

  it('写信框收件人那一行的值拆成地址：逗号 / 分号（中英文）/ 空白都算分隔符', () => {
    expect(splitTypedAddresses(['a@b.com, c@d.com； e@f.com'])).toEqual(['a@b.com', 'c@d.com', 'e@f.com'])
    expect(splitTypedAddresses([])).toEqual([])
  })
})

describe('附件片的展示辅助', () => {
  const file: ParsedAttachment = {
    name: '报价.pdf',
    mimeType: 'application/pdf',
    contentType: 'application/pdf',
    base64: 'AA'.repeat(300),
    size: 450,
    inline: false,
  } as unknown as ParsedAttachment

  it('尺寸按 base64 长 × 3/4 估算，走与别处同一套 formatMailSize', () => {
    expect(attachmentSizeText(file.base64)).toBe('450 B')
  })

  it('认得出的类型能在应用里打开，file 档只另存；标题把「点开去哪儿」说清', () => {
    expect(attachmentOpenable(file)).toBe(true)
    expect(attachmentHint(file)).toBe('报价.pdf（450 B），点开在应用里看')

    const zip = {
      ...file,
      name: '资料.zip',
      mimeType: 'application/zip',
      contentType: 'application/zip',
    }
    expect(attachmentOpenable(zip)).toBe(false)
    expect(attachmentHint(zip)).toBe('资料.zip（450 B），点开另存')
  })
})
