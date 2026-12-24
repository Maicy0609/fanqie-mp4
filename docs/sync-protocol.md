# 同步协议（设备 ↔ fanqie-api-collection）

> 状态：**客户端已实现，未上板、未真实连服务联调**。
> 接口清单以 fanqie-api-collection master（`c0b154c`）的
> `docs/API.md`、`docs/ACCOUNT-WRITE-API.md` 与 README
> 「现在支持什么功能」段为准（2026-12-25 核对）；联调后
> 若形状有出入，先改本文再改解析层。

## 定位与重写说明

- 服务端 `fanqie-api-collection` 跑在用户自己的设备上
  （自托管，持有番茄账号 Cookie），本设备只做客户端：
  同步书架、拉目录/章节、回传阅读进度。
- **设备端不保存番茄账号凭证**：只存自托管服务的地址与
  Bearer token。账号 Cookie 只在服务端（管理页保存、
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

## 接口清单（本客户端实际使用的 5 条）

Base URL 为用户设置的服务器地址（默认端口 18921，未写
scheme 时客户端补 `http://`）。鉴权一律
`Authorization: Bearer <token>`；`?token=` 只对服务端
`/src/*` 生效，本客户端不用。

| 用途 | 方法与路径 | 请求 | 响应信封 | 服务端开关 |
|---|---|---|---|---|
| 读账号书架 | `POST /api/v1/account/fanqie/library` | JSON body `{"resource":"shelf_list"}`，query 必须为空 | 包装 `{resource, device_id, upstream_status, payload}`；上游失败时 `payload:null` + `error`，HTTP 仍 200 | 账号只读采集默认开启；`--no-account-routes` 关闭后 403 |
| 读阅读进度 | `POST /api/v1/account/fanqie/library` | JSON body `{"resource":"progress_list"}` | 同上包装；进度行字段 `book_id/item_id/index/read_timestamp/genre_type` 为字符串数字、`read_progress` 为整数（实测记录） | 同上 |
| 章节目录 | `GET /api/v1/books/{book_id}/directory` | 无 body | 上游形状透传：`code` + `data.item_data_list[]`（每项取 `item_id`/`title`/`version`） | 默认开启（Bearer 必填） |
| 单章正文 | `GET /api/v1/chapters/{item_id}?book_id={book_id}` | 无 body；带 `book_id` 时服务端空 body/非零 code 自动回退 chapters/full | `code` + `data`（正文容器见未验证项）；正文可能是 HTML（`<p idx="N">` 段落） | 同上 |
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
- 常见错误映射：401 token 不对；403 account 路由关闭
  或账号写未开启；429 太频繁；其余 HTTP 状态原样上报。

未使用但文档存在的相关接口（将来按需再接，不要猜）：
书架增删/分组（`shelf/add|delete|update`，账号写）、
阅读历史（`account/fanqie/history`，实验性适配）、
批量正文（`chapters/batch`、`chapters/full`）、书籍
详情（`books/{id}/detail`）。本客户端第一版只做
书架/目录/正文/进度读写四件事。

## 手动同步与省电策略

- **不自动联网**：开机、进同步屏、阅读都不发请求。
  只有用户在同步屏手动点「开始同步」才联网；Wi-Fi
  未连接时只提示先连接，不自动扫描/连接（与 Wi-Fi
  不自动扫描同一省电口径）。
- 同步流程串行：书架 → 进度列表 → 冲突判定 → 逐本
  回传（pacing 1 秒）→ 完成汇总。任一步失败停在失败
  态展示原因，**不自动重试**，等用户决定。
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
  NVS `reader/sync_srv`（已有）。
- 同步 Token：同一英文键盘、掩码显示，NVS
  `reader/sync_tok` 明文（请求时须拿原值做
  Authorization 头，hash 没法用；风险同 Wi-Fi 密码，
  NVS/Flash 加密待上板评估）。token 不进日志。
- 地址未设或 token 未设时点同步直接提示先设置，
  不发请求。

## 未验证项（如实标注）

- **未上板**：阻塞 HTTP、Wi-Fi 实连、同步屏触摸、
  pacing 等待、电流都未在 JC3248W535C_I_Y 实机验证。
- **未真实连服务**：没有用真实服务/账号/Cookie/token
  发过任何请求；host 测试全是按文档构造的 mock 响应。
- **library payload 内层形状未逐字段声明**：书架条目
  容器名/字段名、进度行容器名靠容错解析（多容器、
  多字段名、字符串/数字双形态），联调确认后收紧。
- **正文容器未逐字段声明**：按 `data.content` 等
  常见形状容错，HTML 去标签切段；联调后收紧。
- **进度 index 基数未验证**：本地目录位置 0 起与
  服务端进度行 index 是否同基数未经联调；冲突判定
  优先比 item_id、index 只作相对远近，基数差一的
  影响限于规则 5/6 的边界，联调时核对。
- HTTPS（自签证书等）未验证：默认局域网 HTTP；
  esp-idf TLS 证书校验配置联调时再定。
- 缓存落盘、书架/目录/阅读 UI 接入未做：固件当前
  只有同步屏骨架（状态横幅+大按钮占位色块，文字待
  字库接入），`fetch_directory`/`fetch_chapter`
  已备好但无 UI 调用方。
