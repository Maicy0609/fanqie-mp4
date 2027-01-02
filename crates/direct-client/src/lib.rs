//! `direct-client` — 板载直连模式纯逻辑层。
//!
//! 不经自托管后端，板子自己直连番茄上游，只做小说
//! **搜索 + 目录 + 正文**三件套（Maicy 2026-01-02 定：
//! 先模拟器跑通）。短剧/视频/漫画/段评/账号一律不碰，
//! 不存番茄账号 Cookie，免费章靠单设备签名。
//!
//! # 分工（同步阻塞，无运行时）
//!
//! - 本 crate：签名（Argus/Ladon/Gorgon，移植自
//!   fanqie-api-collection fqapi-core，GPL-3.0 同许可）、
//!   单设备注册、请求配方、响应解析（复用 sync-client
//!   的上游形状解析器）、章节 AES 解密。无网络、无时钟、
//!   无随机源——时钟/熵由调用方注入，host 可完整单测。
//! - 固件层：esp-idf-svc 阻塞 HTTP + mbedTLS 执行
//!   [`HttpRequest`]，esp_random 填熵，身份存 NVS。
//! - QEMU：mock 传输注入录制形状响应，跑通
//!   搜索→目录→正文解密全链（QEMU 无 Wi-Fi，如实标注）。
//!
//! # 风控口径
//!
//! 手动触发才联网；串行请求；401/403/429 立即停损不
//! 重试；参数与服务端现行配方一致、id 数值合法有界
//! 先校验再发。真实上游未验证项见 docs/direct-mode.md。

#![no_std]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod crypto;
mod device;
pub mod sign;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde_json::Value;
use sync_client::{parse_directory_info, parse_search, ChapterContent, ChapterMeta, SearchHit};

pub use device::{register_device, DeviceIdentity, RegisterEntropy};
pub use sign::{SignEntropy, Signer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectError {
    /// 参数不合规（id 非数字/超界、query 超长），未发出。
    InvalidParam(String),
    /// 传输层失败（固件 HTTP 错误文案）。
    Transport(String),
    /// HTTP 非 200。
    HttpStatus(u16),
    /// 401/403/429 停损。
    StopLoss(u16),
    /// 响应形状不对。
    Malformed(String),
    /// 解密失败。
    Crypto(String),
}

impl DirectError {
    pub fn message(&self) -> String {
        match self {
            DirectError::InvalidParam(m) => format!("参数不合法：{m}"),
            DirectError::Transport(m) => m.clone(),
            DirectError::HttpStatus(s) => format!("直连失败：HTTP {s}"),
            DirectError::StopLoss(s) => format!("直连被上游拒绝（HTTP {s}），已停损"),
            DirectError::Malformed(m) => format!("直连响应异常：{m}"),
            DirectError::Crypto(m) => format!("直连解密失败：{m}"),
        }
    }
}

pub fn check_status(status: u16) -> Result<(), DirectError> {
    match status {
        200 => Ok(()),
        401 | 403 | 429 => Err(DirectError::StopLoss(status)),
        s => Err(DirectError::HttpStatus(s)),
    }
}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// 同步阻塞传输抽象：固件用 esp-idf-svc 实现，QEMU/host
/// 用 mock 实现。实现方负责超时与响应体上限。
pub trait BlockingTransport {
    fn execute(&mut self, request: &HttpRequest) -> Result<HttpResponse, DirectError>;
}

const HOST_FQNOVEL: &str = "https://api5-normal-sinfonlineb.fqnovel.com";
const HOST_FQNOVELC: &str = "https://api5-normal-sinfonlinec.fqnovel.com";
const UA_DRAGON: &str = "com.dragon.read";
const UA_ANDROID_BROWSER: &str = "Mozilla/5.0 (Linux; Android 13)";

/// 搜索配方（reading tab，与服务端 search_reading 一致）。
const SEARCH_SUFFIX: &str = "&tab_name=store&pad_column_cover=0&is_first_enter_search=false&iid={install_id}&device_id={device_id}&ac=wifi&channel=xiaomi_1967_64&aid=1967&app_name=novelapp&version_code=65132&version_name=6.5.1.32&device_platform=android&os=android&ssmix=a&device_type=FRD-AL10&device_brand=honor&language=zh&os_api=28&os_version=9&manifest_version_code=65132&resolution=1080%2A1920&dpi=480&update_version_code=65132&pv_player=65132&gender=2&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&host_abi=arm64-v8a&dragon_device_type=phone&rom_version=FRD-AL10%2B8.0.0.556%28C00%29&compliance_status=0";
/// 目录配方（与服务端 directory reading 一致）。
const DIRECTORY_SUFFIX: &str = "&book_info_md5=&need_version=true&device_id={device_id}&ac=wifi&channel=xiaomi_1967_64&aid=1967&app_name=novelapp&version_code=65132&version_name=6.5.1.32&device_platform=android&os=android&ssmix=a&device_type=FRD-AL10&device_brand=honor&language=zh&os_api=28&os_version=9&manifest_version_code=65132&resolution=1080*1920&dpi=480&update_version_code=65132&pv_player=65132&=&need_personal_recommend=1&player_so_load=1&is_android_pad_screen=0&host_abi=arm64-v8a&dragon_device_type=phone&rom_version=FRD-AL10+8.0.0.556%28C00%29&compliance_status=0";
/// 正文配方（aid=8662 章节信封，与服务端 CHAPTER_BAG 一致）。
const CHAPTER_BAG: &str = "iid={install_id}&device_id={device_id}&ac=wifi&channel=vivo_8662_64&aid=8662&app_name=novelread&version_code=74532&version_name=7.4.5.32&device_platform=android&os=android&ssmix=a&device_type=P30&device_brand=Huawei&language=zh&os_api=30&os_version=12&manifest_version_code=74532&resolution=1280*720&dpi=240&update_version_code=74532&host_abi=armeabi-v7a&cdid={cdid}&openudid={openudid}";

pub const MAX_QUERY_CHARS: usize = 64;

fn fill(template: &str, id: &DeviceIdentity) -> String {
    template
        .replace("{device_id}", &id.device_id)
        .replace("{install_id}", &id.install_id)
        .replace("{openudid}", &id.openudid)
        .replace("{cdid}", &id.cdid)
}

fn require_id(name: &str, value: &str) -> Result<(), DirectError> {
    if device::valid_numeric_id(value) {
        Ok(())
    } else {
        Err(DirectError::InvalidParam(format!("{name} 非合法数字 id")))
    }
}

/// 板载直连客户端：持单设备身份，串行阻塞调用。
pub struct DirectClient {
    identity: DeviceIdentity,
    signer: Signer,
}

impl DirectClient {
    pub fn new(identity: DeviceIdentity) -> Result<Self, DirectError> {
        if !identity.is_complete() {
            return Err(DirectError::InvalidParam("设备身份不完整".into()));
        }
        Ok(DirectClient {
            identity,
            signer: Signer::new(),
        })
    }

    pub fn identity(&self) -> &DeviceIdentity {
        &self.identity
    }

    fn signed_get<T: BlockingTransport>(
        &self,
        transport: &mut T,
        url: &str,
        user_agent: &str,
        entropy: &SignEntropy,
    ) -> Result<HttpResponse, DirectError> {
        let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
        let mut headers = alloc::vec![("User-Agent".into(), user_agent.to_string())];
        headers.extend(self.signer.headers(query, None, entropy));
        let resp = transport.execute(&HttpRequest {
            method: "GET",
            url: url.to_string(),
            headers,
            body: None,
        })?;
        check_status(resp.status)?;
        Ok(resp)
    }

    /// 搜索小说（只取小说 tab，解析复用 sync-client）。
    pub fn search<T: BlockingTransport>(
        &self,
        transport: &mut T,
        query: &str,
        entropy: &SignEntropy,
    ) -> Result<Vec<SearchHit>, DirectError> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return Err(DirectError::InvalidParam("搜索词为空或过长".into()));
        }
        let url = format!(
            "{HOST_FQNOVEL}/reading/bookapi/search/tab/v?bookshelf_search_plan=4&offset=0&user_is_login=1&bookstore_tab=2&passback=0&query={}&count=0&search_source=1&clicked_content=search_history&use_lynx=false&use_correct=true&tab_type=1{}",
            device::go_query_escape(query),
            fill(SEARCH_SUFFIX, &self.identity)
        );
        let resp = self.signed_get(transport, &url, UA_DRAGON, entropy)?;
        parse_search(resp.status, &resp.body).map_err(|e| DirectError::Malformed(e.message()))
    }

    /// 目录（章节列表 + 书名信息）。
    pub fn directory<T: BlockingTransport>(
        &self,
        transport: &mut T,
        book_id: &str,
        entropy: &SignEntropy,
    ) -> Result<Vec<ChapterMeta>, DirectError> {
        require_id("book_id", book_id)?;
        let url = format!(
            "{HOST_FQNOVEL}/reading/bookapi/directory/all_items/v?book_type=0&item_data_list_md5=&catalog_data_md5=&book_id={}{}",
            device::go_query_escape(book_id),
            fill(DIRECTORY_SUFFIX, &self.identity)
        );
        let resp = self.signed_get(transport, &url, UA_ANDROID_BROWSER, entropy)?;
        let info = parse_directory_info(resp.status, &resp.body)
            .map_err(|e| DirectError::Malformed(e.message()))?;
        Ok(info.chapters)
    }

    /// 单章正文（batch_full 单章，本地 AES 解密）。
    /// crypt_status=2 为明文；哨兵 Invalid 如实报错不落盘。
    pub fn chapter<T: BlockingTransport>(
        &self,
        transport: &mut T,
        book_id: &str,
        item_id: &str,
        entropy: &SignEntropy,
    ) -> Result<ChapterContent, DirectError> {
        require_id("book_id", book_id)?;
        require_id("item_id", item_id)?;
        let url = format!(
            "{HOST_FQNOVELC}/reading/reader/batch_full/v?{}&item_ids={}&key_register_ts=0&book_id={}&req_type=1",
            fill(CHAPTER_BAG, &self.identity),
            device::go_query_escape(item_id),
            device::go_query_escape(book_id)
        );
        let resp = self.signed_get(transport, &url, UA_DRAGON, entropy)?;
        let payload: Value = serde_json::from_slice(&resp.body)
            .map_err(|e| DirectError::Malformed(e.to_string()))?;
        let code = payload.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 0 {
            return Err(DirectError::Malformed(format!("upstream code={code}")));
        }
        let data = payload.get("data").unwrap_or(&payload);
        // batch 形状：data 为对象或数组，条目含 content/crypt_status。
        let entry = match data {
            Value::Array(items) => items
                .iter()
                .find(|it| {
                    it.get("item_id").and_then(Value::as_str) == Some(item_id)
                        || it.get("id").and_then(Value::as_str) == Some(item_id)
                })
                .or_else(|| items.first())
                .unwrap_or(data),
            _ => data,
        };
        let raw = entry
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if raw.is_empty() || raw == "Invalid" {
            return Err(DirectError::Malformed(
                "chapter content empty or sentinel".into(),
            ));
        }
        let crypt = entry
            .get("crypt_status")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let text = if crypt == 2 {
            raw
        } else {
            let plain = crypto::decrypt_upstream(&raw, &self.identity.secret_key)
                .map_err(DirectError::Crypto)?;
            String::from_utf8_lossy(&plain).into_owned()
        };
        let title = entry
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(ChapterContent {
            book_id: book_id.to_string(),
            item_id: item_id.to_string(),
            title,
            paragraphs: split_paragraphs(&text),
        })
    }
}

/// 正文去 HTML 标签、按段落切分（与 sync-client 口径一致
/// 的最小实现：<p> 分段、其余标签剥掉、实体只解常见）。
pub fn split_paragraphs(raw: &str) -> Vec<String> {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            let mut tag = String::new();
            for t in chars.by_ref() {
                if t == '>' {
                    break;
                }
                tag.push(t);
            }
            let tag = tag.trim().trim_start_matches('/').to_ascii_lowercase();
            if tag.starts_with('p') || tag == "br" {
                text.push('\n');
            }
        } else {
            text.push(c);
        }
    }
    let text = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    text.split('\n')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests;
