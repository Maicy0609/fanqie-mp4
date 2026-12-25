# 同步协议（设备 ↔ fanqie-api-collection）

> 状态：**客户端已实现，已真实连服务只读联调（2026-12-26），未上板**。
> 接口清单以 fanqie-api-collection master（`c0b154c`）的
> `docs/API.md`、`docs/ACCOUNT-WRITE-API.md` 与 README
> 「现在支持什么功能」段为准（2026-12-25 核对）；联调后
> 若形状有出入，先改本文再改解析层。

## 定位与重写说明

- 服务端 `fanqie-api-collection` 跑在用户自己的设备上
  （自托管，持有番茄账号 Cookie），本设备只做客户端：
  同步书架、拉目录/章节、回传阅读进度。
- **设备端不保存番茄账号凭证**：只存自托管服务的地址；
  Bearer token 硬编码在固件常量里（见「设置与凭据
  存储」）。账号 Cookie 只在服务端（管理页保存、
  加密落盘），account 请求体里 `cookie` 字段一律省略，
  由服务端用已保存 Cookie 自动填入（API 文档口径）。
- **同步客户端是设备端重写**：服务端 Rust 代码面向桌面
  生态（tokio 异步运行时等），无法直接编译到 ESP32-S3
  的 esp-idf 目标。`crates/sync-client` 按 API 文档契约
  从零新写（请求构造/serde 解析/冲突策略/状态机），
  不移植、不搬运服务端实现；HTTP 执行走 esp-idf-svc
  阻塞客户端，无 async 运行时依赖，逻辑层可 host 单测。
- 许可证：fanqie-mp4 与 fanqie-api-collection 同为
  GPL-3.0（Maicy 定），纯逻辑参考无许可证障碍；但
  tokio 等不兼容部分照旧重写。借用/参考注明来源：
  接口契约来自 fanqie-api-collection `docs/API.md` 与
  `docs/ACCOUNT-WRITE-API.md`；esp-idf-svc/embedded-svc
  阻塞 HTTP 用法按其 crate 文档（MIT/Apache-2.0）。

## 接口清单（本客户端已实现的 6 条，搜索为设计口径）

Base URL 为用户设置的服务器地址（默认端口 18921，未写
scheme 时客户端补 `http://`）。鉴权一律
`Authorization: Bearer <token>`，token 取固件硬编码
常量 `SYNC_TOKEN`（`firmware/src/sync.rs`，仓库内为
占位值 `fqtest`）；`?token=` 只对服务端 `/src/*`
生效，本客户端不用。

| 用途 | 方法与路径 | 请求 | 响应信封 | 服务端开关 |
|---|---|---|---|---|
| 读账号书架 | `POST /api/v1/account/fanqie/library` | JSON body `{"resource":"shelf_list"}`，query 必须为空 | 包装 `{resource, device_id, upstream_status, payload}`；上游失败时 `payload:null` + `error`，HTTP 仍 200 | 账号只读采集默认开启；`--no-account-routes` 关闭后 403 |
| 读阅读进度 | `POST /api/v1/account/fanqie/library` | JSON body `{"resource":"progress_list"}` | 同上包装；进度行字段 `book_id/item_id/index/read_timestamp/genre_type` 为字符串数字、`read_progress` 为整数（实测记录） | 同上 |
| 章节目录 | `GET /api/v1/books/{book_id}/directory` | 无 body；请求节流 ≥1s（补书名逐本查目录不能连打） | 上游形状透传：`code` + `data.item_data_list[]`（每项取 `item_id`/`title`）+ `data.book_info`（`book_name/author` 等，补账号书架缺失的书名/作者，目录长度顺带章数） | 默认开启（Bearer 必填） |
| 批量正文 | `GET /api/v1/chapters/batch?item_ids=<逗号分隔>&book_id={book_id}` | 无 body；**book_id 必带**（2026-12-26 联调实测：不带服务端不解密、条目 `content="Invalid"`/`crypt_status=2`）；一键更新 20 章/批（`books/batch` 不用），批量失败/缺章才回退单章接口 | 联调实测形状 `data{item_id:{content,title}}`（解密正文）；解析层仍容错多容器，`content="Invalid"` 按缺章处理 | 同上 |
| 单章正文 | `GET /api/v1/chapters/{item_id}?book_id={book_id}` | 无 body；带 `book_id` 时服务端空 body/非零 code 自动回退 chapters/full | 联调实测 `code` + `data.content`（纯文本/HTML 段落，无独立 title 字段，标题在正文首行） | 同上 |
| 回传阅读进度 | `POST /api/v1/account/fanqie/progress/update` | JSON body `{book_id, item_id, index, read_progress?, genre_type?}`；时间戳服务端生成，客户端不传 | 包装 `{code:0, action, upstream_status, payload}`，payload 为上游 JSON；`payload.code != 0` 或 `payload:null`+`error` 都算失败 | **账号写默认关闭**，须服务端 `--account-write` 显式开启，关时 403 |

通用约定（文档口径，客户端已按此实现）：

- 业务错误常是 HTTP 200 + body `code != 0`，必须看 body，
  不能只看状态码；library/progress 包装结构还要查
  `payload` 是否为 null。
- account 路由只接受 JSON body、query 必须为空、未知
  字段被拒绝——请求体只放上表字段。
- 参数本地校验：id 纯数字为正 ≤19 位、`index` ≤10000，
  超界客户端本地拒绝、不发出请求（与服务端校验同口径）。
- `read_progress` 是独立整数、不是章序号，`genre_type`
  随书；回传应透传进度行原值。本地新读的书无原值时
  省略两字段，服务端默认 `read_progress=index`、
  `genre_type=1`，与行内原值可能不符（已知口径）。
- 账号操作服务端真串行且两次开始至少间隔 1 秒，超限
  429；客户端串行发请求并遵守 1 秒 pacing，不批量、
  不并发、不自动重试。
- 常见错误映射：401 硬编码 token 与服务端不一致
  （改 `SYNC_TOKEN` 重编译，无设备端输入入口）；
  403 account 路由关闭
  或账号写未开启；429 太频繁；其余 HTTP 状态原样上报。

范围口径（Maicy 定）：设备端只做小说拉取四类——
书架、章节目录、章节正文、阅读进度读写，上表即已
实现接口，不接其它功能；搜索找书为下节设计口径，
实现中、未验证，不算已接通。

## 搜索接口（已联调，2026-12-26）

> 状态：**sync-client 已接入并经真实服务只读联调**
> （host 工具 `tools/sync-probe`，搜索「剑来」10 条，
> 书名/作者/总字数/总章节字段全对）。

- 请求：`GET /api/v1/search?query=<关键词>&tab_type=3`，
  `tab_type=3` 为小说 tab（设备端只搜小说，不接其它
  tab）。鉴权同上表（硬编码 Bearer token）；关键词
  须 URL 编码，空关键词客户端本地拒绝、不发请求。
- 响应容器（联调实测）：顶层 `search_tabs[]`，小说
  tab `tab_type=3`，条目 `data[].book_data` 是**数组**，
  `book_data[0]` 含 `book_id/book_name/author/
  word_number/serial_count`（全字符串）。解析仍容错
  对象形态与多字段名，畸形条目跳过不崩整页。
- 交互口径（设计）：搜索是手动联网动作，与同步同
  一省电口径——用户手动触发才发请求，Wi-Fi 未连接
  只提示、不自动扫描/连接；失败停住展示原因，不
  自动重试。点选结果后的去向（拉目录试读 / 加入
  本地书架）随书架 UI 一起定，未定前不预设写服务端
  书架（账号写默认关闭，见上表进度回传行）。
- 未验证：分页/条数上限、精确词被上游拒绝等错误
  形态。中文输入已用拼音输入法解决（见 ui.md）。

## 本地书架与一键同步更新（设计口径，部分未验证）

> 状态：同步状态机与离线缓存已实现（host 单测），
> **本地书架落盘与书架 UI 接入未做、未真实连服务**；
> 本节是更新流程的设计口径，标注未验证处不要当
> 已交付行为。

- **本地书架** = 设备本地缓存的书架条目 + 本地阅读
  进度（含章内偏移与 `dirty` 标记），离线可看、
  可读已缓存章节，不依赖联网。当前缓存只在 RAM
  （重启丢失），落盘（TF 卡 JSON）随书库 UI 接入，
  未完成。
- **一键同步更新** = 同步屏点「开始同步」一次走完
  全流程（串行，见下节）：拉账号书架 → 缺书名逐本查
  目录 `book_info` 补齐书名/作者（节流 ≥1s，单本失败
  跳过不阻塞同步）→ 拉进度列表 → 逐本冲突判定 →
  逐本回传本地胜出的进度（1 秒 pacing）→ 汇总。
  用户不需要分步点选，也没有后台自动更新。
- **书名补齐与持久化**：账号书架条目只有
  `book_id/serial_count/genre_type`、无书名作者。
  同步先用本地索引已补齐的书名填空缺（不重复请求），
  仍缺的逐本查目录补齐；同步成功后账号书架并入本地
  书架（新书加入、已有书补书名/作者并刷新远端章数，
  不动本地已下载进度、不删本地独有书），写回 TF 索引
  `/sdcard/shelf/index.txt`（FQSHELF/1 的 title/author
  字段）持久化。一键更新逐本检测目录时同样顺带补齐
  本地缺失书名并落盘。补齐失败的书下次同步再补，
  书架 UI 显示回退为标注过的 book_id（「（书名待补）
  <book_id>」），作者行显示「作者待补」。
- **下载策略（Maicy 2026-12-26 定）**：术语统一
  「远端」= 番茄小说服务器内容，书架/提醒文案作
  「本地 X 章 / 远端 Y 章」。普通更新每本书单次
  最多下载 100 章（`MAX_CHAPTERS_PER_UPDATE`：
  长篇不全下整本，100 章够看）——新书本地 0 章、
  远端上千章与已有本地章节的书同一上限；本地已有
  章数照常推进落盘，再点一次更新继续下下一段
  100 章。书架「更新」先进更新屏选下载方式（进屏
  不联网）：「同步更新 · 每本100章」守上限；
  「强制下载全部」对书架全部书不受上限、一次下完
  远端全部缺失（仍 20 章/批串行，失败保留已下载、
  重试沿用强制口径续跑）。读完本地最后一章（末页
  试图进下一章而本地无、且远端还有）弹下载提醒：
  「再下100章」/「强制下载全部」只针对当前书走同一
  同步更新流程（Wi-Fi 自动连接等不变），也可返回
  书架/继续停留；不自动联网，必须用户点选。远端
  已下完不提醒，只提示已是最新（本地/远端章数）；
  远端章数未知不提醒，提示回书架更新检测。
- 更新落点：全部成功才整体替换本地书架、写入采用
  的服务端进度、清回传成功的 `dirty`；任一步失败
  **保留旧本地书架原样**（不清空、不半更新），
  停在失败态展示原因，等用户手动重试。冲突判定
  规则见「离线缓存与冲突策略」六条，不另设规则。
- 前置校验只剩两项：Wi-Fi 已连接、服务器地址已
  设置；token 硬编码恒有值，不再有「token 未设」
  分支。地址未设时点同步直接提示先设置，不发请求。
- 未验证：真实书架 payload 形状下本地书架条目的
  字段完整性、书架条目增删（服务端删书后本地
  缓存章节如何处置）、落盘后的重启恢复与容量上限。

## 手动同步与省电策略

- **不自动联网**：开机、进同步屏、阅读都不发请求。
  只有用户在同步屏手动点「开始同步」才联网；Wi-Fi
  未连接时只提示先连接，不自动扫描/连接（与 Wi-Fi
  不自动扫描同一省电口径）。
- 同步流程串行：书架 → 补齐书名（逐本目录，pacing
  1 秒，失败跳过）→ 进度列表 → 冲突判定 → 逐本回传
  （pacing 1 秒）→ 完成汇总。书架/进度/回传任一步
  失败停在失败态展示原因，**不自动重试**，等用户
  决定；补书名失败不阻塞同步。
- 目录/正文按需手动拉取并进离线缓存（LRU 字节预算，
  默认 2 MiB）；预取只给计划（`prefetch_plan`），
  发不发由用户/固件在联网时决定，不后台偷跑。
- 同步结束不断开 Wi-Fi（连接是用户手动建立的）；是否
  同步后自动断开省电，等上板电流实测再定（未验证）。

## 离线缓存与冲突策略

本地进度含章内字符偏移（比服务端章粒度细），并带
`dirty` 标记（上次成功同步后读过）。判定规则
（`sync-client::resolve_progress`，单测逐条钉住）：

1. 只有本地 → 本地胜，回传。
2. 只有服务端 → 服务端胜，本地采用（章首开始）。
3. 同章（item_id 相同）→ 本地偏移更细，本地胜；
   dirty 才回传，否则已同步。绝不打回章首。
4. 不同章且本地不 dirty → 服务端是唯一变化源，
   服务端胜（含手机上主动回退重读）。
5. 不同章、本地 dirty、服务端章更靠后 → 别处读得
   更远，服务端胜，本地 dirty 清除。
6. 不同章、本地 dirty、本地章更靠后 → 离线阅读
   成果胜并回传，即使服务端时间戳更新也不覆盖。

时间戳不参与判定：设备无可靠 RTC，`dirty` 才是
「本地变过没有」的可靠信号。同步失败不改缓存；
成功才整体替换书架、写入采用的进度、清回传成功的
dirty。缓存可序列化为 JSON 落盘（固件落盘时机随
书库 UI 接入，当前只在 RAM，重启丢失——未完成项）。

## 设置与凭据存储

- 服务器地址：设置页/同步屏进英文键盘输入（明文），
  NVS `reader/sync_srv`（已有），设置保留。
- 同步 Token：**硬编码**在固件 `firmware/src/sync.rs`
  的 `SYNC_TOKEN` 常量（Maicy 2026-12-25 定：自用、
  不对外、无其它程序，token 鉴权不管了）。无输入
  键盘、无设置行、无同步屏按钮，不存 NVS（旧版本
  若留有 `reader/sync_tok` 记录，固件不再读取）。
  服务端 token 变了就改常量重编译；仓库里只放占位
  值 `fqtest`，真实 token 本地改、本地编译，不提交
  进仓库。token 不进日志（Debug 脱敏、不打 headers）。
- 地址未设时点同步直接提示先设置服务器地址，
  不发请求（无 token 未设分支）。

## 未验证项（如实标注）

- **未上板**：阻塞 HTTP、Wi-Fi 实连、同步屏触摸、
  pacing 等待、电流都未在 JC3248W535C_I_Y 实机验证。
- **已真实连服务只读联调**（2026-12-26，host 工具
  `tools/sync-probe` 连本机服务）：搜索/目录/
  chapters/batch（带 book_id）/单章/书架/进度读
  全通，字段对齐见上表与搜索节。账号写未测。
- **library payload 内层形状（联调实测）**：书架
  `payload.data.book_shelf_info_all[]`，条目只有
  `book_id/serial_count/genre_type` 等、**无书名作者**
  （书名由同步流程逐本查目录 `book_info` 补齐并落
  本地索引，见「本地书架与一键同步更新」节；host
  验证工具 `tools/sync-probe --shelf-titles` 已于
  2026-12-26 对真实书架只读验证：11 本全缺书名、
  逐本目录补齐 11/11 成功，`book_info.book_name/
  author/book_id` 为字符串、章数字段
  `content_chapter_number`，索引往返 11 本均有书名）；
  进度
  `payload.data[]` 为整行小说对象，含
  `book_id/item_id/read_timestamp/genre_type`，
  **无 index/read_progress 字段**（有 progress_rate
  等比率字符串），进度冲突判定只能靠 item_id+
  时间戳，index 口径待服务端确认。
- **进度 index 基数未验证**：本地目录位置 0 起与
  服务端进度行 index 是否同基数未经联调；冲突判定
  优先比 item_id、index 只作相对远近，基数差一的
  影响限于规则 5/6 的边界，联调时核对。
- HTTPS（自签证书等）未验证：默认局域网 HTTP；
  esp-idf TLS 证书校验配置联调时再定。
- 缓存落盘、书架/目录/阅读 UI 接入未做：固件当前
  同步屏为状态横幅+三个大按钮（开始同步/服务器
  地址/返回），`fetch_directory`/`fetch_chapter`
  已备好但无 UI 调用方。
- 搜索已联调（见「搜索接口」节）；分页与错误形态
  未验证。
