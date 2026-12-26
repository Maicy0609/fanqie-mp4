//! 请求构造与响应解析：只对 fanqie-api-collection 的 API
//! 文档契约（见 `docs/sync-protocol.md` 接口清单），实现
//! 全部设备端新写，不移植服务端代码。
//!
//! 契约要点（文档口径，勿凭印象改）：
//! - 鉴权一律 `Authorization: Bearer <token>`；`?token=` 只
//!   对 `/src/*` 生效，本客户端不用。
//! - 业务错误常是 HTTP 200 + body `code != 0`，必须看 body。
//! - account 路由只接受 JSON body 且 query 必须为空，未知
//!   字段会被拒绝——所以请求体只放文档声明的字段。
//! - library 的 `cookie` 可省略：服务端用管理页已保存的
//!   Cookie 自动填入。设备端因此**不持有番茄 Cookie**，
//!   请求体里永远不出现 cookie 字段。
//! - 账号数据只读（书架/进度列表），**不做进度写回**
//!   （Maicy 2026-12-26 定：本地进度不上传服务端）；
//!   账号操作服务端真串行且两次至少间隔 1 秒，超限
//!   429——客户端串行发请求并遵守 [`ACCOUNT_PACING_MS`]。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use reader_core::keyboard::{TextInput, TextInputConfig};
use serde::Serialize;
use serde_json::Value;

/// 账号操作最小间隔（毫秒）。服务端要求两次账号操作开始
/// 至少间隔 1 秒、超限 429；客户端在相邻 account 请求之间
/// 至少等这么久（固件层执行等待，本层只声明数值）。
pub const ACCOUNT_PACING_MS: u32 = 1_000;

/// 节流请求（[`HttpRequest::paced`]）的最小开始间隔。
/// 除 account 路由外，补书名用的目录请求也按同一口径
/// 节流：逐本补齐 11 本书架书就是 11 次目录请求，不节流
/// 等于对上游连打；1 秒一本在手动同步里可接受，补齐结果
/// 落本地索引后下次同步不再重复请求。
pub const REQUEST_PACING_MS: u32 = ACCOUNT_PACING_MS;

/// Bearer token 最大字符数（英文键盘输入上限）。服务端
/// token 由用户自设，128 足够；超限多半是粘错了整串内容。
pub const MAX_TOKEN_CHARS: usize = 128;

/// 搜索关键词最大字符数。书名/作者名搜索 64 字足够；
/// 超限多半是误粘了整段文本，本地直接拒绝不发请求。
pub const MAX_SEARCH_QUERY_CHARS: usize = 64;

/// 搜索小说 tab 的 `tab_type`（fanqie-api-collection
/// docs/API.md 搜索接口）。设备端只做小说：短剧/视频等
/// 其它 tab 一律不请求、不解析。
pub const SEARCH_TAB_NOVEL: u64 = 3;

/// 批量正文每批最多章数（一键更新分批下载的批大小）。
///
/// 取 20 的账：单章正文 HTML 通常几 KB 到十几 KB，20 章
/// 响应体约 100–300 KB；解析时响应体 + serde_json Value
/// 树 + 切好的段落三份瞬时共存，峰值仍在 1 MB 量级，
/// 对板上 8 MB PSRAM（大分配走 PSRAM）可控。再大则峰值
/// 内存与整批失败要重拉的粒度一起涨，省下的请求数却
/// 有限（1000 章也只是 50 次 vs 100 次请求）；再小则
/// 批量收益打折。请求 URL 里 20 个 ≤19 位 id 加逗号
/// 约 400 字符，无长度问题。
pub const CHAPTER_BATCH_SIZE: usize = 20;

/// id 合法性上限：文档要求 id 纯数字、为正、≤19 位。
const MAX_ID_DIGITS: usize = 19;

/// HTTP 方法（本客户端只用 GET/POST）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

/// 一个待固件阻塞执行的 HTTP 请求。headers 已含鉴权头；
/// **不要把 headers 打进日志**（含 Bearer token）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// 是否 account 路由（服务端串行+1 秒口径，超限 429）。
    pub account: bool,
    /// 执行前是否须与上一个节流请求开始时刻至少间隔
    /// [`REQUEST_PACING_MS`]。account 请求恒为 true；目录
    /// 请求也为 true（补书名逐本查目录不能连打上游）。
    /// 正文批量/单章/搜索为 false（一键更新的下载节奏
    /// 不被目录节流拖慢）。等待由固件/host 工具执行。
    pub paced: bool,
}

/// 同步服务配置：地址 + Bearer token。
///
/// `Debug` 手写脱敏：token 绝不进日志/报错。
#[derive(Clone, PartialEq, Eq)]
pub struct SyncConfig {
    base_url: String,
    token: String,
}

impl core::fmt::Debug for SyncConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SyncConfig")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// 配置校验失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// 地址为空。
    EmptyAddress,
    /// 地址含空白或控制字符。
    AddressHasSpace,
    /// 地址 scheme 不是 http/https。
    UnsupportedScheme,
    /// token 为空。
    EmptyToken,
    /// token 含空白/控制字符（多半粘进了换行或整段文本）。
    TokenHasSpace,
    /// token 超过 [`MAX_TOKEN_CHARS`]。
    TokenTooLong,
}

impl ConfigError {
    /// 给用户看的中文提示（同步屏/键盘屏错误行）。
    pub fn message(&self) -> &'static str {
        match self {
            ConfigError::EmptyAddress => "请输入服务器地址",
            ConfigError::AddressHasSpace => "服务器地址不能含空格",
            ConfigError::UnsupportedScheme => "地址只支持 http:// 或 https://",
            ConfigError::EmptyToken => "请输入同步 Token",
            ConfigError::TokenHasSpace => "Token 不能含空格",
            ConfigError::TokenTooLong => "Token 太长，请检查",
        }
    }
}

/// token 单独校验失败原因（键盘确认时用，与地址分开提示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    Empty,
    HasSpace,
    TooLong,
}

impl TokenError {
    pub fn message(&self) -> &'static str {
        match self {
            TokenError::Empty => "请输入同步 Token",
            TokenError::HasSpace => "Token 不能含空格",
            TokenError::TooLong => "Token 太长，请检查",
        }
    }
}

/// 校验并归一 token：去首尾空白，内部不许空白/控制字符。
pub fn validate_token(input: &str) -> Result<String, TokenError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(TokenError::Empty);
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(TokenError::HasSpace);
    }
    if trimmed.chars().count() > MAX_TOKEN_CHARS {
        return Err(TokenError::TooLong);
    }
    Ok(String::from(trimmed))
}

/// Token 输入键盘：复用 reader-core 英文键盘，掩码显示
/// （与 Wi-Fi 密码同口径，可切换明文核对）。
pub fn token_keyboard(current: Option<&str>) -> TextInput {
    TextInput::with_initial(
        TextInputConfig {
            max_chars: MAX_TOKEN_CHARS,
            masked: true,
            allow_empty: false,
        },
        current.unwrap_or(""),
    )
}

/// 归一服务器地址：去首尾空白与尾斜杠；没写 scheme 时补
/// `http://`（自托管默认监听 18921 明文 HTTP，局域网场景；
/// 用户显式写 https:// 则尊重）。只接受 http/https。
fn normalize_base_url(input: &str) -> Result<String, ConfigError> {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(ConfigError::EmptyAddress);
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ConfigError::AddressHasSpace);
    }
    if let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    {
        if rest.is_empty() {
            return Err(ConfigError::EmptyAddress);
        }
        Ok(String::from(trimmed))
    } else if trimmed.contains("://") {
        Err(ConfigError::UnsupportedScheme)
    } else {
        Ok(format!("http://{trimmed}"))
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_DIGITS
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.bytes().any(|b| b != b'0')
}

impl SyncConfig {
    /// 从用户输入的地址与 token 建配置（校验+归一）。
    pub fn new(address: &str, token: &str) -> Result<Self, ConfigError> {
        let base_url = normalize_base_url(address)?;
        let token = validate_token(token).map_err(|e| match e {
            TokenError::Empty => ConfigError::EmptyToken,
            TokenError::HasSpace => ConfigError::TokenHasSpace,
            TokenError::TooLong => ConfigError::TokenTooLong,
        })?;
        Ok(Self { base_url, token })
    }

    /// 归一后的 base URL（无尾斜杠，带 scheme）。
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn request(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<Vec<u8>>,
        account: bool,
        paced: bool,
    ) -> HttpRequest {
        let mut headers = vec![(
            String::from("Authorization"),
            format!("Bearer {}", self.token),
        )];
        if body.is_some() {
            headers.push((
                String::from("Content-Type"),
                String::from("application/json"),
            ));
        }
        HttpRequest {
            method,
            url: format!("{}{}", self.base_url, path),
            headers,
            body,
            account,
            // account 路由恒节流，调用方传 paced 只为目录
            // 这类非 account 但同样不能连打的请求。
            paced: paced || account,
        }
    }

    /// 读账号书架：`POST /api/v1/account/fanqie/library`
    /// body `{"resource":"shelf_list"}`（cookie 省略，服务端
    /// 用已保存 Cookie；账号只读采集默认开启）。
    pub fn shelf_request(&self) -> HttpRequest {
        self.library_request("shelf_list")
    }

    /// 读阅读进度列表：同 library，`resource=progress_list`。
    pub fn progress_list_request(&self) -> HttpRequest {
        self.library_request("progress_list")
    }

    fn library_request(&self, resource: &str) -> HttpRequest {
        #[derive(Serialize)]
        struct Body<'a> {
            resource: &'a str,
        }
        let body = serde_json::to_vec(&Body { resource }).unwrap_or_default();
        self.request(
            HttpMethod::Post,
            "/api/v1/account/fanqie/library",
            Some(body),
            true,
            true,
        )
    }

    /// 搜索小说：`GET /api/v1/search?query=<urlencoded>&tab_type=3`
    /// （小说 tab；短剧/视频等其它 tab 设备端不碰）。
    /// 关键词先校验（见 [`validate_search_query`]）再
    /// percent-encode；校验失败不发请求。
    pub fn search_request(&self, query: &str) -> Result<HttpRequest, SyncError> {
        let query = validate_search_query(query)?;
        Ok(self.request(
            HttpMethod::Get,
            &format!(
                "/api/v1/search?query={}&tab_type={SEARCH_TAB_NOVEL}",
                percent_encode(&query)
            ),
            None,
            false,
            false,
        ))
    }

    /// 章节目录：`GET /api/v1/books/{book_id}/directory`，
    /// 响应 `data.item_data_list[]` + `data.book_info`
    /// （书名/作者，补账号书架缺失的书名用，见
    /// [`parse_directory_info`]）。请求带节流标记
    /// （`paced`），逐本补齐时固件间隔 ≥1 秒。
    pub fn directory_request(&self, book_id: &str) -> Result<HttpRequest, SyncError> {
        if !valid_id(book_id) {
            return Err(SyncError::InvalidId);
        }
        Ok(self.request(
            HttpMethod::Get,
            &format!("/api/v1/books/{book_id}/directory"),
            None,
            false,
            // 目录请求节流：补书名逐本查目录，间隔 ≥1s。
            true,
        ))
    }

    /// 单章正文：`GET /api/v1/chapters/{item_id}?book_id=..`
    /// 带 book_id 时服务端空 body/非零 code 自动回退
    /// chapters/full，客户端不自己重试换链。一键更新里
    /// 单章接口只作批量失败/缺章时的回退（见 flow 模块），
    /// 按需读一章也走它。
    pub fn chapter_request(&self, book_id: &str, item_id: &str) -> Result<HttpRequest, SyncError> {
        if !valid_id(book_id) || !valid_id(item_id) {
            return Err(SyncError::InvalidId);
        }
        Ok(self.request(
            HttpMethod::Get,
            &format!("/api/v1/chapters/{item_id}?book_id={book_id}"),
            None,
            false,
            false,
        ))
    }

    /// 批量正文：`GET /api/v1/chapters/batch?item_ids=<逗号分隔>&book_id=..`
    /// **book_id 必带**（2026-12-26 真实服务联调实测：
    /// 不带 book_id 时服务端不解密，条目 content="Invalid"、
    /// crypt_status=2；带上后返回解密正文
    /// `data{item_id:{content,title}}`）。
    /// 一批至多 [`CHAPTER_BATCH_SIZE`] 章，超限/为空/含
    /// 不合法 id 一律本地拒绝、不发请求；分批切分由调用方
    /// （一键更新状态机）负责。
    pub fn chapters_batch_request(
        &self,
        book_id: &str,
        item_ids: &[&str],
    ) -> Result<HttpRequest, SyncError> {
        if !valid_id(book_id) {
            return Err(SyncError::InvalidId);
        }
        if item_ids.is_empty() || item_ids.len() > CHAPTER_BATCH_SIZE {
            return Err(SyncError::InvalidBatch);
        }
        if item_ids.iter().any(|id| !valid_id(id)) {
            return Err(SyncError::InvalidId);
        }
        Ok(self.request(
            HttpMethod::Get,
            &format!(
                "/api/v1/chapters/batch?item_ids={}&book_id={book_id}",
                item_ids.join(",")
            ),
            None,
            false,
            false,
        ))
    }
}

/// 同步错误。`message()` 是给用户看的中文短句；细节字段
/// 只进日志，不含 token/cookie。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    /// 本地参数不合法（id 非纯数字等），未发出请求。
    InvalidId,
    /// 搜索关键词不合法（空/含控制字符/超长），未发出请求。
    InvalidQuery,
    /// 批量正文请求不合法（空批或超过批大小上限），
    /// 未发出请求。
    InvalidBatch,
    /// HTTP 401：token 不对。
    Unauthorized,
    /// HTTP 403：account 路由关闭。
    AccountDisabled,
    /// HTTP 429：账号操作太密（pacing 没守住或服务端限速）。
    RateLimited,
    /// 其它 HTTP 状态。
    Http { status: u16 },
    /// HTTP 200 但 body 业务 code != 0（或包装结构带 error）。
    Business { code: i64, message: String },
    /// 响应不是预期 JSON 形状。
    Malformed(String),
    /// 传输层失败（固件喂入：连接/超时/DNS 等），文案已归类。
    Transport(String),
}

impl SyncError {
    pub fn message(&self) -> String {
        match self {
            SyncError::InvalidId => String::from("书籍编号不合法"),
            SyncError::InvalidQuery => String::from("请输入搜索关键词（不超过 64 字）"),
            SyncError::InvalidBatch => String::from("批量下载章节数不合法"),
            SyncError::Unauthorized => String::from("Token 不对，请检查同步 Token"),
            SyncError::AccountDisabled => String::from("服务端未开启账号功能"),
            SyncError::RateLimited => String::from("同步太频繁，请稍后再试"),
            SyncError::Http { status } => format!("服务器返回错误（HTTP {status}）"),
            SyncError::Business { code, message } => {
                if message.is_empty() {
                    format!("服务器业务错误（code {code}）")
                } else {
                    format!("服务器业务错误：{message}（code {code}）")
                }
            }
            SyncError::Malformed(_) => String::from("服务器响应格式不对"),
            SyncError::Transport(msg) => msg.clone(),
        }
    }
}

/// 书架一本书（容错提取后的最小模型；标题/作者可能缺失）。
///
/// 真实账号书架条目（2026-12-26 联调）只有
/// `book_id/serial_count/genre_type`、无书名作者，故
/// `title`/`author` 为空是常态而非异常：同步流程随后逐本
/// 查目录 `book_info` 补齐（见 flow 模块 TitleEnrich 阶段），
/// 补齐结果并入本地书架索引持久化，下次同步先用本地已知
/// 书名、不重复请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ShelfBook {
    pub book_id: String,
    pub title: String,
    pub author: String,
    /// 远端总章数（书架条目 `serial_count` 或目录补齐时
    /// 的目录长度）；旧缓存 JSON 无此字段，缺省 None。
    #[serde(default)]
    pub chapter_count: Option<u64>,
    /// 书架条目 `genre_type` 原值（只作记录保留）；
    /// 旧缓存 JSON 无此字段，缺省 None。
    #[serde(default)]
    pub genre_type: Option<u64>,
}

impl ShelfBook {
    /// 是否还缺书名（需要查目录补齐）。
    pub fn needs_title(&self) -> bool {
        self.title.trim().is_empty()
    }

    /// 显示用书名：已知用真书名，缺失回退标注过的
    /// book_id（与 reader-core `LocalBook::display_title`
    /// 同一口径，书架行永不空白）。
    pub fn display_title(&self) -> String {
        if self.needs_title() {
            format!("（书名待补）{}", self.book_id)
        } else {
            self.title.clone()
        }
    }

    /// 用目录 `book_info` 补缺失的书名/作者/章数，只填
    /// 空缺、不覆盖已知值。`book_info` 带 book_id 且与本
    /// 书不一致时整份拒绝（防服务端串书把书名安错本）。
    /// 返回书名是否由缺失变为已知。
    pub fn apply_book_info(&mut self, info: &BookInfo) -> bool {
        if let Some(id) = &info.book_id {
            if id != &self.book_id {
                return false;
            }
        }
        let had_title = !self.needs_title();
        if self.needs_title() {
            if let Some(title) = &info.title {
                self.title = title.clone();
            }
        }
        if self.author.trim().is_empty() {
            if let Some(author) = &info.author {
                self.author = author.clone();
            }
        }
        if self.chapter_count.is_none() {
            self.chapter_count = info.chapter_count;
        }
        !had_title && !self.needs_title()
    }

    /// 用一次目录响应补齐：优先 `book_info` 的书名/作者，
    /// 章数以目录实际长度为准顺带刷新（一次请求同时拿到
    /// 书名与章数，不再单独查）。返回书名是否补齐。
    pub fn apply_directory(&mut self, directory: &DirectoryInfo) -> bool {
        let filled = directory
            .book_info
            .as_ref()
            .is_some_and(|info| self.apply_book_info(info));
        if !directory.chapters.is_empty() {
            self.chapter_count = Some(directory.chapters.len() as u64);
        }
        filled
    }
}

impl From<&reader_core::shelf::LocalBook> for ShelfBook {
    /// 本地书架条目 → 已知书名清单（同步时先用本地索引里
    /// 已补齐的书名，避免重复查目录）。
    fn from(book: &reader_core::shelf::LocalBook) -> Self {
        Self {
            book_id: book.book_id.clone(),
            title: book.title.clone(),
            author: book.author.clone().unwrap_or_default(),
            chapter_count: book.chapter_count,
            genre_type: None,
        }
    }
}

/// 目录响应里的书籍元信息（`data.book_info`）：补账号
/// 书架缺失的书名/作者用。字段全可选、容错提取，缺失
/// 不编造；`book_id` 在场时用于防串书校验。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
pub struct BookInfo {
    pub book_id: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub word_count: Option<u64>,
    pub chapter_count: Option<u64>,
}

/// 一次目录响应的完整解析：章节列表 + 书籍元信息。
/// 一键更新与补书名共用同一次目录请求。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DirectoryInfo {
    pub chapters: Vec<ChapterMeta>,
    pub book_info: Option<BookInfo>,
}

/// 账号书架并入本地书架的结果计数（固件日志/汇总用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShelfMergeStats {
    /// 本地原本没有、本次新增的书数。
    pub added: usize,
    /// 本地已有但缺书名、本次补齐的书数。
    pub titles_filled: usize,
    /// 本地书架是否有任何变化（决定是否回写索引落盘）。
    pub changed: bool,
}

/// 把账号书架（书名已在同步流程中尽量补齐）并入本地
/// 书架：新书加入（本地已下载章数从 0 起、远端章数以
/// 条目章数为准），已有书只补缺失的书名/作者并刷新
/// 远端章数，**绝不**动本地已下载进度、**绝不**删除
/// 本地有而账号书架没有的书（搜索手动加入的书与账号
/// 书架是并集关系）。调用方在 `changed` 时把本地索引
/// 写回 TF 卡，补齐的书名由此持久化。
pub fn merge_shelf_into_local(
    local: &mut reader_core::shelf::Shelf,
    remote: &[ShelfBook],
) -> ShelfMergeStats {
    let mut stats = ShelfMergeStats::default();
    for book in remote {
        match local.get_mut(&book.book_id) {
            Some(existing) => {
                let had_title = !existing.needs_title();
                let mut changed = existing.fill_missing_metadata(
                    Some(book.title.as_str()),
                    Some(book.author.as_str()),
                    None,
                    book.chapter_count,
                );
                // 章数是会增长的远端事实：以本次条目为准刷新
                // （fill_missing 只填空缺，刷新在这里做）。
                if let Some(count) = book.chapter_count {
                    if existing.chapter_count != Some(count) {
                        existing.chapter_count = Some(count);
                        changed = true;
                    }
                    if let Ok(remote_latest) = u32::try_from(count) {
                        if existing.remote_latest_chapter != Some(remote_latest) {
                            existing.remote_latest_chapter = Some(remote_latest);
                            changed = true;
                        }
                    }
                }
                if !had_title && !existing.needs_title() {
                    stats.titles_filled += 1;
                }
                stats.changed |= changed;
            }
            None => {
                let mut entry =
                    reader_core::shelf::LocalBook::new(book.book_id.clone(), book.title.clone());
                entry.author = if book.author.trim().is_empty() {
                    None
                } else {
                    Some(book.author.clone())
                };
                entry.chapter_count = book.chapter_count;
                entry.remote_latest_chapter =
                    book.chapter_count.and_then(|n| u32::try_from(n).ok());
                if local.add(entry) == reader_core::shelf::ShelfAdd::Added {
                    stats.added += 1;
                    stats.changed = true;
                }
            }
        }
    }
    stats
}

/// 校验并归一搜索关键词：去首尾空白；内部空格保留
/// （percent-encode 时编码），控制字符与超长拒绝。
pub fn validate_search_query(input: &str) -> Result<String, SyncError> {
    let trimmed = input.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_control())
        || trimmed.chars().count() > MAX_SEARCH_QUERY_CHARS
    {
        return Err(SyncError::InvalidQuery);
    }
    Ok(String::from(trimmed))
}

/// RFC 3986 percent-encode：unreserved（`A-Za-z0-9-._~`）
/// 原样，其余按 UTF-8 字节 `%XX`（空格 `%20` 不用 `+`，
/// 避免服务端把书名里的 `+` 误解）。手写，不引 url 库。
fn percent_encode(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

/// 搜索命中的一本小说（容错提取后的最小模型）。
/// 上游字段缺失时对应 `Option` 为 None，不编造数值；
/// `title` 缺失时为空串（条目仍保留，靠 book_id 可用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct SearchHit {
    pub book_id: String,
    pub title: String,
    pub author: Option<String>,
    pub word_count: Option<u64>,
    pub chapter_count: Option<u64>,
}

impl SearchHit {
    /// 显示用书名：缺失回退标注过的 book_id（与书架
    /// `display_title` 同一口径）。
    pub fn display_title(&self) -> String {
        if self.title.trim().is_empty() {
            format!("（书名待补）{}", self.book_id)
        } else {
            self.title.clone()
        }
    }

    /// 转成本地书架条目：未下载、远端章数以搜索结果的
    /// chapter_count 为初步值（正式更新前仍会查目录刷新）。
    pub fn to_local_book(&self) -> reader_core::shelf::LocalBook {
        reader_core::shelf::LocalBook {
            book_id: self.book_id.clone(),
            title: self.title.clone(),
            author: self.author.clone(),
            word_count: self.word_count,
            chapter_count: self.chapter_count,
            local_latest_chapter: 0,
            remote_latest_chapter: self.chapter_count.and_then(|n| u32::try_from(n).ok()),
        }
    }
}

/// 目录一章。`index` 是目录中的位置（0 起）；与服务端
/// 进度行 index 是否同基数未经联调验证，冲突判定优先
/// 比 item_id、index 只作相对远近（见 progress 模块）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ChapterMeta {
    pub item_id: String,
    pub title: String,
    pub index: u32,
}

/// 一章正文：已去 HTML 标签、按段落切分。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ChapterContent {
    pub book_id: String,
    pub item_id: String,
    pub title: String,
    pub paragraphs: Vec<String>,
}

impl ChapterContent {
    /// 正文字符总数（缓存容量与进度估算用）。
    pub fn char_count(&self) -> usize {
        self.paragraphs.iter().map(|p| p.chars().count()).sum()
    }
}

// ---- 响应解析 ----

fn parse_body(status: u16, body: &[u8]) -> Result<Value, SyncError> {
    match status {
        200..=299 => {}
        401 => return Err(SyncError::Unauthorized),
        403 => return Err(SyncError::AccountDisabled),
        429 => return Err(SyncError::RateLimited),
        _ => return Err(SyncError::Http { status }),
    }
    serde_json::from_slice(body).map_err(|e| SyncError::Malformed(format!("json: {e}")))
}

/// 检查顶层业务 code（文档：业务错误常 200 + code != 0）。
/// 无 code 字段时不判定（部分包装结构不带 code）。
fn check_business_code(value: &Value) -> Result<(), SyncError> {
    if let Some(code) = value.get("code").and_then(Value::as_i64) {
        if code != 0 {
            let message = value
                .get("message")
                .or_else(|| value.get("msg"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return Err(SyncError::Business { code, message });
        }
    }
    Ok(())
}

/// library 包装结构：`{resource, device_id, upstream_status,
/// payload}`，上游失败时 payload 为 null 并带 error——
/// 文档明确要求客户端检查包装，不能只看 HTTP 状态。
fn library_payload(status: u16, body: &[u8]) -> Result<Value, SyncError> {
    let mut value = parse_body(status, body)?;
    check_business_code(&value)?;
    match value.get_mut("payload") {
        Some(payload) if !payload.is_null() => {
            check_business_code(payload)?;
            // take 移动整棵 payload 子树，不深克隆（书架/
            // 进度 payload 可达上百 KB，克隆是纯浪费）；
            // 原位置留 Null，value 随即丢弃，结果不变。
            Ok(payload.take())
        }
        _ => {
            let message = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("服务端未返回账号数据（Cookie 可能未保存或已失效）")
                .to_string();
            Err(SyncError::Business { code: -1, message })
        }
    }
}

/// 字符串或数字形态的 id/计数字段统一取字符串。
fn field_string(obj: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        match obj.get(key) {
            Some(Value::String(s)) if !s.is_empty() => return Some(s.clone()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

/// 字符串或数字形态的整数字段。
fn field_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| match obj.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    })
}

fn field_u64(obj: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        match obj.get(key) {
            Some(Value::Number(n)) => {
                if let Some(v) = n.as_u64() {
                    return Some(v);
                }
            }
            Some(Value::String(s)) => {
                if let Ok(v) = s.trim().parse::<u64>() {
                    return Some(v);
                }
            }
            _ => {}
        }
    }
    None
}

/// 在 payload 里找条目数组。library payload 内层是上游
/// 形状、文档未逐字段声明，故按已知容器名容错查找：
/// `data` 本身是数组，或 `data.<容器>[]`，或顶层容器。
/// 联调确认真实形状后收紧（docs/sync-protocol.md 未验证项）。
fn find_entries<'a>(payload: &'a Value, containers: &[&str]) -> Option<&'a Vec<Value>> {
    if let Some(arr) = payload.as_array() {
        return Some(arr);
    }
    if let Some(data) = payload.get("data") {
        if let Some(arr) = data.as_array() {
            return Some(arr);
        }
        for name in containers {
            if let Some(arr) = data.get(name).and_then(Value::as_array) {
                return Some(arr);
            }
        }
    }
    for name in containers {
        if let Some(arr) = payload.get(name).and_then(Value::as_array) {
            return Some(arr);
        }
    }
    None
}

/// 解析书架响应（library shelf_list）。
pub fn parse_shelf(status: u16, body: &[u8]) -> Result<Vec<ShelfBook>, SyncError> {
    let payload = library_payload(status, body)?;
    let entries = find_entries(
        &payload,
        &[
            // 联调实测（2026-12-26）：payload.data.book_shelf_info_all[]，
            // 条目只有 book_id/serial_count/genre_type 等，无书名作者。
            "book_shelf_info_all",
            "book_shelf_info",
            "shelf_list",
            "books",
            "book_list",
            "list",
            "data_list",
        ],
    )
    .ok_or_else(|| SyncError::Malformed(String::from("shelf: entries not found")))?;
    let mut books = Vec::new();
    for entry in entries {
        // 条目可能是 {book_id,..} 或嵌套 {book_data:{..}} /
        // {book_info:{..}}，两种都认。
        let inner = entry
            .get("book_data")
            .or_else(|| entry.get("book_info"))
            .unwrap_or(entry);
        let Some(book_id) = field_string(inner, &["book_id", "id"])
            .or_else(|| field_string(entry, &["book_id", "id"]))
        else {
            continue;
        };
        if !valid_id(&book_id) || books.iter().any(|b: &ShelfBook| b.book_id == book_id) {
            // 重复条目保留首次：否则补书名会重复查同一本
            // 目录、本地合并也会重复计数。
            continue;
        }
        books.push(ShelfBook {
            // 书名/作者只认字符串形态（数字不冒充标题）；
            // 真实条目无这两字段，为空串等目录补齐。
            title: field_text(inner, &["book_name", "title", "name"])
                .or_else(|| field_text(entry, &["book_name", "title", "name"]))
                .unwrap_or_default(),
            author: field_text(inner, &["author", "author_name"])
                .or_else(|| field_text(entry, &["author", "author_name"]))
                .unwrap_or_default(),
            // 真实条目自带 serial_count/genre_type（字符串
            // 数字），保留下来：章数供书架显示、genre_type
            // 只作记录保留，别再丢掉。
            chapter_count: field_count(inner, &["serial_count", "chapter_count"])
                .or_else(|| field_count(entry, &["serial_count", "chapter_count"])),
            genre_type: field_u64(inner, &["genre_type"])
                .or_else(|| field_u64(entry, &["genre_type"])),
            book_id,
        });
    }
    Ok(books)
}

/// 只认字符串形态的文本字段（标题/作者）：数字形态不
/// 字符串化冒充标题；空串/纯空白视为缺失，继续试下一候选名。
fn field_text(obj: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(String::from(trimmed));
            }
        }
    }
    None
}

/// 计数字段（字数/章数）：数字或数字字符串双形态，
/// 容忍千分位逗号与整数值浮点（`123.0`）；负数/非数值
/// 视为缺失，继续试下一候选名。
fn field_count(obj: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        match obj.get(key) {
            Some(Value::Number(n)) => {
                if let Some(v) = n.as_u64() {
                    return Some(v);
                }
                if let Some(f) = n.as_f64() {
                    if f.is_finite() && f >= 0.0 {
                        return Some(f as u64);
                    }
                }
            }
            Some(Value::String(s)) => {
                let cleaned: String = s.trim().chars().filter(|c| *c != ',').collect();
                if let Ok(v) = cleaned.parse::<u64>() {
                    return Some(v);
                }
                if let Ok(f) = cleaned.parse::<f64>() {
                    if f.is_finite() && f >= 0.0 {
                        return Some(f as u64);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// 解析搜索响应：容器 `search_tabs[].data[].book_data`
/// （fanqie-api-collection docs/API.md）。**只取
/// `tab_type == 3` 的小说 tab**，其它 tab（短剧/视频等）
/// 与缺 `tab_type` 的 tab 一律忽略，设备端只做小说。
/// book_data 内字段多候选容错、字符串/数字双形态，
/// 缺字段为 None；book_id 不合法的条目跳过；同 book_id
/// 去重保留首次出现。未经真实服务联调验证，联调后收紧。
pub fn parse_search(status: u16, body: &[u8]) -> Result<Vec<SearchHit>, SyncError> {
    let value = parse_body(status, body)?;
    check_business_code(&value)?;
    let tabs = value
        .get("data")
        .and_then(|d| d.get("search_tabs"))
        .or_else(|| value.get("search_tabs"))
        .and_then(Value::as_array)
        .ok_or_else(|| SyncError::Malformed(String::from("search: search_tabs missing")))?;
    let mut hits: Vec<SearchHit> = Vec::new();
    for tab in tabs {
        // tab_type 数字/字符串双形态；缺失或非小说 tab 跳过。
        if field_count(tab, &["tab_type", "tabType"]) != Some(SEARCH_TAB_NOVEL) {
            continue;
        }
        let Some(entries) = tab.get("data").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            // 联调实测（2026-12-26）：book_data 是数组
            // （book_data[0] 才是书对象，含 book_name/author/
            // word_number/serial_count，均为字符串）；对象形态
            // 与条目本身带 book_id 也认（容错）。
            let inner = match entry.get("book_data") {
                Some(Value::Array(items)) => items.first().unwrap_or(entry),
                Some(obj) => obj,
                None => entry,
            };
            let Some(book_id) = field_string(inner, &["book_id", "id", "bookId"])
                .or_else(|| field_string(entry, &["book_id", "id", "bookId"]))
            else {
                continue;
            };
            if !valid_id(&book_id) || hits.iter().any(|h| h.book_id == book_id) {
                continue;
            }
            hits.push(SearchHit {
                title: field_text(inner, &["book_name", "title", "name"]).unwrap_or_default(),
                author: field_text(inner, &["author", "author_name", "authorName"]),
                word_count: field_count(
                    inner,
                    &[
                        "word_count",
                        "word_number",
                        "word_num",
                        "wordCount",
                        "total_word_count",
                    ],
                ),
                chapter_count: field_count(
                    inner,
                    &[
                        "chapter_count",
                        "serial_count",
                        "chapter_num",
                        "chapter_number",
                        "chapterCount",
                        "total_chapter_count",
                        "serial_num",
                    ],
                ),
                book_id,
            });
        }
    }
    Ok(hits)
}

/// 解析阅读进度列表响应（library progress_list）。
/// 进度行字段口径见服务端文档实测记录：
/// book_id/item_id/index/read_timestamp/genre_type 为字符串
/// 数字、read_progress 为整数——解析层两种形态都收。
pub fn parse_progress_list(
    status: u16,
    body: &[u8],
) -> Result<Vec<crate::progress::RemoteProgress>, SyncError> {
    let payload = library_payload(status, body)?;
    let entries = find_entries(
        &payload,
        &["progress_list", "progress", "list", "data_list", "books"],
    )
    .ok_or_else(|| SyncError::Malformed(String::from("progress: entries not found")))?;
    let mut rows = Vec::new();
    for entry in entries {
        let (Some(book_id), Some(item_id)) = (
            field_string(entry, &["book_id"]),
            field_string(entry, &["item_id", "chapter_id"]),
        ) else {
            continue;
        };
        if !valid_id(&book_id) || !valid_id(&item_id) {
            continue;
        }
        rows.push(crate::progress::RemoteProgress {
            book_id,
            item_id,
            index: field_u64(entry, &["index", "chapter_index"]).unwrap_or(0) as u32,
            read_progress: field_u64(entry, &["read_progress"]),
            genre_type: field_u64(entry, &["genre_type"]),
            read_timestamp: field_u64(entry, &["read_timestamp", "timestamp"]).unwrap_or(0),
        });
    }
    Ok(rows)
}

/// 从一个 JSON 对象容错提取 [`BookInfo`]。字段名按搜索
/// 联调同口径多候选（`book_name/author/word_number/
/// serial_count`，字符串/数字双形态）；一个可用字段都
/// 没有时返回 None，不拿空壳冒充补齐成功。
fn parse_book_info(obj: &Value) -> Option<BookInfo> {
    // book_data 可能是数组（搜索联调形状），取首元素。
    let obj = match obj {
        Value::Array(items) => items.first()?,
        other => other,
    };
    if !obj.is_object() {
        return None;
    }
    let info = BookInfo {
        book_id: field_string(obj, &["book_id", "id", "bookId"]).filter(|id| valid_id(id)),
        title: field_text(obj, &["book_name", "title", "name"]),
        author: field_text(obj, &["author", "author_name", "authorName"]),
        word_count: field_count(obj, &["word_count", "word_number", "word_num", "wordCount"]),
        // 真实 book_info 章数字段为 content_chapter_number
        // （2026-12-26 联调实测，字符串数字）；其余候选为
        // 搜索/书架同口径容错。
        chapter_count: field_count(
            obj,
            &[
                "content_chapter_number",
                "chapter_count",
                "serial_count",
                "chapter_num",
                "serial_num",
            ],
        ),
    };
    if info.title.is_none() && info.author.is_none() && info.book_id.is_none() {
        None
    } else {
        Some(info)
    }
}

/// 解析目录响应（完整版）：`data.item_data_list[]` 章节
/// 列表 + `data.book_info` 书籍元信息。账号书架条目无
/// 书名作者，补齐就靠这里的 `book_info`（一次目录请求
/// 顺带拿到章数）；`book_info` 缺失/形状不对只让
/// `book_info` 为 None，章节列表照常交付——补书名失败
/// 不拖垮目录本身。容器容错：`data.book_info` 优先，
/// 其次 `data.book_data`、顶层 `book_info`。
pub fn parse_directory_info(status: u16, body: &[u8]) -> Result<DirectoryInfo, SyncError> {
    let value = parse_body(status, body)?;
    check_business_code(&value)?;
    let data = value.get("data");
    let entries = data
        .and_then(|d| d.get("item_data_list"))
        .and_then(Value::as_array)
        .ok_or_else(|| SyncError::Malformed(String::from("directory: item_data_list missing")))?;
    let mut chapters = Vec::new();
    for (pos, entry) in entries.iter().enumerate() {
        let Some(item_id) = field_string(entry, &["item_id", "id"]) else {
            continue;
        };
        if !valid_id(&item_id) {
            continue;
        }
        chapters.push(ChapterMeta {
            item_id,
            title: field_string(entry, &["title", "chapter_title", "name"]).unwrap_or_default(),
            index: pos as u32,
        });
    }
    let book_info = data
        .and_then(|d| d.get("book_info").or_else(|| d.get("book_data")))
        .or_else(|| value.get("book_info"))
        .and_then(parse_book_info);
    Ok(DirectoryInfo {
        chapters,
        book_info,
    })
}

/// 解析目录响应：只要章节列表时用（[`parse_directory_info`]
/// 的薄封装，旧调用方不改）。
pub fn parse_directory(status: u16, body: &[u8]) -> Result<Vec<ChapterMeta>, SyncError> {
    Ok(parse_directory_info(status, body)?.chapters)
}

/// 未解密正文哨兵：联调实测未带 book_id 时服务端不解密，
/// content="Invalid"、crypt_status=2。单章/批量（对象与
/// 字符串两种条目形态）共用此判定，绝不能把 "Invalid"
/// 当正文落盘。
fn is_undecrypted_sentinel(raw: &str) -> bool {
    raw.trim() == "Invalid"
}

/// 解析单章正文响应。正文容器文档未逐字段声明，按上游
/// 常见形状容错：`data.content` / `data.text` / 顶层
/// `content`；内容可能是 HTML（`<p idx="N">` 段落）或
/// 纯文本，统一切成段落。联调后收紧。
pub fn parse_chapter(
    status: u16,
    body: &[u8],
    book_id: &str,
    item_id: &str,
) -> Result<ChapterContent, SyncError> {
    let value = parse_body(status, body)?;
    check_business_code(&value)?;
    let data = value.get("data").unwrap_or(&value);
    let raw = field_str(data, &["content", "text", "chapter_content"])
        .or_else(|| field_str(&value, &["content", "text"]))
        .ok_or_else(|| SyncError::Malformed(String::from("chapter: content missing")))?;
    // 未解密哨兵与批量同口径：content="Invalid" 不是正文，
    // 按解析失败处理（flow 进失败态可重试），绝不落盘。
    if is_undecrypted_sentinel(raw) {
        return Err(SyncError::Malformed(String::from(
            "chapter: undecrypted content",
        )));
    }
    let title = field_string(data, &["title", "chapter_title", "name"]).unwrap_or_default();
    let paragraphs = html_to_paragraphs(raw);
    if paragraphs.is_empty() {
        return Err(SyncError::Malformed(String::from("chapter: empty content")));
    }
    Ok(ChapterContent {
        book_id: String::from(book_id),
        item_id: String::from(item_id),
        title,
        paragraphs,
    })
}

/// 批量正文响应的条目容器（文档未逐字段声明，容错识别）。
enum BatchContainer<'a> {
    List(&'a Vec<Value>),
    Map(&'a serde_json::Map<String, Value>),
}

/// 在批量响应里找条目容器。**待联调**：docs/API.md 只声明
/// `GET /api/v1/chapters/batch?item_ids=<逗号分隔>`，
/// 响应容器形状未逐字段声明，故按上游常见形状容错：
/// `data` 是数组、`data` 是以 item_id 为键的 map、
/// `data.<容器名>` 是数组或 map（chapters/chapter_list/
/// list/item_data_list/contents）、或顶层同名容器/顶层
/// 数组。map 形态要求至少一个键是合法 id，避免把单章
/// `data:{title,content}` 误认成 map。联调确认真实形状
/// 后收紧（docs/sync-protocol.md 未验证项）。
fn batch_container(value: &Value) -> Option<BatchContainer<'_>> {
    const CONTAINERS: &[&str] = &[
        "chapters",
        "chapter_list",
        "list",
        "item_data_list",
        "contents",
        "data",
    ];
    let roots = [value.get("data"), Some(value)];
    for root in roots.into_iter().flatten() {
        if let Some(arr) = root.as_array() {
            return Some(BatchContainer::List(arr));
        }
        let Some(obj) = root.as_object() else {
            continue;
        };
        for name in CONTAINERS {
            match obj.get(*name) {
                Some(Value::Array(arr)) => return Some(BatchContainer::List(arr)),
                Some(Value::Object(map)) if map.keys().any(|k| valid_id(k)) => {
                    return Some(BatchContainer::Map(map));
                }
                _ => {}
            }
        }
        if obj.keys().any(|k| valid_id(k)) {
            return Some(BatchContainer::Map(obj));
        }
    }
    None
}

/// 从批量响应的一条条目里提取 (item_id, 标题, 段落)。
/// 条目形状容错（待联调）：`{item_id,title,content}`、
/// 嵌套 `{chapter_data|chapter|data:{...}}`、map 值是
/// 正文字符串本身；id/标题/正文字段名与单章解析同口径
/// （content/text/chapter_content，字符串/数字双形态 id）。
/// 条目自带非零 `code`、正文缺失或切段后为空都算「这章
/// 没拿到」返回 None，由调用方回退单拉，不拖垮整批。
fn batch_entry(entry: &Value, key_id: Option<&str>) -> Option<(String, String, Vec<String>)> {
    if let Some(raw) = entry.as_str() {
        // 字符串形态同样防未解密哨兵（按缺章回退单拉）。
        if is_undecrypted_sentinel(raw) {
            return None;
        }
        let item_id = key_id.filter(|id| valid_id(id))?;
        let paragraphs = html_to_paragraphs(raw);
        if paragraphs.is_empty() {
            return None;
        }
        return Some((String::from(item_id), String::new(), paragraphs));
    }
    let inner = ["chapter_data", "chapter", "data"]
        .iter()
        .find_map(|name| entry.get(name).filter(|v| v.is_object()))
        .unwrap_or(entry);
    // 条目级业务码非零 = 这章失败（缺章语义），不是整批失败。
    for obj in [inner, entry] {
        if let Some(code) = obj.get("code").and_then(Value::as_i64) {
            if code != 0 {
                return None;
            }
        }
    }
    let item_id = field_string(inner, &["item_id", "chapter_id", "id"])
        .or_else(|| field_string(entry, &["item_id", "chapter_id", "id"]))
        .or_else(|| key_id.map(String::from))?;
    if !valid_id(&item_id) {
        return None;
    }
    // 正文借用解析，不整段 clone（20 章批量省约 200KB 拷贝）；
    // 数字形态正文不存在于真实响应，field_string 的数字分支在此无用。
    let raw = field_str(inner, &["content", "text", "chapter_content"])
        .or_else(|| field_str(entry, &["content", "text", "chapter_content"]))?;
    // 未解密条目按缺章处理（回退单拉），见
    // is_undecrypted_sentinel。
    if is_undecrypted_sentinel(raw) {
        return None;
    }
    let paragraphs = html_to_paragraphs(raw);
    if paragraphs.is_empty() {
        return None;
    }
    let title = field_string(inner, &["title", "chapter_title", "name"])
        .or_else(|| field_string(entry, &["title", "chapter_title", "name"]))
        .unwrap_or_default();
    Some((item_id, title, paragraphs))
}

/// 解析批量正文响应。返回**成功提取到的章节子集**，按
/// 请求 `item_ids` 的顺序排列（响应顺序不作数）、每个 id
/// 至多一章（重复条目保留首次）、未请求的章忽略。
/// 请求了却没返回/提取失败的章不在结果里——那是「缺章」
/// 不是整批错误，调用方对缺章回退单拉（见 flow 模块）。
/// 只有 HTTP 错误、顶层业务 code 非零、或容器形状完全
/// 不可识别时才返回 Err（整批失败）。
pub fn parse_chapters_batch(
    status: u16,
    body: &[u8],
    book_id: &str,
    item_ids: &[&str],
) -> Result<Vec<ChapterContent>, SyncError> {
    let value = parse_body(status, body)?;
    check_business_code(&value)?;
    let container = batch_container(&value)
        .ok_or_else(|| SyncError::Malformed(String::from("chapters batch: container missing")))?;
    let mut found: alloc::collections::BTreeMap<String, ChapterContent> =
        alloc::collections::BTreeMap::new();
    let mut consider = |entry: &Value, key_id: Option<&str>| {
        if let Some((item_id, title, paragraphs)) = batch_entry(entry, key_id) {
            // 只留请求过的章（顺带给内存封顶：响应里塞再多
            // 无关条目也不进结果），重复 id 保留首次。
            if item_ids.contains(&item_id.as_str()) && !found.contains_key(&item_id) {
                found.insert(
                    item_id.clone(),
                    ChapterContent {
                        book_id: String::from(book_id),
                        item_id,
                        title,
                        paragraphs,
                    },
                );
            }
        }
    };
    match container {
        BatchContainer::List(entries) => {
            for entry in entries {
                consider(entry, None);
            }
        }
        BatchContainer::Map(map) => {
            for (key, entry) in map {
                consider(entry, Some(key));
            }
        }
    }
    let mut chapters = Vec::new();
    for item_id in item_ids {
        if let Some(content) = found.remove(*item_id) {
            chapters.push(content);
        }
    }
    Ok(chapters)
}

/// HTML/纯文本正文 → 段落列表：`<p>`/`<br>` 切段、去其余
/// 标签、解常见实体、去首尾空白、丢空段。手写小解析，
/// 不引 HTML 库（设备端体积）；畸形标签不 panic。
fn html_to_paragraphs(raw: &str) -> Vec<String> {
    // 字节扫描 + 切片拷贝：普通文本整段 slice push_str，
    // 标签名进栈上小数组、实体借用切片，逐 char 与小
    // 分配全免。语义与旧逐 char 实现逐字节一致（含
    // 畸形标签/实体截断等边角），差分测试
    // html_to_paragraphs_matches_reference 锁定。
    // '<'/'&'/'\n' 都是 ASCII，UTF-8 多字节序列的
    // 字节恒 >= 0x80，字节扫描不会切碎字符，切片
    // 边界恒在字符边界上。
    let bytes = raw.as_bytes();
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut run_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                current.push_str(&raw[run_start..i]);
                push_paragraph(&mut paragraphs, &mut current);
                i += 1;
                run_start = i;
            }
            b'<' => {
                current.push_str(&raw[run_start..i]);
                // 收集标签名（字母/数字，至多 8 字节小写），
                // 判断是否切段；与旧实现同口径：'/' 只在
                // 标签名为空时记 closing，其余字节忽略。
                let mut tag = [0u8; 8];
                let mut tag_len = 0usize;
                let mut closing = false;
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] != b'>' {
                    let tc = bytes[j];
                    if tc == b'/' && tag_len == 0 {
                        closing = true;
                    } else if tc.is_ascii_alphanumeric() && tag_len < 8 {
                        tag[tag_len] = tc.to_ascii_lowercase();
                        tag_len += 1;
                    }
                    j += 1;
                }
                if j < bytes.len() {
                    j += 1; // 吞掉 '>'
                }
                let tag = &tag[..tag_len];
                if (tag == b"p" && closing) || tag == b"br" {
                    push_paragraph(&mut paragraphs, &mut current);
                }
                i = j;
                run_start = i;
            }
            b'&' => {
                current.push_str(&raw[run_start..i]);
                // 实体消费口径与旧实现一致：逐 char 收集，
                // 遇 ';' 结束；收集长度（字节）超过 8 后
                // 再来一个 char 就截断且该 char 被吞掉；
                // EOF 未闭合也按收集到的内容判定。
                let entity_start = i + 1;
                let mut entity_end = entity_start;
                let mut j = entity_start;
                for ec in raw[entity_start..].chars() {
                    if ec == ';' {
                        j += 1;
                        break;
                    }
                    if entity_end - entity_start > 8 {
                        j += ec.len_utf8();
                        break;
                    }
                    entity_end += ec.len_utf8();
                    j = entity_end;
                }
                match &raw[entity_start..entity_end] {
                    "amp" => current.push('&'),
                    "lt" => current.push('<'),
                    "gt" => current.push('>'),
                    "quot" => current.push('"'),
                    "apos" | "#39" => current.push('\''),
                    "nbsp" => current.push(' '),
                    entity => {
                        current.push('&');
                        current.push_str(entity);
                        current.push(';');
                    }
                }
                i = j;
                run_start = i;
            }
            _ => i += 1,
        }
    }
    current.push_str(&raw[run_start..]);
    push_paragraph(&mut paragraphs, &mut current);
    paragraphs
}

fn push_paragraph(paragraphs: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        paragraphs.push(String::from(trimmed));
    }
    current.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SyncConfig {
        SyncConfig::new("192.168.1.10:18921", "fqtest").unwrap()
    }

    #[test]
    fn config_normalizes_address_and_redacts_token() {
        let cfg = config();
        assert_eq!(cfg.base_url(), "http://192.168.1.10:18921");
        let cfg2 = SyncConfig::new(" https://example.com:18921/ ", " tok ").unwrap();
        assert_eq!(cfg2.base_url(), "https://example.com:18921");
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("fqtest"), "token leaked: {debug}");
        assert_eq!(SyncConfig::new("", "x"), Err(ConfigError::EmptyAddress));
        assert_eq!(
            SyncConfig::new("ftp://host", "x"),
            Err(ConfigError::UnsupportedScheme)
        );
        assert_eq!(
            SyncConfig::new("host", "a b"),
            Err(ConfigError::TokenHasSpace)
        );
    }

    #[test]
    fn shelf_request_matches_documented_contract() {
        let req = config().shelf_request();
        assert_eq!(req.method, HttpMethod::Post);
        assert_eq!(
            req.url,
            "http://192.168.1.10:18921/api/v1/account/fanqie/library"
        );
        assert!(req.account);
        assert!(req.paced, "account 请求必须节流");
        // 目录请求同样节流（补书名逐本查不能连打），
        // 正文批量不节流（一键更新下载节奏）。
        assert!(config().directory_request("111").unwrap().paced);
        assert!(!config().directory_request("111").unwrap().account);
        assert!(
            !config()
                .chapters_batch_request("111", &["9001"])
                .unwrap()
                .paced
        );
        assert!(req
            .headers
            .contains(&("Authorization".into(), "Bearer fqtest".into())));
        let body: Value = serde_json::from_slice(req.body.as_ref().unwrap()).unwrap();
        // cookie 必须省略（设备端不持有番茄凭证），未知字段
        // 会被服务端拒绝，所以 body 只能有 resource。
        assert_eq!(body, serde_json::json!({"resource": "shelf_list"}));
    }

    #[test]
    fn invalid_ids_never_become_requests() {
        let cfg = config();
        assert_eq!(cfg.directory_request("12a"), Err(SyncError::InvalidId));
        assert_eq!(cfg.directory_request("0"), Err(SyncError::InvalidId));
        assert_eq!(cfg.chapter_request("1", ""), Err(SyncError::InvalidId));
    }

    #[test]
    fn parse_shelf_tolerates_containers_and_nesting() {
        // 按文档包装结构构造的 mock（payload 内层未联调，
        // 故测容错路径而不是假定单一形状）。
        let body = r#"{"resource":"shelf_list","device_id":"d1","upstream_status":200,
            "payload":{"code":0,"data":{"book_shelf_info":[
                {"book_id":"111","book_name":"书一","author":"作者甲"},
                {"book_data":{"book_id":222,"title":"书二"}},
                {"book_id":"bad","book_name":"跳过"}
            ]}}}"#
            .as_bytes();
        let books = parse_shelf(200, body).unwrap();
        assert_eq!(books.len(), 2);
        assert_eq!(books[0].title, "书一");
        assert_eq!(books[1].book_id, "222");
    }

    #[test]
    fn parse_shelf_surfaces_wrapper_error() {
        let body = r#"{"resource":"shelf_list","device_id":"d1","upstream_status":0,
            "payload":null,"error":"cookie expired"}"#
            .as_bytes();
        match parse_shelf(200, body) {
            Err(SyncError::Business { message, .. }) => assert_eq!(message, "cookie expired"),
            other => panic!("expected business error, got {other:?}"),
        }
    }

    #[test]
    fn parse_progress_list_mixed_string_and_number_fields() {
        let body = r#"{"resource":"progress_list","device_id":"d1","upstream_status":200,
            "payload":{"code":0,"data":[
                {"book_id":"111","item_id":"9001","index":"12","read_progress":340,
                 "read_timestamp":"1766000000","genre_type":"0"}
            ]}}"#
            .as_bytes();
        let rows = parse_progress_list(200, body).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].index, 12);
        assert_eq!(rows[0].read_progress, Some(340));
        assert_eq!(rows[0].genre_type, Some(0));
        assert_eq!(rows[0].read_timestamp, 1_766_000_000);
    }

    #[test]
    fn parse_directory_documented_shape() {
        let body = r#"{"code":0,"data":{"item_data_list":[
            {"item_id":"9001","title":"第一章","version":"3"},
            {"item_id":"9002","title":"第二章","version":"3"}
        ]}}"#
            .as_bytes();
        let chapters = parse_directory(200, body).unwrap();
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[1].index, 1);
        // 无 book_info 时完整版照常给章节、book_info 为 None
        // （补书名失败不拖垮目录）。
        let info = parse_directory_info(200, body).unwrap();
        assert_eq!(info.chapters.len(), 2);
        assert_eq!(info.book_info, None);
    }

    #[test]
    fn parse_shelf_real_shape_has_no_title_but_keeps_counts() {
        // 2026-12-26 真实联调形状：payload.data.
        // book_shelf_info_all[]，条目只有 book_id/
        // serial_count/genre_type（字符串数字），无书名作者。
        let body = r#"{"resource":"shelf_list","device_id":"d","upstream_status":200,
            "payload":{"code":0,"data":{"book_shelf_info_all":[
                {"book_id":"7123456789012345678","serial_count":"1200","genre_type":"1"},
                {"book_id":"222","serial_count":34,"genre_type":0}
            ]}}}"#
            .as_bytes();
        let books = parse_shelf(200, body).unwrap();
        assert_eq!(books.len(), 2);
        assert!(books[0].needs_title());
        assert_eq!(books[0].display_title(), "（书名待补）7123456789012345678");
        assert_eq!(books[0].chapter_count, Some(1200));
        assert_eq!(books[0].genre_type, Some(1));
        assert_eq!(books[1].chapter_count, Some(34));
        assert_eq!(books[1].genre_type, Some(0));
    }

    #[test]
    fn parse_directory_info_extracts_book_info() {
        // 目录 book_info 补书名/作者（字段名与搜索联调同
        // 口径：book_name/author/word_number/serial_count
        // 字符串形态）；章节列表同一次请求顺带拿到。
        let body = r#"{"code":0,"data":{
            "book_info":{"book_id":"111","book_name":"剑来","author":"烽火戏诸侯",
                         "word_number":"9000000","content_chapter_number":"1200"},
            "item_data_list":[
                {"item_id":"9001","title":"第一章"},
                {"item_id":"9002","title":"第二章"}
            ]}}"#
            .as_bytes();
        let info = parse_directory_info(200, body).unwrap();
        assert_eq!(info.chapters.len(), 2);
        let book_info = info.book_info.unwrap();
        assert_eq!(book_info.title.as_deref(), Some("剑来"));
        assert_eq!(book_info.author.as_deref(), Some("烽火戏诸侯"));
        assert_eq!(book_info.word_count, Some(9_000_000));
        assert_eq!(book_info.chapter_count, Some(1200));

        // book_data 数组形态（搜索联调形状）也认。
        let body = r#"{"code":0,"data":{
            "book_data":[{"book_id":"111","book_name":"剑来","author":"烽火戏诸侯"}],
            "item_data_list":[{"item_id":"9001","title":"第一章"}]}}"#
            .as_bytes();
        let info = parse_directory_info(200, body).unwrap();
        assert_eq!(info.book_info.unwrap().title.as_deref(), Some("剑来"));
    }

    #[test]
    fn apply_directory_fills_title_author_and_chapter_count() {
        let mut book = ShelfBook {
            book_id: "111".into(),
            title: String::new(),
            author: String::new(),
            chapter_count: Some(1199),
            genre_type: Some(1),
        };
        let directory = DirectoryInfo {
            chapters: vec![
                ChapterMeta {
                    item_id: "9001".into(),
                    title: "第一章".into(),
                    index: 0,
                },
                ChapterMeta {
                    item_id: "9002".into(),
                    title: "第二章".into(),
                    index: 1,
                },
            ],
            book_info: Some(BookInfo {
                book_id: Some("111".into()),
                title: Some("剑来".into()),
                author: Some("烽火戏诸侯".into()),
                word_count: None,
                chapter_count: Some(1200),
            }),
        };
        assert!(book.apply_directory(&directory));
        assert_eq!(book.title, "剑来");
        assert_eq!(book.author, "烽火戏诸侯");
        // 章数以目录实际长度为准刷新（一次请求顺带章数）。
        assert_eq!(book.chapter_count, Some(2));
        assert_eq!(book.display_title(), "剑来");

        // 串书的 book_info（book_id 不一致）整份拒绝，
        // 已知书名也不被覆盖。
        let wrong = BookInfo {
            book_id: Some("999".into()),
            title: Some("别人的书".into()),
            author: Some("别人".into()),
            ..BookInfo::default()
        };
        assert!(!book.apply_book_info(&wrong));
        assert_eq!(book.title, "剑来");
    }

    #[test]
    fn merge_shelf_into_local_persists_titles_without_clobbering() {
        use reader_core::shelf::{LocalBook, Shelf};
        let mut local = Shelf::new();
        // 本地已有：搜索加入、已下载 5 章、书名已知。
        let mut known = LocalBook::new("111".into(), "剑来".into());
        known.local_latest_chapter = 5;
        local.add(known);
        // 本地已有但缺书名（上次同步补齐失败）。
        local.add(LocalBook::new("222".into(), String::new()));
        // 本地独有（搜索加入、账号书架没有）：合并不能删。
        local.add(LocalBook::new("333".into(), "本地独有".into()));

        let remote = vec![
            ShelfBook {
                book_id: "111".into(),
                title: "剑来（目录名）".into(),
                author: "烽火戏诸侯".into(),
                chapter_count: Some(1200),
                genre_type: Some(1),
            },
            ShelfBook {
                book_id: "222".into(),
                title: "雾桥夜话集".into(),
                author: "林晚舟".into(),
                chapter_count: Some(34),
                genre_type: Some(1),
            },
            ShelfBook {
                book_id: "444".into(),
                title: String::new(),
                author: String::new(),
                chapter_count: Some(7),
                genre_type: None,
            },
        ];
        let stats = merge_shelf_into_local(&mut local, &remote);
        assert_eq!(stats.added, 1);
        assert_eq!(stats.titles_filled, 1);
        assert!(stats.changed);
        // 已知书名不覆盖、已下载进度不动、远端章数刷新。
        let book = local.get("111").unwrap();
        assert_eq!(book.title, "剑来");
        assert_eq!(book.local_latest_chapter, 5);
        assert_eq!(book.remote_latest_chapter, Some(1200));
        assert_eq!(book.author.as_deref(), Some("烽火戏诸侯"));
        // 缺书名的被补齐；新书加入（书名仍缺则显示回退）；
        // 本地独有书保留。
        assert_eq!(local.get("222").unwrap().title, "雾桥夜话集");
        assert_eq!(local.get("444").unwrap().display_title(), "（书名待补）444");
        assert!(local.contains("333"));
        assert_eq!(local.len(), 4);
        // 补齐结果进 TF 索引格式、重启读回仍在（持久化）。
        let parsed = Shelf::parse_index(&local.to_index_string());
        assert_eq!(parsed.shelf.get("222").unwrap().title, "雾桥夜话集");
        assert_eq!(
            parsed.shelf.get("222").unwrap().author.as_deref(),
            Some("林晚舟")
        );
        // 再合并同一份：无变化（下次同步不重复写索引）。
        let stats = merge_shelf_into_local(&mut local, &remote);
        assert!(!stats.changed);
        assert_eq!(stats.added, 0);
        assert_eq!(stats.titles_filled, 0);
    }

    #[test]
    fn shelf_book_old_cache_json_defaults_new_fields() {
        // 旧版离线缓存 JSON 无 chapter_count/genre_type，
        // 反序列化必须兼容（缺省 None），不能整缓存报废。
        let book: ShelfBook =
            serde_json::from_str(r#"{"book_id":"111","title":"书一","author":"甲"}"#).unwrap();
        assert_eq!(book.chapter_count, None);
        assert_eq!(book.genre_type, None);
    }

    #[test]
    fn business_code_and_http_errors_are_distinct() {
        let body = r#"{"code":110,"message":"empty"}"#.as_bytes();
        assert!(matches!(
            parse_directory(200, body),
            Err(SyncError::Business { code: 110, .. })
        ));
        assert_eq!(parse_directory(401, b"{}"), Err(SyncError::Unauthorized));
        assert_eq!(parse_directory(403, b"{}"), Err(SyncError::AccountDisabled));
        assert_eq!(parse_directory(429, b"{}"), Err(SyncError::RateLimited));
        assert_eq!(
            parse_directory(500, b"{}"),
            Err(SyncError::Http { status: 500 })
        );
    }

    #[test]
    fn parse_chapter_strips_html_into_paragraphs() {
        let body = r#"{"code":0,"data":{"title":"第一章","content":"<p idx=\"0\">他说&amp;她笑。</p><p idx=\"1\">第二段<br>换行。</p>"}}"#.as_bytes();
        let chapter = parse_chapter(200, body, "111", "9001").unwrap();
        assert_eq!(chapter.title, "第一章");
        assert_eq!(chapter.paragraphs, vec!["他说&她笑。", "第二段", "换行。"]);
    }

    #[test]
    fn parse_chapter_rejects_undecrypted_sentinel() {
        // 单章同样防未解密哨兵：content="Invalid" 不是
        // 正文，解析失败（可重试），不能当一章落盘。
        for body in [
            r#"{"code":0,"data":{"title":"第一章","content":"Invalid","crypt_status":2}}"#
                .as_bytes(),
            br#"{"code":0,"data":{"content":" Invalid "}}"#.as_slice(),
            br#"{"code":0,"content":"Invalid"}"#.as_slice(),
        ] {
            assert!(
                matches!(
                    parse_chapter(200, body, "111", "9001"),
                    Err(SyncError::Malformed(_))
                ),
                "body={}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn search_request_encodes_query_and_pins_novel_tab() {
        let req = config().search_request(" 斗破 苍穹+1 ").unwrap();
        assert_eq!(req.method, HttpMethod::Get);
        assert!(!req.account);
        assert!(req.body.is_none());
        // 中文 UTF-8 percent-encode、空格 %20、+ 编码不裸奔。
        assert_eq!(
            req.url,
            "http://192.168.1.10:18921/api/v1/search?query=\
             %E6%96%97%E7%A0%B4%20%E8%8B%8D%E7%A9%B9%2B1&tab_type=3"
        );
        assert_eq!(config().search_request("   "), Err(SyncError::InvalidQuery));
        assert_eq!(
            config().search_request("a\tb"),
            Err(SyncError::InvalidQuery)
        );
        let long = "书".repeat(MAX_SEARCH_QUERY_CHARS + 1);
        assert_eq!(config().search_request(&long), Err(SyncError::InvalidQuery));
        // unreserved 原样保留。
        assert_eq!(percent_encode("Az09-._~"), "Az09-._~");
    }

    #[test]
    fn parse_search_only_novel_tab_and_tolerates_fields() {
        // mock 按文档容器构造：search_tabs[].data[].book_data，
        // 混入短剧 tab（tab_type=1）与无 tab_type 的 tab，
        // 都必须被忽略；字段名/形态逐条换着测容错。
        let body = r#"{"code":0,"data":{"search_tabs":[
            {"tab_type":1,"data":[{"book_data":{"book_id":"999","book_name":"短剧不碰"}}]},
            {"data":[{"book_data":{"book_id":"888","book_name":"无 tab 类型忽略"}}]},
            {"tab_type":"3","data":[
                {"book_data":{"book_id":"111","book_name":"书一","author":"作者甲",
                              "word_count":"1,234,567","chapter_count":320}},
                {"book_data":{"book_id":222,"title":"书二","author_name":"作者乙",
                              "word_number":88000,"serial_count":"45"}},
                {"book_data":{"book_id":"333","name":"书三"}},
                {"book_data":{"book_id":"111","book_name":"重复去重"}},
                {"book_data":{"book_id":"bad","book_name":"跳过"}},
                {"book_data":{"book_name":"无 id 跳过"}}
            ]}
        ]}}"#
            .as_bytes();
        let hits = parse_search(200, body).unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].title, "书一");
        assert_eq!(hits[0].author.as_deref(), Some("作者甲"));
        assert_eq!(hits[0].word_count, Some(1_234_567));
        assert_eq!(hits[0].chapter_count, Some(320));
        assert_eq!(hits[1].book_id, "222");
        assert_eq!(hits[1].word_count, Some(88_000));
        assert_eq!(hits[1].chapter_count, Some(45));
        // 缺字段为 None，不编造。
        assert_eq!(hits[2].author, None);
        assert_eq!(hits[2].word_count, None);
        assert_eq!(hits[2].chapter_count, None);
        // 转本地书架：未下载、远端章数取搜索值。
        let local = hits[0].to_local_book();
        assert_eq!(local.local_latest_chapter, 0);
        assert_eq!(local.remote_latest_chapter, Some(320));
        assert_eq!(hits[2].to_local_book().remote_latest_chapter, None);
    }

    #[test]
    fn parse_search_real_shape_book_data_array() {
        // 2026-12-26 真实服务联调形状：search_tabs 在顶层，
        // book_data 是数组、book_data[0] 含 book_name/author/
        // word_number/serial_count（全字符串）。
        let body = r#"{"code":0,"search_tabs":[
            {"tab_type":1,"data":[{"book_id":"999","book_data":[{"book_id":"999","book_name":"短剧不碰"}]}]},
            {"tab_type":3,"data":[
                {"book_id":"111","book_data":[{"book_id":"111","book_name":"剑来，给我斩开这方天地",
                    "author":"不二的神","word_number":"1234567","serial_count":"582"}]}
            ]}
        ]}"#
            .as_bytes();
        let hits = parse_search(200, body).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "剑来，给我斩开这方天地");
        assert_eq!(hits[0].author.as_deref(), Some("不二的神"));
        assert_eq!(hits[0].word_count, Some(1_234_567));
        assert_eq!(hits[0].chapter_count, Some(582));
    }

    #[test]
    fn parse_shelf_real_shape_book_shelf_info_all() {
        // 2026-12-26 真实服务联调形状：payload.data.
        // book_shelf_info_all[]，条目无书名/作者。
        let body = r#"{"code":0,"resource":"shelf_list","upstream_status":200,
            "payload":{"code":0,"data":{"book_shelf_info_all":[
                {"book_id":"111","serial_count":"582","genre_type":"0"},
                {"book_id":"222","serial_count":"45","genre_type":"0"}
            ],"is_all":true,"limit":2000}}}"#
            .as_bytes();
        let books = parse_shelf(200, body).unwrap();
        assert_eq!(books.len(), 2);
        assert_eq!(books[0].book_id, "111");
        assert_eq!(books[0].title, "");
        assert_eq!(books[0].author, "");
    }

    #[test]
    fn parse_search_empty_and_error_shapes() {
        // 小说 tab 无结果是空列表，不是错误。
        let body = r#"{"code":0,"data":{"search_tabs":[{"tab_type":3,"data":[]}]}}"#.as_bytes();
        assert_eq!(parse_search(200, body), Ok(Vec::new()));
        // 容器缺失是 Malformed；业务码/HTTP 错误照常区分。
        assert!(matches!(
            parse_search(200, br#"{"code":0,"data":{}}"#),
            Err(SyncError::Malformed(_))
        ));
        assert!(matches!(
            parse_search(200, br#"{"code":110,"message":"empty"}"#),
            Err(SyncError::Business { code: 110, .. })
        ));
        assert_eq!(parse_search(401, b"{}"), Err(SyncError::Unauthorized));
    }

    #[test]
    fn chapters_batch_request_shape_and_limits() {
        let req = config()
            .chapters_batch_request("777", &["9001", "9002", "9003"])
            .unwrap();
        assert_eq!(req.method, HttpMethod::Get);
        assert!(!req.account);
        assert!(req.body.is_none());
        // 联调实测形状：item_ids 逗号分隔且必带 book_id
        // （不带则服务端不解密、content="Invalid"）。
        assert_eq!(
            req.url,
            "http://192.168.1.10:18921/api/v1/chapters/batch?item_ids=9001,9002,9003&book_id=777"
        );
        assert!(req
            .headers
            .contains(&("Authorization".into(), "Bearer fqtest".into())));
        // 空批/超批大小/不合法 id 本地拒绝，不发请求。
        assert_eq!(
            config().chapters_batch_request("777", &[]),
            Err(SyncError::InvalidBatch)
        );
        let full: Vec<String> = (0..CHAPTER_BATCH_SIZE)
            .map(|i| format!("{}", 9001 + i))
            .collect();
        let full_refs: Vec<&str> = full.iter().map(String::as_str).collect();
        assert!(config().chapters_batch_request("777", &full_refs).is_ok());
        let mut over = full_refs.clone();
        over.push("9999");
        assert_eq!(
            config().chapters_batch_request("777", &over),
            Err(SyncError::InvalidBatch)
        );
        assert_eq!(
            config().chapters_batch_request("777", &["9001", "12a"]),
            Err(SyncError::InvalidId)
        );
        assert_eq!(
            config().chapters_batch_request("777", &["0"]),
            Err(SyncError::InvalidId)
        );
    }

    #[test]
    fn parse_chapters_batch_array_shape_requested_order() {
        // data 数组形态（待联调容错之一）：响应乱序、混入
        // 未请求章与重复条目，结果按请求顺序、去重、只留
        // 请求过的；缺的 9003 不在结果里（缺章语义）。
        let body = r#"{"code":0,"data":[
            {"item_id":"9002","title":"第二章","content":"<p>乙</p>"},
            {"item_id":"7777","title":"没请求的","content":"<p>丙</p>"},
            {"item_id":9001,"chapter_title":"第一章","text":"<p>甲</p>"},
            {"item_id":"9002","title":"重复","content":"<p>重复内容</p>"}
        ]}"#
        .as_bytes();
        let chapters = parse_chapters_batch(200, body, "111", &["9001", "9002", "9003"]).unwrap();
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].item_id, "9001");
        assert_eq!(chapters[0].book_id, "111");
        assert_eq!(chapters[0].paragraphs, vec!["甲"]);
        assert_eq!(chapters[1].item_id, "9002");
        assert_eq!(chapters[1].title, "第二章");
        assert_eq!(chapters[1].paragraphs, vec!["乙"]);
    }

    #[test]
    fn parse_chapters_batch_map_and_nested_shapes() {
        // data 以 item_id 为键的 map：值可以是对象、嵌套
        // chapter_data、或正文字符串本身。
        let body = r#"{"code":0,"data":{
            "9001":{"title":"第一章","content":"<p>甲</p>"},
            "9002":{"chapter_data":{"title":"第二章","chapter_content":"<p>乙</p>"}},
            "9003":"<p>丙</p><p>丁</p>"
        }}"#
        .as_bytes();
        let chapters = parse_chapters_batch(200, body, "111", &["9001", "9002", "9003"]).unwrap();
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[1].title, "第二章");
        assert_eq!(chapters[2].title, "");
        assert_eq!(chapters[2].paragraphs, vec!["丙", "丁"]);

        // data.<容器名> 数组形态。
        let body = r#"{"code":0,"data":{"chapters":[
            {"chapter_id":"9001","content":"正文一"}
        ]}}"#
            .as_bytes();
        let chapters = parse_chapters_batch(200, body, "111", &["9001"]).unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].paragraphs, vec!["正文一"]);
    }

    #[test]
    fn parse_chapters_batch_real_shape_and_invalid_guard() {
        // 2026-12-26 联调实测：带 book_id 时
        // data{item_id:{content,title}} 解密正文；
        // 不带时 content="Invalid"、crypt_status=2，
        // 必须按缺章处理、不能当正文。
        let body = r#"{"code":0,"data":{
            "9001":{"content":"<p>甲</p>","title":"第一章"},
            "9002":{"content":"Invalid","crypt_status":2,"title":"第二章"}
        }}"#
        .as_bytes();
        let chapters = parse_chapters_batch(200, body, "111", &["9001", "9002"]).unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].item_id, "9001");
        assert_eq!(chapters[0].title, "第一章");

        // 字符串形态条目同样防哨兵：值就是 "Invalid" 时
        // 按缺章处理，不把哨兵当正文。
        let body = r#"{"code":0,"data":{
            "9001":"<p>甲</p>",
            "9002":"Invalid",
            "9003":" Invalid "
        }}"#
        .as_bytes();
        let chapters = parse_chapters_batch(200, body, "111", &["9001", "9002", "9003"]).unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].item_id, "9001");
        assert_eq!(chapters[0].paragraphs, vec!["甲"]);
    }

    #[test]
    fn parse_chapters_batch_missing_and_failed_entries() {
        // 条目级非零 code / 空正文 = 缺章（不在结果里），
        // 不是整批错误；容器可识别但一章都没提取到返回空。
        let body = r#"{"code":0,"data":[
            {"item_id":"9001","code":100103,"content":"<p>甲</p>"},
            {"item_id":"9002","content":""},
            {"item_id":"9003","content":"<p>丙</p>"}
        ]}"#
        .as_bytes();
        let chapters = parse_chapters_batch(200, body, "111", &["9001", "9002", "9003"]).unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].item_id, "9003");

        let empty = br#"{"code":0,"data":[]}"#;
        assert_eq!(
            parse_chapters_batch(200, empty, "111", &["9001"]),
            Ok(Vec::new())
        );
        // 容器不可识别 / 顶层业务码 / HTTP 错误 = 整批失败。
        assert!(matches!(
            parse_chapters_batch(200, br#"{"code":0,"data":"nope"}"#, "111", &["9001"]),
            Err(SyncError::Malformed(_))
        ));
        assert!(matches!(
            parse_chapters_batch(200, br#"{"code":110,"message":"empty"}"#, "111", &["9001"]),
            Err(SyncError::Business { code: 110, .. })
        ));
        assert_eq!(
            parse_chapters_batch(401, b"{}", "111", &["9001"]),
            Err(SyncError::Unauthorized)
        );
        assert_eq!(
            parse_chapters_batch(500, b"{}", "111", &["9001"]),
            Err(SyncError::Http { status: 500 })
        );
    }

    /// 旧逐 char 实现原样保留作差分 reference：字节扫描
    /// 版输出必须与它逐字节一致（含畸形标签/实体截断）。
    fn html_to_paragraphs_reference(raw: &str) -> Vec<String> {
        let mut paragraphs = Vec::new();
        let mut current = String::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '<' => {
                    let mut tag = String::new();
                    let mut closing = false;
                    for tc in chars.by_ref() {
                        if tc == '>' {
                            break;
                        }
                        if tc == '/' && tag.is_empty() {
                            closing = true;
                        } else if tc.is_ascii_alphanumeric() && tag.len() < 8 {
                            tag.push(tc.to_ascii_lowercase());
                        }
                    }
                    if (tag == "p" && closing) || tag == "br" {
                        push_paragraph(&mut paragraphs, &mut current);
                    }
                }
                '&' => {
                    let mut entity = String::new();
                    for ec in chars.by_ref() {
                        if ec == ';' || entity.len() > 8 {
                            break;
                        }
                        entity.push(ec);
                    }
                    match entity.as_str() {
                        "amp" => current.push('&'),
                        "lt" => current.push('<'),
                        "gt" => current.push('>'),
                        "quot" => current.push('"'),
                        "apos" | "#39" => current.push('\''),
                        "nbsp" => current.push(' '),
                        _ => {
                            current.push('&');
                            current.push_str(&entity);
                            current.push(';');
                        }
                    }
                }
                '\n' => push_paragraph(&mut paragraphs, &mut current),
                _ => current.push(c),
            }
        }
        push_paragraph(&mut paragraphs, &mut current);
        paragraphs
    }

    #[test]
    fn html_to_paragraphs_matches_reference() {
        // 固定边角语料 + 确定性伪随机片段组合（LCG，
        // 无外部依赖）：畸形标签、实体截断/未闭合、
        // 多字节实体、空白修剪全覆盖。
        let fragments = [
            "<p>",
            "</p>",
            "<p idx=\"3\">",
            "</P >",
            "<P>",
            "<br>",
            "<br/>",
            "</br>",
            "<div class=\"x\">",
            "</div>",
            "<p",
            "</",
            "<>",
            "</>",
            "<123456789>",
            "<p/>",
            "a<b",
            "&amp;",
            "&amp",
            "&lt;",
            "&gt;",
            "&quot;",
            "&apos;",
            "&#39;",
            "&nbsp;",
            "&unknown;",
            "&abcdefghij;",
            "&abcdefghijk",
            "&;",
            "&",
            "中文正文",
            "  ",
            "\n",
            "\r\n",
            "\u{3000}",
            "他说：",
            "&中文中文中文;",
            "&中文字超过八个字节;",
            "😀",
            "<span>字</span>",
            "第一段。",
            "\t",
            "&ampx;",
            "< p>",
            "</ p>",
            "<bR>",
            "尾巴",
        ];
        let mut cases: Vec<String> = fragments.iter().map(|f| String::from(*f)).collect();
        cases.push(String::new());
        cases.push(String::from("<p>第一段&amp;第二段</p><p>第三段</p>"));
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..3000 {
            let count = 1 + (next() % 8) as usize;
            let mut case = String::new();
            for _ in 0..count {
                case.push_str(fragments[(next() as usize) % fragments.len()]);
            }
            cases.push(case);
        }
        for case in &cases {
            assert_eq!(
                html_to_paragraphs(case),
                html_to_paragraphs_reference(case),
                "mismatch on {case:?}"
            );
        }
    }

    #[test]
    fn token_keyboard_is_masked_and_validated() {
        let kb = token_keyboard(Some("fqtest"));
        assert!(kb.masked());
        assert_eq!(validate_token(" abc "), Ok(String::from("abc")));
        assert_eq!(validate_token("  "), Err(TokenError::Empty));
        assert_eq!(validate_token("a\tb"), Err(TokenError::HasSpace));
    }
}
