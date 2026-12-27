# reader-core

JC3248W535C（ESP32-S3、3.5" 320×480）自制番茄小说阅读器的纯逻辑核心 crate。
只做本地逻辑：中文排版分页、TXT 章节识别、书签打包、阅读状态机、
数字输入法（目录快速跳章）、缺字回退、TXT 解码接口（BOM/UTF-8 容错/GBK trait）、
锁屏 PIN（冷却锁定）、应用注册表与导航状态机、设置打包、
英文全键盘输入法（Wi-Fi 密码/同步服务器地址）、Wi-Fi 连接流程状态机。
不碰硬件、不做网络（网络同步走自托管 `fanqie-api-collection`，不在本 crate）。
方案依据：`~/workspace/your_files/jc3248w535c-reader-route-a-v2.md` 第 5.2 / 5.3 / 5.4 节。

- `#![no_std]` + `alloc`，核心逻辑**零依赖**（无 regex、无 unicode-width，手写匹配）。
- `std` feature 默认开，仅方便 host 测试；关掉（`default-features = false`）核心逻辑不变。
- host 可测：`cargo test`（沙箱里 cargo 在 `~/.cargo/bin`，不在默认 PATH）。

## 模块

| 模块 | 内容 |
| --- | --- |
| `layout` | 中文排版分页：全/半角宽度、标点避头尾、段首缩进、空行 |
| `book` | TXT 解析与章节识别（手写匹配），输出章节表 |
| `bookmark` | 书签 `u64` 打包/解包（NVS 单 key 原子写） |
| `state` | 阅读状态机，只产出 `Action` 枚举，不碰硬件 |
| `num_input` | 简易数字输入法（only number）状态机 + 3×4 键盘布局几何 |
| `glyph` | 缺字回退：字集外字符替换 `□`/跳过，并计数 |
| `encoding` | TXT 解码：BOM、UTF-8 非法序列容错清洗、GBK 转码 trait 接口 |
| `pin` | 锁屏四位 PIN：输满自动校验、只存 hash、输错递增冷却锁定、设置/修改/清除流程 |
| `nav` | 应用注册表 + 主屏 2×2 网格几何 + Lock→Home→应用 导航状态机 |
| `settings` | 设置打包 u64（PIN 开关/深睡唤醒目标/背光档/字号档/Wi-Fi 扫描时长，预留位） |
| `keyboard` | 英文全键盘：Shift 单次/Caps 锁定、数字排常驻、常用/更多符号页、密码掩码切换 + 共用几何 |
| `wifi` | Wi-Fi 流程：手动扫描（上限可设）/扫完关射频/选 SSID/输密码/连接状态 + 凭据编解码 |

## layout：排版分页

版式参数 `LayoutConfig`（可配），默认对应方案书 5.2 的实际排版：

| 参数 | 默认 | 推导 |
| --- | --- | --- |
| `font_px` | 16 | 16px 点阵字 |
| `margin_x_px` | 16 | 左右边距各 16px |
| `chars_per_line` | 18 | (320 − 2×16) / 16 = 18（边距 8px 时为 19，`from_screen` 可算） |
| `margin_y_px` | 20 | 上下边距各 20px |
| `line_height_px` | 20 | 16px 字 + 4px 行距 |
| `lines_per_page` | 22 | (480 − 2×20) / 20 = 22（方案书范围 20~23 行） |
| `indent_chars` | 2 | 段首缩进两字（全角空格） |

宽度模型：以半角为单位，全角（CJK/全角标点）= 2，ASCII/半角假名 = 1；
一行容量 = `2 × chars_per_line`。贪心逐字断行（拉丁串不做词级换行，保证偏移精确）。

标点避头尾（kinsoku）：

- **行首禁则** `，。、；：？！）】」』〉》…—·％` 及 ASCII `,.;:?!%)]}` 等：
  策略为**悬挂**——标点挤进当前行尾、允许超出名义行宽一字（渲染进边距），
  连续禁则（如 `。」`）全部悬挂。
- **行尾禁则** `（【「『〈《` 及 ASCII `([{`：
  策略为**下推**——行尾的开括号移到下一行行首。

段落以 `\n` 分隔（容忍 `\r\n`）；源文本段首/段尾空白先剥掉再加缩进，不会双重缩进；
空段落产出一行空白行。输出 `Page { index, lines, char_offset }`，
`Line { text, char_offset, byte_offset, indent, blank }`——
`char_offset` 是该行首字在原文中的字符偏移，供书签定位；
`find_page(pages, char_offset)` 可在重新分页后找回书签所在页。
空文本返回一页零行。

## book：TXT 章节识别

输入 `&str`（UTF-8）。字节→文本走 `encoding` 模块（见下）：**GBK/GB18030
转码表放调用方**（固件导入路径或同步服务），本 crate 只定义 trait 接口，
所有偏移都对应传入的字符串本身。

逐行手写匹配（行首尾空白/全角空格先 trim），识别：

- `第X章/节/回/卷/集/部/篇`：X 为阿拉伯数字、全角数字或中文数字（`第一百二十三章`），
  后可跟标题（`第一章 初入江湖`、`第3章：风起`）；
- `卷X`、`上卷/中卷/下卷`；
- `Chapter N` / `CHAPTER N`（阿拉伯或罗马数字）；
- 特殊标题：`序章 楔子 序言 前言 引子 终章 尾声 后记 番外 番外篇 完本感言`
  （整行、或后跟分隔符/标题；`番外一`、`番外1` 亦可）。

防误判：行长 > 60 字、含句末标点 `。；！？`、或 `第一章的/是/里/中…` 的正文句不算标题。
输出 `Book { chapters: Vec<Chapter { title, char_offset, byte_offset }>, total_chars, total_bytes }`；
首章之前的非空内容归为「卷首」章；无章节时整本一章「全文」兜底。
`chapter_at(char_offset)` / `chapter_index_at` 按偏移查章。

## bookmark：u64 打包

方案书 5.4：书签打包成**单个 u64 写一个 NVS key**，单 key 更新原子、
断电至多丢正在写的那条，不需要双槽+CRC；每翻页写一次并 commit，写在刷帧之后。

位布局（版本 1）：

```text
 63        60 59                         32 31                          0
┌────────────┬─────────────────────────────┬─────────────────────────────┐
│ version(4) │        book_id (28)         │       char_offset (32)      │
└────────────┴─────────────────────────────┴─────────────────────────────┘
```

- `version`（63..=60）：当前为 1。版本 0 永不产生，故原始值 `0` 明确表示
  「无书签」（NVS 无此 key / 首次开机），`unpack(0)` 返回 `None`，
  固件回退书首（5.4 兜底）。
- `book_id`（59..=32）：28 位，`0 ..= 268_435_455`。任务书原定 book_id 为 u32，
  但 u32+u32 再加版本位塞不进 u64，故版本位从 book_id 高位切出；
  2^28 本书远超 TF 卡书库规模。超限时 `try_pack` 返回 `None`，**绝不截断**。
  将来若需完整 u32，升版本号重新解释位段即可，旧值靠版本半字节可辨。
- `char_offset`（31..=0）：完整 u32 字符偏移（字符数非字节数，
  与 `Line::char_offset` 一致，重新分页后仍可定位）。

`unpack` 对未知版本一律返回 `None`，不跳垃圾偏移。

## state：阅读状态机

纯逻辑：固件喂 `Event`、按序执行返回的 `Action`（`RefreshPage`、`WriteBookmark`、
`EnterLightSleep`、`CancelLightSleep`、`EnterDeepSleep`、`BacklightOff/On`、
`ShowMenu`、`ReinitializeDisplay`）。页码、渲染、NVS、睡眠系统调用都在固件层。

状态：`Reading` / `Menu` / `LightSleepPending` / `LightSleep` / `DeepSleep`。

超时参数 `StateConfig`（可配），默认对应方案书 5.3 分支 A：

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `light_sleep_after_ms` | 12_000 | 阅读静止 10~15s 进 light sleep（屏保持 GRAM、背光 PWM 保持） |
| `deep_sleep_after_ms` | 30_000 | 空闲 30s+ 关背光、存书签、进 deep sleep（自最后活动起算） |
| `light_sleep_enabled` | `true` | 分支 B（触摸 INT 不可用、轮询）设 `false` |
| `poll_interval_ms` | 200 | 分支 B 触摸轮询间隔（仅供固件循环参考） |

要点：

- 翻页动作序 `[RefreshPage, WriteBookmark]`——先刷帧后写 NVS（5.4：偶发页回收
  擦除停顿不挡翻页）。
- `IdleTick { idle_ms }` 由固件带「距最后活动毫秒数」周期喂入；一跳跨过两个
  阈值直接进 deep sleep。`Menu` 免 light sleep（用户在浏览），但受 deep 约束。
- `LightSleepPending` 是「已发 `EnterLightSleep`、等固件 `SleepEntered` 确认」
  的过渡态；此间触摸取消睡眠回 `Reading`（覆盖手指恰在超时瞬间落下的竞态），
  该次点按只唤醒、不翻页。
- light sleep 中触摸翻页事件（`PageNext/Prev`）唤醒并翻页（5.3 分支 A 第 3 条，
  页码由调用方先推进）；普通 `Wake/Touch` 只唤醒重绘。
- deep sleep 唤醒动作序 `[ReinitializeDisplay, RefreshPage, BacklightOn]`
  （5.3 分支 A 第 5 条：重初始化 LCD、重绘首帧、背光最后开；唤醒点按不翻页）。

## num_input：简易数字输入法（目录快速跳章）

纯逻辑状态机，sim/固件负责绘制与执行跳转：喂 `Key`（`Digit(0..=9)` /
`Backspace` / `Cancel` / `Confirm`），拿 `NumInputOutcome`
（`Editing` / `Ignored` / `JumpToChapter(n)` / `Cancelled` / `Invalid(reason)`）。

- `JumpToChapter(n)` 是**1 起**的章节号（用户输入的数字），调用方减 1 转
  `Book::chapters` 下标。
- 位数上限可配 `max_digits`，默认 5（钳制到 1..=9，值必装得进 `u32`）；
  超限按键 `Ignored`，不截断。
- 前导零即时归一：`0` 后按 `5` 变 `5`，孤 `0` 再按 `0` 忽略；
  空输入确认 `Invalid(Empty)`、确认 `0` 为 `Invalid(Zero)`，两者都留在
  编辑态、保留缓冲可退格修正。
- 范围校验 `1..=total_chapters`；超范围策略可配 `OutOfRangePolicy`：
  默认 `Reject`（`Invalid(OutOfRange{value,total})` 留编辑态），可选
  `Clamp`（钳到首/末章直接跳）。总章数为 0 时任何确认都无效。
- 跳转/取消是终局动作，清缓冲，下次打开键盘从空开始；缓冲是定长数组，
  输入过程零分配。`text()` / `value()` / `digits()` 供绘制输入框。

键盘几何同放本模块供 sim/firmware 共用绘制：`KEYPAD_KEYS` 为 3×4 网格
（`1 2 3 / 4 5 6 / 7 8 9 / 取消 0 退格`），确认键是网格下方整行宽的横条。
`layout_keypad(area, gap_px)` 输出每键 `Rect`（余数像素分给首行/首列，
恰好填满区域、不重叠、不出界），`key_at(layout, x, y)` 做触摸命中
（键间间隙不命中）。控件画大（Maicy 要求）：键高至少 `MIN_KEY_HEIGHT_PX`
= 44px、确认条 `CONFIRM_HEIGHT_PX` = 40px、目录列表行高
`LIST_ROW_HEIGHT_PX` = 40px；前提是区域够高，`keypad_min_height(gap)`
= `4×44 + 40 + 4×gap`。320×480 上跳章键盘区 204×240px（键 64×44）、间隙 6px
时键高 68px。区域太矮时键等比缩小但不出界，调用方应预留最小高度。

## glyph：缺字回退

固件点阵字库字集固定，正文必有集外字（生僻名、emoji、繁体）。
`GlyphSet` 是可用字集：`from_ranges(&[(char, char)])` 区间表或
`from_chars(...)` 字符集合，内部排序合并成区间、二分查找。
`apply_missing_glyph_fallback(text, &set, policy)` 预处理全文：

- 策略可配 `MissingGlyphPolicy`：默认 `Replace` 替换为 `□`（U+25A1，
  保持字符数、偏移不变），或 `Skip` 直接跳过。
- `□` 本身不在字集时兜底链：`□` → `?` → 跳过，绝不产出字库画不出的字；
  正文里原有的 `□` 若不在字集同样计数并替换。
- `\n \r \t` 与 ASCII 空格是排版而非字形，永远透传不计数（丢 `\n` 会并段）。
- 返回 `FallbackResult { text, missing_count, missing_chars }`：
  缺字总次数 + 排序去重的缺字种类表（`missing_kinds()`），供导入日志/UI 提示。
- 在 `parse_book` / `paginate` **之前**跑，结果文本即为规范文本，
  书签偏移与之对齐。

## encoding：TXT 解码与 GBK 接口

- `detect_bom` / `strip_utf8_bom` / `strip_bom_char`：UTF-8 BOM 剥离，
  UTF-16 BOM 识别后明确报错（不乱码解码）。
- `clean_utf8(bytes)`：UTF-8 容错清洗，永不失败——剥 BOM、合法文本原样、
  非法字节序列默认跳过（`InvalidUtf8Policy::Replace` 可换 U+FFFD），
  报告 `invalid_bytes` / `invalid_sequences`（EOF 处截断的多字节字算一段）。
- **GBK 全表不进核心**：约 2.1 万字映射表塞进零依赖 `no_std` 核心会撑大
  固件、且只在导入时用一次。核心只定义接口 `GbkDecoder` trait
  （闭包也可直接当实现），真实转码放调用方：sim/同步服务用
  `encoding_rs` 之类，固件导入路径同理或导入前在电脑端转好。
  没带 GBK 表的构建传 `NoGbkDecoder`。
- `decode_txt(bytes, &decoder, hint)` 统一路由，sim/固件行为一致：
  `Auto`（默认）= BOM 优先、合法 UTF-8 走 UTF-8、非法才交 GBK 解码器，
  解码器 `Unsupported` 时降级为清洗后 UTF-8（坏书好过没书），解码器
  明确拒绝则透传错误；`Utf8` 强制清洗永不失败；`Gbk` 强制走解码器、
  错误透传。返回 `DecodedTxt { text, encoding, bom_stripped, invalid_bytes }`
  直接喂 `parse_book`。

## pin：锁屏 PIN 与冷却锁定

**默认无密码**：出厂不设 PIN，锁屏跳过、开机直达主屏（`PinGate::disabled` /
`Nav::boot(false, …)`）；用户在设置里设了 PIN 后才启用。防御性设计：无 PIN 时
即使固件误显锁屏，任意按键也直接 `Unlock`，绝不把人锁在不存在的密码外。

- 四位定长、**输满第 4 位自动校验、无确认键**（设计选择）；复用 `num_input`
  的 `Key` 枚举与 3×4 键盘几何，固件不画确认条、`Key::Confirm` 在此忽略。
  前导零有意义（`0123` 是合法 PIN 且不同于 `1230`）；缓冲不以文本暴露，
  只给 `entered()` 点数画 `●●○○`。退格/取消清缓冲。
- **只存 hash 不存明文、不做真加密**（Maicy：「一个 mp4 谁破解」）：FNV-1a/64
  （域分隔串 + 数字）+ splitmix 风格雪崩收尾，截 60 位塞进版本化 u64
  （`version(4) | hash(60)`，原始值 0 = 未设 PIN）。明确非密码学安全：
  四位 PIN 只有 10000 种，离线爆破防不住，只防随手翻与 NVS 明文。
- 输错产出 `ShakeAndClear { failures, cooldown_ms }`（固件抖动圆点、缓冲已清）
  并计数；输对产出 `Unlock` 并清零计数与锁定。模仿 iPhone 的递增冷却：
  **错 3 次锁 1min、第 4 次 5min、第 5 次起 10min 封顶**（最长不超过 10min）。
  冷却期间键盘禁用，任意键产出 `LockedOut { remaining_ms }` 供 UI 倒计时，
  缓冲与计数不动；冷却到期后计数保留，下一次输错继续升档而非从头。
- 时钟注入：每次按键传单调 `now_ms`，core 不读时钟。设备无可靠 RTC，
  固件用累计通电时间/上电后计时——**断电与深睡期间冷却不流逝**，只按通电
  时长扣减。错误计数与冷却剩余打包成一个 u64（`LockoutState`：
  `version(4) | failures(8) | reserved(20) | remaining_ms(32)`，0 = 干净状态，
  remaining 解包时钳到 10min 上限防损坏值长锁），存 NVS 由 firmware 做，
  **重启不能绕过**：存的是剩余时长而非截止时刻，重启后 `PinGate::restore`
  在新时钟域重新锚定。若固件只在输错瞬间落盘，重启会把该档冷却从头计
  （不绕过、单次开机至多 10min）；锁定期间周期落盘（如 UI 1s tick、进深睡前）
  则可断点续计。前两次失败计数同样落盘，否则「错两次就断电」能绕开阶梯。
- 设置页流程 `PinSetup` 骨架：首次设置（新 PIN 两次）、修改（旧→新两次）、
  清除（验旧→`Cleared`）；两次不一致 `Mismatch` 回到输新 PIN，旧 PIN 输错
  `WrongOldPin { attempts }`（设置内不冷却，人已在锁屏内），取消随时放弃。
  首次新 PIN 只暂存 RAM、流程结束即覆写，离开 core 的只有 hash 凭据。
  任意四位都可设（含 `0000`/`1234`），弱口令提示是 UI 的事、core 不拦。

## nav：应用注册表与导航状态机

主屏应用方格网格，注册表 `APPS`（行优先）：第一格「电子书」（唯一真应用），
其余三格占位预留——`2048`、`小游戏`、`小工具`（`placeholder = true`，点进
「敬请期待」占位页；名称是槽位暂名，应用落地时改名并翻 `placeholder`）。
`AppEntry { id, name, icon, placeholder }`，`AppId` 数值是注册表契约
（只追加不重排），`IconId` 只是占位标识、图由固件/sim 画。

网格几何 `layout_app_grid(area, gap)`（2 列，余数像素分给首行/首列、恰好
填满不重叠不出界，同键盘几何约定）+ `app_at` 命中（间隙不命中）。
默认 `home_grid_area()` 为 (14, 96) 起 292×292，在 320×480 上留标题带（y<96）与底部提示带（网格底 388），
边距 14px、间隙 12px 时每格 **140×140**（14+140+12+140+14=320），高于下限 `MIN_APP_CELL_PX = 96`。

导航状态机 `Nav`：`Lock → Home → Ebook(Shelf/Reading/Toc/Settings) /
Placeholder(app)`，`handle(NavEvent) -> NavOutcome { screen, changed }`，
非法转移忽略不 panic。返回逐级：目录→阅读、设置→打开它的页面
（书架或阅读，机器记 `settings_return`）、阅读→书架、书架→主屏、
占位页→主屏、主屏→锁屏仅当 `home_back_locks` 开且设了 PIN（默认关，
防误锁）；显式 `Lock` 事件无 PIN 时忽略。锁屏只认 `UnlockSucceeded`
（`PinGate` 说 `Unlock` 后固件才发）。设置中设/清 PIN 用
`set_pin_enabled` 同步，不必重建机器。手动锁定后解锁回主屏，
深睡唤醒回阅读页是另一条路径（见 settings）。

## settings：设置打包与深睡唤醒目标

`Settings` 打包单个 u64 写一个 NVS key，位布局（版本 1）：

```text
 63        60 59 58 57 56        53 52        49 48      41 40     0
┌────────────┬──┬──┬──┬────────────┬────────────┬──────────┬────────┐
│ version(4) │PIN│WK│HL│ 背光档 (4) │ 字号档 (4) │Wi-Fi扫描 │预留(41)│
│            │EN │  │  │            │            │时长 (8)  │        │
└────────────┴──┴──┴──┴────────────┴────────────┴──────────┴────────┘
```

- `PIN`（59）`pin_enabled`，默认 0 = 无密码。凭据本身是真相源：开机仅当
  此位为 1 **且** `PinCredential::unpack` 成功才进锁屏；凭据缺失/损坏则
  按未设 PIN 处理并清此位，绝不永久锁死。
- `WK`（58）深睡唤醒目标 `WakeTarget`：0 = `Reader`（默认，唤醒直回阅读页，
  即使设了 PIN 也跳过——深睡是看书间隙的常态，每次输 PIN 太折磨；
  想要闲置后要密码就选 1）、1 = `LockScreen`（唤醒进锁屏，无 PIN 时落主屏）。
  与 `state.rs` 的分工：阅读状态机管何时睡/醒并发动作（重初始化、刷帧、
  背光），唤醒后显示哪一屏由 `Nav::wake_from_deep_sleep(target, book_open)`
  按此设置决定（`Reader` 但无书打开时落主屏）；锁屏期间固件不得把翻页
  事件喂给阅读状态机，解锁后才恢复。
- `HL`（57）`home_back_locks`，默认 0。
- 背光档 0..=4 → 5/15/35/65/100%（默认档 2 = 35%）；字号档 0..=3 →
  14/16/18/20px（默认档 1 = 16px，与 `LayoutConfig` 默认一致，换档后
  调用方按像素重算每行字数/每页行数）。
- Wi-Fi 扫描时长（48..=41）：单次扫描上限秒数，默认 30、钳制
  5..=120，设置页档位 10/15/30/45/60/90/120 步进
  （`next/prev_wifi_scan_timeout_secs`）。此段从原预留位切出，
  旧数据该段为 0 时解包回退默认 30 秒，不升版本号。
- 预留 41 位写 0、解包忽略（主题、睡眠超时档位等将来同版本扩展）；
  档位超限打包/解包都**钳制**不拒绝——设置是偏好，新固件多一档不能让
  旧固件把整包（含 PIN 开关）丢掉（与书签「绝不截断」不同，那里截断毁位置）。
  原始值 0 / 未知版本解包 `None`，固件回退 `Settings::default()`。


## keyboard：英文全键盘输入法

Wi-Fi 密码与同步服务器地址共用：`TextInput` 状态机（缓冲/页/Shift/
掩码）+ `layout_keyboard(area, page, shift)` 共用几何 +
`keyboard_key_at` 命中，sim/固件画同一套键。不做拼音/手写。

- 五排：数字排三页常驻（密码/IP 高频，不为数字切页）/ QWERTY /
  ASDF（9 键拉伸 32~33px）/ Shift+ZXCV+退格（Shift/退格占
  1.5 键位 44px）/ 符号·取消·空格·句点·确认（底行三页位置不变）。
- 键高 36px（半屏约束）；字母键宽 29px 是 320 宽排 10 列的
  取舍（边距各 6px、间隙 2px 死区防误触；减列分页找字母更慢、
  间隙 6px 键宽只剩 25px），docs/ui.md 有完整论证。
- Shift 点一次单次大写（只被字母消耗）、连点两次 Caps 锁定、
  再点取消；键面标签随 Shift 变大写；切符号页 Shift 复位。
- 符号两页：常用页 `!@#$%^&*()_+-=[]{};:,.<>?/'` 直接可点；
  更多页双引号/反斜杠/竖线/反引号/波浪号大键 + `192.168.`/`.com`/`://`/`http://`
  快捷串整串插入 + 地址高频符号。合起来覆盖全部 ASCII 标点。
- 密码模式圆点掩码 + 显示/隐藏切换（`ToggleReveal`），确认/取消
  后清缓冲与明文状态；最长 63 字符超限忽略不截断。服务器地址
  明文模式最长 128 字符（`TextInput::server_address`）。

## wifi：Wi-Fi 连接流程

`WifiFlow` 纯状态机，只产出 `WifiAction`（StartScan/StopScan/
RadioOff/Connect/SaveCredentials/Disconnect）给固件执行；
sim 用假数据驱动同一状态机渲染列表/键盘/连接状态屏。

- 扫描策略（省电）：不自动扫描，手动点「扫描」扫一次；单次上限
  默认 30 秒、设置可改（settings 持久化），`tick` 判定超时停扫
  关射频保留上次列表；扫描中可取消、迟到结果忽略；扫完立刻
  停射频，输密码期间射频关，确认连接才开。`radio_on()` 是
  射频开关单一真相源（仅扫描中/连接中/已连接为真）。
- 结果处理：同 SSID 去重留强信号、过滤隐藏网络、信号降序、
  上限 20 条；列表几何行高 40px、一屏 7 行（`wifi_row_rect` /
  `wifi_row_at` / `scroll_by`）。
- 选网络：开放直连；加密进键盘（已保存预填掩码），确认先校验
  格式（WPA 8~63 位、WEP 5/13 字符或 10/26 位十六进制），
  不合格留键盘报错不开射频。失败可重试/改密码（预填）/回列表；
  已连接回列表不断开、扫描需先断开。
- 凭据 `WifiCredentials`（SSID+明文密码+加密方式）编解码供
  NVS 存储：明文是刻意的（连接需原始口令做 WPA 握手，hash
  没法用），风险与缓解（NVS/Flash 加密待固件评估）见
  docs/ui.md；只在连接成功后产出 SaveCredentials，错密码不
  覆盖旧凭据。服务器地址校验 `validate_server_address`
  （去首尾空白、内部无空格、≤128 字符）。

## 测试

```sh
export PATH="$HOME/.cargo/bin:$PATH"   # 沙箱环境
cargo test                              # 单元测试
cargo build --no-default-features       # 验证 no_std 核心不依赖 std
```

覆盖：分页（长段落、悬挂/下推避头尾、缩进、空行、半角混排、CRLF、偏移重构；
补强：全角数字/字母宽度、半角标点与半角假名标点禁则、连续标点悬挂/下推、
纯标点段落、章节标题混排、多宽度下避头尾性质扫描与无丢字重构）、
章节识别（中文/阿拉伯/全角数字、卷、Chapter、特殊标题、防误判、无章节兜底）、
书签往返与边界、状态机主要转移（含分支 B 与自定义超时）、
数字输入法（跳章/边界/空与零/前导零/位数上限/退格取消/超范围拒绝与钳制/
零章书；键盘布局键高 44px、间隙、填满、命中、退化区域不崩）、
缺字回退（区间合并、替换/跳过计数与种类、`□` 缺失兜底链、空白透传）、
编码（BOM、UTF-8 非法字节跳过/替换计数、截断尾、GBK 假实现验证
Auto/强制路由与降级、UTF-16 BOM 拒绝）、
PIN（hash 区分/前导零、凭据与冷却状态打包往返、默认无 PIN 直达、
输满自动校验、冷却阶梯 1→5→10min 封顶、冷却中输入被拒且计数不动、
到期恢复、输对清零、持久化往返含重启不绕过与周期落盘断点续计、
设置/修改/清除/不一致/取消）、
导航（注册表顺序与占位、默认网格每格 140×140 ≥96 且不重叠不出界、
命中与间隙、退化区域安全、开机目的地、逐级返回、设置返回来源页、
主屏返回锁屏可选、唤醒目标四组合、非法转移忽略）、
设置（默认值、全标志×档位往返、位布局、预留位忽略、档位钳制、档位表单调、
Wi-Fi 扫描时长默认/往返/旧数据回退/钳制/步进）、
英文键盘（Shift 单次/锁定/不被数字消耗、符号全覆盖、切页复位、
快捷串整串插入、掩码/明文切换、超长忽略、空确认、几何键高/键宽/
命中/退化区域）、
Wi-Fi（不自动扫描、手动扫描/取消/超时关射频、结果去重排序过滤、
开放直连、密码校验拦截、已保存预填、失败重试/改密码、断开与
扫描互斥、滚动命中、凭据编解码与损坏拒绝、服务器地址校验）。

## 未做 / 留给固件层

- GBK 转码表本身（`GbkDecoder` 由调用方实现，见 encoding 节）、
  字库渲染、触摸分区判定、NVS/睡眠系统调用、网络同步本身
  （Wi-Fi 射频扫描/连接与 HTTP 同步由固件执行 core 的动作）。
- PIN 凭据/冷却状态/设置的 NVS 读写与落盘时机（core 只给 pack/unpack，
  落盘节奏见 pin 节）、锁屏/主屏/占位页的实际绘制与抖动动画、
  2048 等占位应用本体。
- 拉丁词级换行（word wrap）与完整 UAX #11 宽度表（当前为手写常用宽字符区间）。
- 章节标题的更多变体（如纯数字编号行 `001 标题`）——怕误判正文，未收。
