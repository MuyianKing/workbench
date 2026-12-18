import type { MailAccount, MailAttachmentInput, MailContact, MailFolder, ParsedAttachment, ParsedMail } from '@workbench/mail'
import type { Result } from '@/types'
import type { MailSummary } from '@/workbench/mail'
import { fail, ok } from '@workbench/core'
import { buildMime, contactOf, countUnreadMails, displayDate, displayRecipients, displaySender, isBulkMail, mailAccountReady, mailTime, parseMessage, projectContacts, recipientAddress, recipientDisplay, sanitizeMailContact, senderAddress } from '@workbench/mail'
import { defineStore } from 'pinia'
/**
 * 邮箱页的状态。
 *
 * **数据流**：设置里的账户清单（`settings.mailAccounts`，空 = 出口关闭）→
 * 适配层（`workbench/mail.ts`，invoke mail_* 命令，一个账户一条）→ Rust 现连现断跑
 * IMAP/SMTP → 这一层做策略：多账户的清单合并成一份（每封打上来源账户、按头部日期
 * 新在前 —— 不按来源分组）、正文按 (文件夹, 账户, uid) 缓存（页面会话内存，不落盘）、
 * MIME 解析（@workbench/mail 的 parseMessage）；沙箱文档由阅读栏按当前主题现场生成
 * （htmlBody 的 dark 选项，缓存里只存解析件）。
 *
 * **左栏头部那颗分段选择器有三签**（`tab`）：收件箱 / 已发送 / 通讯录。前两签是文件夹
 * （`folder`，清单一次只装当前那个，切过去就重拉，见 `setFolder`）；通讯录签把邮件
 * 清单与阅读栏都收起来、只摆联系人名单（清单留在内存里，切回来不用重拉）。
 * uid 只在单个文件夹里唯一，所以身份键（`key`）与正文缓存键都把文件夹带上。
 * 广告过滤只对收件箱生效 —— 发件箱里「发件人」是自己，拿它判广告毫无道理。
 *
 * **拉取时机**：进页面 / 手动刷新 / 切文件夹各拉一次；另外 Rust 侧有一条后台监视线程
 * （`mail_watch.rs`，只盯收件箱），按设置的周期（mailPollMinutes，默认 30 分钟、可关）
 * 对配好的账户查新邮件，有未读的新信弹系统通知（账户清单、广告黑名单与周期由
 * `startWatch` 在启动时整份登记过去，改了就重登）。
 * 这个应用不上报任何数据，邮箱的检查目标也只有用户自己配的那台服务器。各账户
 * 并行各拉各的，谁的失败只记谁的一句话（其余照常显示）。
 * **广告邮件不进收件箱清单**（isBulkMail 的三路启发式，见 @workbench/mail）：
 * 单独收进清单底部分开的一段（showBulk 控制折叠），勾选 / 删除 / 右键与正常邮件
 * 同一套 —— 误拦了有地方找。发送成功不主动重拉收件箱（新信未必排得进最近 50 封），
 * 用户自己点刷新；发件箱正开着就顺手重拉一次（服务器自己会把刚发的存进已发送）。
 *
 * **通讯录**（`settings.mailContacts`）是一份只住在本机的小名单：右键「存为联系人」
 * 把这一行的对方（收件箱看发件人、发件箱看收件人）攒进去，写邮件的收件人从它里面挑。
 * 地址就是身份（按地址去重），只读写设置，不碰服务器、不进任何出口。
 */
import { computed, ref, watch } from 'vue'
import { notifyError } from '@/notify'
import { deleteMails as deleteMailsOnServer, fetchMailBody, fetchMailList, registerMailWatch, saveMailAttachment, sendMail, setMailSeen } from '@/workbench/mail'
import { stampContact } from '@/workbench/mail-contacts'
import { useNavStore } from './nav'
import { useSettingsStore } from './settings'

/** 列表一次拉多少封（每个账户各拉这么多）：个人收件箱看个最近一周够用了 */
export const MAIL_LIST_LIMIT = 50

/** 合并清单里的一封：适配层摘要 ＋ 来源账户与它的复合键 */
export type MailListItem = MailSummary & {
  /** 这封信是哪个账户收的（账户地址，就是清单行上标注的来源） */
  account: string
  /** 这封在哪个文件夹里（收件箱 / 已发送）—— 命令与身份键都要它 */
  folder: MailFolder
  /** (文件夹, 账户, uid) 拼成的身份：uid 只在单个文件夹里唯一，跨账户、跨文件夹都会撞 */
  key: string
}

/**
 * 角标账本里的一条未读：只留计数与广告识别要用的三样（isBulkMail 认 subject / from）。
 * 推广段过滤在计数的计算属性里现场做 —— 用户「标记为广告」时角标立刻跟着掉，不必等下一轮。
 */
interface UnreadMail {
  uid: number
  subject: string
  from: string
}

/** 打开的一封信：都是展示层直接能用的形态（解码过、日期格式化过） */
export interface MailMessage {
  account: string
  folder: MailFolder
  key: string
  uid: number
  subject: string
  fromText: string
  fromAddress: string
  /** 收件人（发件箱的阅读栏摆它，回信也发给它）；没有收件人给空串 */
  toText: string
  toAddress: string
  dateText: string
  /**
   * 原始解析件：sandbox iframe 用的文档不在这里 —— 阅读栏按当前主题现场生成
   * （htmlBody 的 dark 选项，暗色下注入整页反色），切主题跟着换。没有 HTML
   * 正文时 parsed.html 是空串，展示层走纯文本。
   */
  parsed: ParsedMail
  text: string
  attachments: ParsedAttachment[]
}

/** 回信的预填：用哪个账户发（收信的那个）、收件人、主题与要引用的原文 */
export interface MailReplyTarget {
  from: string
  to: string
  subject: string
  text: string
}

export const useMailStore = defineStore('mail', () => {
  const settings = useSettingsStore()

  /** 配齐了的账户（清单里半截配置的连不了，不进这份） */
  const accounts = computed<MailAccount[]>(() => settings.settings.mailAccounts.filter(mailAccountReady))
  /** 一个配好的账户都没有 = 出口关闭；授权码在不在要到连的时候才知道（在凭据管理器里） */
  const configured = computed(() => accounts.value.length > 0)

  /** 按地址找账户的连接配置（账户删了 / 配置改了之后找不到，就干不了那件事） */
  function accountOf(address: string): MailAccount | undefined {
    return accounts.value.find(account => account.address === address)
  }

  // ---------- 文件夹（收件箱 / 已发送） ----------

  /** 现在在看哪个文件夹：清单、阅读栏、命令与缓存键都跟着它 */
  const folder = ref<MailFolder>('inbox')
  const folderLabel = computed(() => (folder.value === 'sent'
    ? '已发送'
    : '收件箱'))

  // ---------- 左栏这一签（两个邮件文件夹 + 通讯录） ----------

  /**
   * 左栏头部那颗分段选择器选的是哪一签：收件箱 / 已发送 / **通讯录**。
   * `folder` 仍是命令与身份键认的那个文件夹 —— 切到通讯录不动它（清单留着，
   * 切回邮件签不用重拉），所以这两件事得分开记。
   */
  const tab = ref<MailFolder | 'contacts'>('inbox')

  /**
   * 切签：两个邮件签走切文件夹那套（关阅读栏、清清单、重拉）；通讯录签只把阅读栏收掉 ——
   * 清单留在内存里，切回收件箱立刻还是那批信。
   */
  function setTab(next: MailFolder | 'contacts'): void {
    if (tab.value === next)
      return
    if (next === 'contacts') {
      tab.value = next
      closeMail()
      // 进通讯录签拉一轮：把别的设备推上来的联系人并进来（失败只留一行字）
      void syncContacts()
      return
    }
    setFolder(next)
  }

  /**
   * 切文件夹：清单与阅读栏都换一份（正文缓存留着 —— 键里带了文件夹，切回来不用重下），
   * 立刻重拉。切的时候正在途中的那次拉取会被丢掉（见 refreshList 里的比对）。
   */
  function setFolder(next: MailFolder): void {
    // 通知点开那一条也会走到这儿：从通讯录签上被叫回来时，签也得跟着回到邮件上
    tab.value = next
    if (folder.value === next)
      return
    folder.value = next
    closeMail()
    all.value = []
    listErrors.value = []
    void refreshList()
  }

  // ---------- 清单（当前文件夹、多账户合并） ----------

  /** 拉回来的全部摘要（不筛）；画在清单上的是 list 这份过滤后的视图 */
  const all = ref<MailListItem[]>([])
  /** 广告邮件要不要也画出来（底部那行「已略过 N 封推广」点开的开关，只在收件箱） */
  const showBulk = ref(false)
  const listLoading = ref(false)
  /** 每个拉取失败的账户一句话（其余账户的信照常显示） */
  const listErrors = ref<string[]>([])
  /**
   * 在途的那次拉取：并发调用共享同一个 Promise，而不是各自开一轮（通知点击
   *  与页面挂载可能前后脚各调一次 —— 共享才不会拿着旧清单去找刚到的那封）
   */
  let listInFlight: Promise<void> | null = null

  /** 用户右击「标记为广告」攒下的发件人黑名单（设置里的 mailBulkSenders） */
  const bulkSenders = computed(() => settings.settings.mailBulkSenders)

  /** 发件箱里不筛广告：那儿的「发件人」是自己，按发件人判广告毫无道理 */
  const isSent = computed(() => folder.value === 'sent')

  const list = computed(() =>
    isSent.value
      ? all.value
      : all.value.filter(item => !isBulkMail(item, bulkSenders.value)),
  )
  /**
   * 识别成推广 / 广告的那部分：**不进**上面的收件箱清单 —— 收进清单底部分开的一段
   *  （showBulk 控制那段折不折），展开也不与正常邮件混排。发件箱里永远是空的。
   */
  const bulkList = computed(() =>
    isSent.value
      ? []
      : all.value.filter(item => isBulkMail(item, bulkSenders.value)),
  )
  const bulkCount = computed(() => bulkList.value.length)

  // ---------- 导航栏角标（收件箱未读数） ----------

  /**
   * 各账户收件箱里**未读**的摘要（最近 50 封窗口内，与清单同一个窗口）。只当账本用：
   * 计数在 unread 里逐条过 isBulkMail —— 推广段与黑名单发件人不计入（与清单的可见口径一致）。
   * 来源两路：后台监视每轮的 `mail:unread`（Rust 取完就推）与进页面 / 刷新拉回来的清单。
   */
  const unreadMails = ref<Record<string, UnreadMail[]>>({})

  /**
   * 最近一次本地读信 / 删信 / 清单同步的时刻（毫秒）。后台那一路推的是「本轮**开始取数**时」
   * 的快照：比它更早的整批丢掉，否则刚读完的三封会被一个慢半拍的轮询又刷回未读。
   */
  let unreadLocalAt = 0

  /** 导航栏上的未读数：只数看得见的那部分（推广段 / 黑名单发件人不算） */
  const unread = computed(() => {
    let total = 0
    for (const account of accounts.value) {
      const mails = unreadMails.value[account.address] ?? []
      total += countUnreadMails(mails, bulkSenders.value)
    }
    return total
  })

  /** 换掉一个账户的未读清单（整份替换才触发响应；就地推数组不会） */
  function setAccountUnread(address: string, mails: UnreadMail[]): void {
    unreadMails.value = { ...unreadMails.value, [address]: mails }
  }

  /** 记一次本地改动：此后推来的、比它更早开始取数的后台结果一律不采用 */
  function touchUnread(): void {
    unreadLocalAt = Date.now()
  }

  /** 这封已经读掉了（打开即已读 / 手动标已读 / 删除）：从账本里摘掉 */
  function forgetUnread(account: string, uid: number): void {
    touchUnread()
    const mails = unreadMails.value[account]
    if (!mails?.some(mail => mail.uid === uid))
      return
    setAccountUnread(account, mails.filter(mail => mail.uid !== uid))
  }

  /** 标回未读：把那封补回账本（只在收件箱；发件箱本来就不计） */
  function restoreUnread(item: MailListItem): void {
    if (item.folder !== 'inbox')
      return
    touchUnread()
    const mails = unreadMails.value[item.account] ?? []
    if (mails.some(mail => mail.uid === item.uid))
      return
    setAccountUnread(item.account, [
      ...mails,
      { uid: item.uid, subject: item.subject, from: item.from },
    ])
  }

  /** 一封在某个文件夹里的身份键 —— uid 只在单个文件夹里唯一，三个字段缺一不可 */
  function mailKey(folder: MailFolder, account: string, uid: number): string {
    return `${folder}/${account}/${uid}`
  }

  /**
   * 各账户并行各拉各的，合并成一份：每封打上来源账户，按头部日期新在前（不按来源
   * 分组 —— 看的就是一条时间线）；谁的失败只记谁的一句话，不挡别人。
   * 并发调用共享在途的那次（见 listInFlight）；拉的过程中切了文件夹，这批结果
   * 已经不是用户要看的那份了，丢掉不写进清单（切过去那次拉取会顶上）。
   */
  function refreshList(): Promise<void> {
    if (listInFlight)
      return listInFlight
    if (!configured.value) {
      all.value = []
      listErrors.value = []
      return Promise.resolve()
    }
    const requested = folder.value
    listLoading.value = true
    listErrors.value = []
    listInFlight = (async () => {
      const results = await Promise.all(
        accounts.value.map(async account => ({
          account,
          result: await fetchMailList(account, requested, MAIL_LIST_LIMIT),
        })),
      )
      if (requested !== folder.value)
        return
      const merged: MailListItem[] = []
      const errors: string[] = []
      let syncedInbox = false
      for (const { account, result } of results) {
        if (result.ok && result.data) {
          for (const summary of result.data) {
            merged.push({
              ...summary,
              account: account.address,
              folder: requested,
              key: mailKey(requested, account.address, summary.uid),
            })
          }
          // 收件箱这一批同时就是角标的账本（取数失败的账户保留上一轮的值）
          if (requested === 'inbox') {
            syncedInbox = true
            setAccountUnread(
              account.address,
              result.data
                .filter(summary => !summary.seen)
                .map(summary => ({ uid: summary.uid, subject: summary.subject, from: summary.from })),
            )
          }
        }
        else {
          errors.push(`「${account.address}」${result.error ?? `拉取${folderLabel.value}失败`}`)
        }
      }
      merged.sort((a, b) => mailTime(b.date) - mailTime(a.date))
      all.value = merged
      listErrors.value = errors
      if (syncedInbox)
        touchUnread()
    })().finally(() => {
      listInFlight = null
      listLoading.value = false
    })
    return listInFlight
  }

  // ---------- 读信 ----------

  const active = ref<MailMessage | null>(null)
  /** 左侧高亮跟着它走：点击那一刻就切，不等右侧正文下载回来（active 才是内容） */
  const activeKey = ref<string | null>(null)
  const bodyLoading = ref(false)
  const bodyError = ref('')
  /** 正文按 (文件夹, 账户, uid) 缓存：一封信拉一次，翻回来不再下载（内含整份报文，页面上限几十封没问题） */
  const bodies = new Map<string, MailMessage>()

  /** 正文下载期间又点的那封：等当前这封完事接着开（只记最后一封，连点时中间的都是路过） */
  let queuedItem: MailListItem | null = null

  async function openMail(item: MailListItem): Promise<void> {
    activeKey.value = item.key
    const cached = bodies.get(item.key)
    if (cached) {
      active.value = cached
      return
    }
    if (bodyLoading.value) {
      queuedItem = item
      return
    }
    await loadBody(item)
    // 排队的那封接上去，但只在用户的最新点击仍是它时 —— 期间点了别的（缓存件就地打开）
    // 就把它丢掉，别把内容刷回旧目标
    const next = queuedItem
    queuedItem = null
    if (next && next.key !== item.key && activeKey.value === next.key)
      await openMail(next)
  }

  async function loadBody(item: MailListItem): Promise<void> {
    const account = accountOf(item.account)
    if (!account)
      return
    bodyLoading.value = true
    bodyError.value = ''
    // 已读标记只对收件箱发：发件箱里的信本来就是读过的，别白写一趟服务器
    const raw = await fetchMailBody(account, item.folder, item.uid, item.folder === 'inbox')
    if (!raw.ok || !raw.data) {
      bodyLoading.value = false
      bodyError.value = raw.error ?? '读取邮件失败'
      return
    }
    // 收件箱那边 Rust 已经顺手标了 \Seen：角标从这一刻起就该掉（解析失败也一样）
    if (item.folder === 'inbox')
      forgetUnread(item.account, item.uid)
    try {
      const parsed = await parseMessage(raw.data)
      const fromAddress = parsed.from?.address || senderAddress(item.from)
      const message: MailMessage = {
        account: item.account,
        folder: item.folder,
        key: item.key,
        uid: item.uid,
        subject: parsed.subject?.trim() || '(无主题)',
        fromText: parsed.from?.name || fromAddress || '(未知发件人)',
        fromAddress,
        toText: displayRecipients(item.to),
        toAddress: recipientAddress(item.to),
        dateText: displayDate(item.date),
        parsed,
        text: parsed.text,
        attachments: parsed.attachments,
      }
      bodies.set(item.key, message)
      // 下载期间用户又点了别的：这封只进缓存不换内容，高亮与内容保持同一封
      if (activeKey.value === item.key)
        active.value = message
      // 打开即已读（收件箱那边 Rust 顺手标了 \Seen），列表上的点就地跟上
      if (item.folder === 'inbox') {
        const summary = all.value.find(entry => entry.key === item.key)
        if (summary && !summary.seen)
          summary.seen = true
      }
    }
    catch (error) {
      bodyError.value = error instanceof Error
        ? error.message
        : '邮件解析失败'
    }
    bodyLoading.value = false
  }

  function closeMail(): void {
    active.value = null
    activeKey.value = null
  }

  /** 标记 / 取消已读。列表先就地改，服务器那边失败了再说（返回 Result 给调用方提示）。 */
  async function markSeen(
    target: { folder: MailFolder, account: string, uid: number },
    seen: boolean,
  ): Promise<Result<null>> {
    const config = accountOf(target.account)
    if (!config)
      return fail(`「${target.account}」的账户配置不在了`)
    const result = await setMailSeen(config, target.folder, target.uid, seen)
    if (result.ok) {
      const item = all.value.find(entry => entry.key === mailKey(target.folder, target.account, target.uid))
      if (item) {
        item.seen = seen
        // 角标账本跟着走：标已读就摘掉，标回未读就补回来（只有收件箱参与）
        if (target.folder === 'inbox') {
          if (seen)
            forgetUnread(target.account, target.uid)
          else
            restoreUnread(item)
        }
      }
    }
    return result
  }

  /** 正在删除的邮件（确认之后到服务器 EXPUNGE 回来之前）：行上画转圈、按住不让点 */
  const deletingKeys = ref<string[]>([])

  /**
   * 删一批（右键的「删除邮件」传一封，清单上方勾选条的「删除」传勾选的那几封）：
   * 按 (文件夹, 账户) 分组 —— 一个账户一条连接，把它的整批标 \Deleted 再 EXPUNGE
   * （找不回来，确认在视图层做过；uid 只在单个文件夹里唯一，分组得带上文件夹）。
   * 全程这些行处于「删除中」（变淡 + 转圈），删成的账户本地
   * 立刻跟上：清单摘掉、正文缓存扔掉、正在读的就地关掉 —— 不等下次刷新；
   * 某个账户失败只记它的一句话，其余账户照删。
   */
  async function deleteMails(items: ReadonlyArray<{ folder: MailFolder, account: string, uid: number }>): Promise<Result<null>> {
    const keyOf = (item: { folder: MailFolder, account: string, uid: number }): string =>
      mailKey(item.folder, item.account, item.uid)
    const pending = items.filter(item => !deletingKeys.value.includes(keyOf(item)))
    if (pending.length === 0)
      return ok(null)
    const keys = pending.map(keyOf)
    deletingKeys.value = [
      ...deletingKeys.value,
      ...keys,
    ]

    const groups = new Map<string, { folder: MailFolder, account: string, uids: number[] }>()
    for (const item of pending) {
      const groupKey = `${item.folder}/${item.account}`
      const group = groups.get(groupKey) ?? { folder: item.folder, account: item.account, uids: [] }
      group.uids.push(item.uid)
      groups.set(groupKey, group)
    }
    const failures: string[] = []
    const done = new Set<string>()
    await Promise.all(
      [
        ...groups.values(),
      ].map(async (group) => {
        const config = accountOf(group.account)
        if (!config) {
          failures.push(`「${group.account}」的账户配置不在了，删不了`)
          return
        }
        const result = await deleteMailsOnServer(config, group.folder, group.uids)
        if (result.ok) {
          for (const uid of group.uids) done.add(mailKey(group.folder, group.account, uid))
        }
        else {
          failures.push(`「${group.account}」${result.error ?? '删除失败'}`)
        }
      }),
    )
    deletingKeys.value = deletingKeys.value.filter(key => !keys.includes(key))
    if (done.size) {
      // 删掉的信连同角标账本一起摘（删成的那几封，读没读过都摘掉）
      for (const item of pending) {
        if (item.folder === 'inbox' && done.has(keyOf(item)))
          forgetUnread(item.account, item.uid)
      }
      all.value = all.value.filter(entry => !done.has(entry.key))
      for (const key of done) bodies.delete(key)
      if (active.value && done.has(active.value.key)) {
        active.value = null
        activeKey.value = null
      }
    }
    return failures.length
      ? fail(failures.join('；'))
      : ok(null)
  }

  /**
   * 右击「标记为广告」：发件人地址进黑名单（设置的 mailBulkSenders）——
   * 这个发件人**过去与将来**的信都算广告，清单立刻重筛（标记的这封马上消失、
   * 计入底部那行略过数）。落盘失败飘一条错误，黑名单以设置回推的为准。
   */
  async function markBulk(account: string, uid: number): Promise<void> {
    const item = all.value.find(entry => entry.account === account && entry.uid === uid)
    if (!item)
      return
    const address = senderAddress(item.from).toLowerCase()
    if (!address || bulkSenders.value.includes(address))
      return
    const updated = await settings.updateSettings({
      mailBulkSenders: [...bulkSenders.value, address],
    })
    if (!updated)
      notifyError('标记失败')
  }

  /** 右击「取消广告标记」（对着黑名单里的发件人）：从黑名单里摘掉，信回到清单。 */
  async function unbulk(account: string, uid: number): Promise<void> {
    const item = all.value.find(entry => entry.account === account && entry.uid === uid)
    if (!item)
      return
    const address = senderAddress(item.from).toLowerCase()
    const next = bulkSenders.value.filter(entry => entry !== address)
    if (next.length === bulkSenders.value.length)
      return
    const updated = await settings.updateSettings({ mailBulkSenders: next })
    if (!updated)
      notifyError('取消标记失败')
  }

  // ---------- 通讯录 ----------

  /**
   * 通讯录的完整记录（含删除墓碑）：同步与写入都基于它，墓碑要留着才能同步到别的机器。
   * 直接读设置（settings.settings 是响应式对象，computed 会跟着刷新）。
   */
  const contactRecords = computed<MailContact[]>(() => settings.settings.mailContacts)

  /**
   * 展示用的联系人名单：滤掉墓碑。写信下拉与右键「存为联系人」共用这一份。
   */
  const contacts = computed<MailContact[]>(() => projectContacts(contactRecords.value))

  /** 这个地址在不在通讯录里（右键菜单据此在「存为联系人 / 移出联系人」之间切） */
  function isContact(address: string): boolean {
    return Boolean(contactOf(contacts.value, address))
  }

  /**
   * 清单行上的「对方」：收件箱看发件人、发件箱看收件人（与阅读栏第一行、回复同一口径）。
   * 名字取信里的展示名；信里没写名字（展示出来就是个地址）就只存地址，别把地址抄成名字。
   */
  function partyOf(item: MailListItem): MailContact {
    const raw = item.folder === 'sent'
      ? item.to
      : item.from
    const address = (item.folder === 'sent'
      ? recipientAddress(raw)
      : senderAddress(raw)).toLowerCase()
    const shown = (item.folder === 'sent'
      ? recipientDisplay(raw)
      : displaySender(raw)).trim()
    return {
      name: shown.toLowerCase() === address
        ? ''
        : shown,
      address,
    }
  }

  /**
   * 存一个联系人：通讯录以地址为身份 —— 这个地址已有就改名字（新时间戳盖过旧记录），
   * 没有才追一条。落盘走设置（这里没有秘密，不进凭据管理器），失败把原因交回调用方。
   * 写成功后再触发一轮同步（带 updatedAt / by，别的机器按后写胜出合入）。
   */
  async function saveContact(draft: MailContact): Promise<Result<null>> {
    const clean = sanitizeMailContact(draft)
    if (!clean.address)
      return fail('先填一个像样的邮箱地址')
    const contact = await stampContact(clean)
    const next = contactRecords.value.some(entry => entry.address === contact.address)
      ? contactRecords.value.map(entry => (entry.address === contact.address
          ? contact
          : entry))
      : [...contactRecords.value, contact]
    const updated = await settings.updateSettings({ mailContacts: next })
    if (!updated)
      return fail('保存联系人失败')
    void syncContacts()
    return ok(null)
  }

  /**
   * 从通讯录里摘掉一个地址：写删除墓碑而不是直接摘掉数组项 —— 墓碑要同步到别的机器，
   * 否则那条旧记录下一轮又会被拉回来。本来就不在通讯录里算成（结果一样）。
   */
  async function removeContact(address: string): Promise<Result<null>> {
    const wanted = address.trim().toLowerCase()
    const existing = contactRecords.value.find(entry => entry.address === wanted && !entry.deleted)
    if (!existing)
      return ok(null)
    const tombstone = await stampContact(existing, true)
    const next = contactRecords.value.some(entry => entry.address === wanted)
      ? contactRecords.value.map(entry => (entry.address === wanted
          ? tombstone
          : entry))
      : [...contactRecords.value, tombstone]
    const updated = await settings.updateSettings({ mailContacts: next })
    if (!updated)
      return fail('移出联系人失败')
    void syncContacts()
    return ok(null)
  }

  // ---------- 通讯录同步 ----------

  /** 同步状态行：失败才在联系人签显示一行字，成功静默（不弹 toast） */
  const contactSyncFailed = ref(false)
  /** 同一时刻只跑一轮；跑着时又改了，等这轮收场补一趟 */
  let contactSyncInFlight: Promise<void> | null = null
  let contactSyncQueued = false

  async function runContactSync(): Promise<void> {
    const result = await window.workbench.syncMailContacts()
    contactSyncFailed.value = !result.ok
  }

  /** 跑一轮同步；重复调用共享同一个在途 Promise */
  async function syncContacts(): Promise<void> {
    if (contactSyncInFlight) {
      contactSyncQueued = true
      return
    }
    contactSyncInFlight = (async () => {
      try {
        await runContactSync()
      }
      finally {
        contactSyncInFlight = null
      }
      if (contactSyncQueued) {
        contactSyncQueued = false
        await syncContacts()
      }
    })()
    await contactSyncInFlight
  }

  /**
   * 右键「存为联系人 / 移出联系人」：把这一行的对方加进通讯录，已经在里面就摘掉。
   * 与「标记为广告」同一条路 —— 列表机制不动，落盘失败飘一条错误。
   */
  async function toggleContact(account: string, uid: number): Promise<void> {
    const item = all.value.find(entry => entry.account === account && entry.uid === uid)
    if (!item)
      return
    const party = partyOf(item)
    if (!party.address)
      return
    const result = isContact(party.address)
      ? await removeContact(party.address)
      : await saveContact(party)
    if (!result.ok)
      notifyError(result.error ?? '联系人没存上')
  }

  // ---------- 发信 ----------

  const sending = ref(false)

  async function send(input: {
    /** 用哪个账户发（写信时用户挑，回信默认收信的那个） */
    from: string
    to: string[]
    subject: string
    text: string
    /** HTML 版正文（可选）：给了就按 multipart/alternative 发，纯文本那份作兜底 */
    html?: string
    attachments?: MailAttachmentInput[]
  }): Promise<Result<null>> {
    const account = accountOf(input.from)
    if (!account)
      return fail('先在「账户」里把发件邮箱配好')
    if (sending.value)
      return fail('上一封还在发，等它跑完')
    sending.value = true
    try {
      const mime = buildMime({
        from: account.address,
        to: input.to,
        subject: input.subject,
        text: input.text,
        html: input.html,
        attachments: input.attachments,
      })
      const result = await sendMail(account, input.to, mime)
      // 发件箱正开着就顺手重拉一次 —— 服务器自己会把刚发的这封存进已发送
      // （应用不补 APPEND，补了会出两封，见 docs/modules/mail.md）。
      // 收件箱那边不打断：切到已发送时 setFolder 本来就会重拉。
      if (result.ok && isSent.value)
        void refreshList()
      return result
    }
    catch (error) {
      return fail(error instanceof Error
        ? error.message
        : '报文构建失败')
    }
    finally {
      sending.value = false
    }
  }

  // ---------- 附件 ----------

  async function downloadAttachment(path: string, base64: string): Promise<Result<null>> {
    return saveMailAttachment(path, base64)
  }

  /** 账户换过 / 授权码重填过之后，缓存的正文还在没问题（报文不变），但列表该重拉 */
  function invalidate(): void {
    bodies.clear()
    active.value = null
    activeKey.value = null
    void refreshList()
  }

  // ---------- 后台新邮件监视（系统通知） ----------

  /** 启动只做一次：登记 + 通知点击订阅都挂在这条上 */
  let watchStarted = false

  /**
   * 起后台监视（App.vue 挂载时调）：把配好的账户、广告黑名单与检查周期整份交给
   * Rust 的监视线程，之后任何一项变了就重登；系统通知被点时换到邮箱页、重拉清单、
   * 把通知里那封打开（唤出窗口是 Rust 做的，这里只管页面内的事）。
   */
  function startWatch(): void {
    if (watchStarted)
      return
    watchStarted = true

    // 用内容签名而不是引用比对：设置里任何一项改动都会换掉 settings 对象，
    // 按引用比会每次都重新登记一遍
    let signature = ''
    watch(
      () =>
        JSON.stringify({
          accounts: accounts.value,
          bulk: bulkSenders.value,
          poll: settings.settings.mailPollMinutes,
        }),
      (next) => {
        if (next === signature)
          return
        signature = next
        void registerMailWatch(accounts.value, bulkSenders.value, settings.settings.mailPollMinutes)
      },
      { immediate: true },
    )

    // 浏览器预览下没有后端，订阅退化成空操作（与 settings.ts 的 setAppName 同一防御）
    window.workbench?.onMailNotifyClick(({ account, uid }) => {
      const nav = useNavStore()
      void nav.setActiveView('mail').then(async () => {
        // 通知说的永远是收件箱里的事：用户正看着发件箱也先切回收件箱（切了会自己重拉）
        setFolder('inbox')
        await refreshList()
        const item = all.value.find(entry => entry.key === mailKey('inbox', account, uid))
        if (item)
          void openMail(item)
      })
    })

    // 后台监视每轮推来的收件箱未读快照（导航栏角标）：比本地改动更早开始取数的整批丢掉
    window.workbench?.onMailUnread(({ checkedAt, accounts: snapshots }) => {
      if (checkedAt * 1000 < unreadLocalAt)
        return
      const next = { ...unreadMails.value }
      for (const snapshot of snapshots) {
        next[snapshot.address] = snapshot.mails.map(mail => ({
          uid: mail.uid,
          subject: mail.subject,
          from: mail.from,
        }))
      }
      unreadMails.value = next
    })
  }

  /** 发件人展示名：列表与阅读栏共用同一套解码（@workbench/mail 的 displaySender） */
  function senderText(raw: string): string {
    return displaySender(raw)
  }

  return {
    accounts,
    configured,
    folder,
    folderLabel,
    tab,
    setTab,
    setFolder,
    list,
    bulkList,
    bulkSenders,
    bulkCount,
    unread,
    showBulk,
    deletingKeys,
    listLoading,
    listErrors,
    active,
    activeKey,
    bodyLoading,
    bodyError,
    sending,
    refreshList,
    openMail,
    closeMail,
    markSeen,
    deleteMails,
    markBulk,
    unbulk,
    contacts,
    contactSyncFailed,
    syncContacts,
    isContact,
    saveContact,
    removeContact,
    toggleContact,
    send,
    downloadAttachment,
    invalidate,
    startWatch,
    senderText,
  }
})
