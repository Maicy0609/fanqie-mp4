//! 单设备身份：注册一次、持久化复用（无设备池/轮换）。
//! 注册配方移植自 fanqie-api-collection
//! `crates/fqapi-core/src/device/register.rs`（GPL-3.0），
//! 砍掉 app_alert_check / privilege 激活两步可选动作，
//! 只留 device_register -> registerkey 主链；真机联调时
//! 若上游拒，再按服务端顺序补回（docs/direct-mode.md）。

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use md5::{Digest, Md5};
use serde_json::{json, Value};

use crate::crypto;
use crate::sign::{SignEntropy, Signer};
use crate::{BlockingTransport, DirectError, HttpRequest};

/// 板载单设备身份。secret_key 是章节解密密钥（hex），
/// 存 NVS，不进日志。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub install_id: String,
    pub openudid: String,
    pub cdid: String,
    pub secret_key: String,
}

impl DeviceIdentity {
    pub fn is_complete(&self) -> bool {
        valid_numeric_id(&self.device_id)
            && valid_numeric_id(&self.install_id)
            && self.secret_key.len() == 32
            && self.secret_key.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// NVS 持久化格式：`FQDEV/1` + 五个字段 tab 分隔。
    pub fn serialize(&self) -> String {
        format!(
            "FQDEV/1\t{}\t{}\t{}\t{}\t{}",
            self.device_id, self.install_id, self.openudid, self.cdid, self.secret_key
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let mut it = raw.split('\t');
        if it.next()? != "FQDEV/1" {
            return None;
        }
        let id = DeviceIdentity {
            device_id: it.next()?.to_string(),
            install_id: it.next()?.to_string(),
            openudid: it.next()?.to_string(),
            cdid: it.next()?.to_string(),
            secret_key: it.next()?.to_string(),
        };
        if it.next().is_some() || !id.is_complete() {
            return None;
        }
        Some(id)
    }
}

pub fn valid_numeric_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

/// 注册用随机材料（固件 esp_random 填充）。
#[derive(Debug, Clone, Copy)]
pub struct RegisterEntropy {
    pub sign: SignEntropy,
    pub tt_random32: [u8; 32],
    pub register_iv: [u8; 16],
    pub openudid_bytes: [u8; 8],
    pub cdid_bytes: [u8; 16],
    pub uuid_bytes: [u8; 16],
    pub mac_bytes: [u8; 6],
    pub rom_bytes: [u8; 13],
}

const PKG_NAME: &str = "com.dragon.read";
const SDK_VERSION: &str = "v04.04.05-ov-android";
pub const VERSION_CODE: &str = "65132";
pub const VERSION_NAME: &str = "6.5.1.32";

fn hex_lower(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

fn uuid_from(bytes: [u8; 16]) -> String {
    let mut b = bytes;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex_lower(&b[0..4]),
        hex_lower(&b[4..6]),
        hex_lower(&b[6..8]),
        hex_lower(&b[8..10]),
        hex_lower(&b[10..16])
    )
}

fn alnum(bytes: &[u8]) -> String {
    const CHARS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    bytes
        .iter()
        .map(|b| CHARS[(*b as usize) % CHARS.len()] as char)
        .collect()
}

pub fn go_query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn sorted_query(params: &[(String, String)]) -> String {
    let mut v = params.to_vec();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.iter()
        .map(|(k, val)| format!("{}={}", go_query_escape(k), go_query_escape(val)))
        .collect::<Vec<_>>()
        .join("&")
}

struct DevInfo {
    openudid: String,
    cdid: String,
    user_agent: String,
    rom: String,
}

impl DevInfo {
    fn url_params(&self, ts_secs: i64) -> Vec<(String, String)> {
        let p: Vec<(&str, String)> = alloc::vec![
            ("tt_data", "a".into()),
            ("os_api", "29".into()),
            ("device_type", "MI 12".into()),
            ("ssmix", "a".into()),
            ("manifest_version_code", VERSION_CODE.into()),
            ("dpi", "560".into()),
            ("version_name", VERSION_NAME.into()),
            ("ts", ts_secs.to_string()),
            ("cpu_support64", "true".into()),
            ("app_type", "normal".into()),
            ("appTheme", "light".into()),
            ("ac", "wifi".into()),
            ("host_abi", "arm64-v8a".into()),
            ("update_version_code", VERSION_CODE.into()),
            ("channel", "xiaomi_1967_64".into()),
            ("_rticket", (ts_secs * 1000).to_string()),
            ("device_platform", "android".into()),
            ("version_code", VERSION_CODE.into()),
            ("cdid", self.cdid.clone()),
            ("os", "android".into()),
            ("is_android_pad", "0".into()),
            ("openudid", self.openudid.clone()),
            ("package", PKG_NAME.into()),
            ("resolution", "1440*2392".into()),
            ("os_version", "10".into()),
            ("language", "zh".into()),
            ("device_brand", "Xiaomi".into()),
            ("need_personal_recommend", "1".into()),
            ("aid", "1967".into()),
            ("minor_status", "0".into()),
            ("app_name", "novel".into()),
            ("mcc_mnc", "46007".into()),
        ];
        p.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }
}

fn pick_str(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        match v.get(*k) {
            Some(Value::String(s)) if !s.is_empty() => return s.clone(),
            Some(Value::Number(n)) => return n.to_string(),
            _ => {}
        }
    }
    String::new()
}

/// 注册单设备：device_register -> registerkey。
/// 只在无持久化身份时调用一次；失败不自动重试整链
/// （防风控），registerkey 单步最多 3 次与服务端一致。
pub fn register_device<T: BlockingTransport>(
    transport: &mut T,
    entropy: &RegisterEntropy,
) -> Result<DeviceIdentity, DirectError> {
    let ts = entropy.sign.timestamp_secs;
    let di = DevInfo {
        openudid: hex_lower(&entropy.openudid_bytes),
        cdid: uuid_from(entropy.cdid_bytes),
        user_agent: format!(
            "com.dragon.read/{VERSION_CODE} (Linux; U; Android 10; zh_CN; MI 12; \
             Build/MMB29M; Cronet/TTNetVersion:9ac8d95c 2024-11-25 \
             QuicVersion:3f326df4 2024-11-14)"
        ),
        rom: format!("EMUI-{}", alnum(&entropy.rom_bytes)),
    };
    let mac = entropy
        .mac_bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let sig_hash = {
        let mut h = Md5::new();
        h.update(uuid_from(entropy.uuid_bytes).as_bytes());
        hex::encode(h.finalize())
    };
    let body = json!({
        "magic_tag": "ss_app_log",
        "header": {
            "display_name": "番茄小说",
            "update_version_code": VERSION_CODE,
            "manifest_version_code": VERSION_CODE,
            "aid": 1967,
            "channel": "xiaomi_1967_64",
            "package": PKG_NAME,
            "app_version": VERSION_NAME,
            "version_code": VERSION_CODE,
            "sdk_version": SDK_VERSION,
            "sdk_target_version": 29,
            "os": "Android",
            "os_version": "10",
            "os_api": "29",
            "device_model": "MI 12",
            "device_brand": "Xiaomi",
            "device_manufacturer": "Google",
            "device_category": "phone",
            "cpu_abi": "arm64-v8a",
            "release_build": uuid_from(entropy.uuid_bytes),
            "density_dpi": "560",
            "display_density": "mdpi",
            "resolution": "1440x2392",
            "language": "zh",
            "mac": mac,
            "timezone": 8,
            "access": "wifi",
            "not_request_sender": 0,
            "carrier": "CHINA MOBILE",
            "mcc_mnc": "46007",
            "rom": di.rom,
            "rom_version": alnum(&entropy.rom_bytes[..2]),
            "sig_hash": sig_hash,
            "openudid": di.openudid,
            "clientudid": uuid_from(entropy.cdid_bytes),
            "sim_serial_number": [],
            "region": "CN",
            "tz_name": "Asia/Shanghai",
            "tz_offset": 28800,
            "sim_region": "cn",
        },
        "_gen_time": ts * 1000,
    });
    let json_data = serde_json::to_vec(&body).map_err(|e| DirectError::Malformed(e.to_string()))?;
    let post_data = crypto::tt_encrypt(&crypto::gzip(&json_data), entropy.tt_random32)
        .map_err(DirectError::Crypto)?;
    let query = sorted_query(&di.url_params(ts));
    let resp = transport.execute(&HttpRequest {
        method: "POST",
        url: format!("https://log.snssdk.com/service/2/device_register/?{query}"),
        headers: alloc::vec![
            (
                "content-type".into(),
                "application/octet-stream;tt-data=a".into()
            ),
            ("accept-encoding".into(), "gzip".into()),
            ("user-agent".into(), di.user_agent.clone()),
        ],
        body: Some(post_data),
    })?;
    crate::check_status(resp.status)?;
    let rd: Value =
        serde_json::from_slice(&resp.body).map_err(|e| DirectError::Malformed(e.to_string()))?;
    let device_id = pick_str(&rd, &["device_id_str", "device_id"]);
    let install_id = pick_str(&rd, &["install_id_str", "install_id"]);
    if !valid_numeric_id(&device_id) || !valid_numeric_id(&install_id) {
        return Err(DirectError::Malformed(
            "device_register: missing device/install id".into(),
        ));
    }

    let secret_key = register_key(transport, &device_id, &install_id, entropy)?;
    Ok(DeviceIdentity {
        device_id,
        install_id,
        openudid: di.openudid,
        cdid: di.cdid,
        secret_key,
    })
}

fn register_key<T: BlockingTransport>(
    transport: &mut T,
    device_id: &str,
    install_id: &str,
    entropy: &RegisterEntropy,
) -> Result<String, DirectError> {
    let content = crypto::encrypt_register_key_request(device_id, entropy.register_iv)
        .map_err(DirectError::Crypto)?;
    let mut parts = alloc::vec![
        "aid=1967".to_string(),
        "app_name=novelapp".to_string(),
        "channel=0".to_string(),
        format!("device_id={device_id}"),
        "device_platform=android".to_string(),
        format!("iid={install_id}"),
        "os_version=0".to_string(),
        "version_code=6.1.5.32".to_string(),
        "version_name=6.1.5.32".to_string(),
    ];
    parts.sort();
    let param_string = parts.join("&");
    let post_json = serde_json::to_vec(&json!({ "content": content }))
        .map_err(|e| DirectError::Malformed(e.to_string()))?;
    let compressed = crypto::gzip(&post_json);
    let mut signer = Signer::new();
    signer.enable_gorgon = true;
    let sig_headers = signer.headers(&param_string, Some(&compressed), &entropy.sign);

    let mut last_err = DirectError::Malformed("registerkey: no attempt".into());
    for _ in 0..3 {
        let mut headers = alloc::vec![
            ("User-Agent".into(), "com.dragon.read".into()),
            ("Content-Encoding".into(), "gzip".into()),
        ];
        headers.extend(sig_headers.iter().cloned());
        let resp = match transport.execute(&HttpRequest {
            method: "POST",
            url: format!("https://reading.snssdk.com/reading/crypt/registerkey?{param_string}"),
            headers,
            body: Some(compressed.clone()),
        }) {
            Ok(r) => r,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        if let Err(e) = crate::check_status(resp.status) {
            // 401/403/429 停损不重试。
            if matches!(e, DirectError::StopLoss(_)) {
                return Err(e);
            }
            last_err = e;
            continue;
        }
        let rd: Value = match serde_json::from_slice(&resp.body) {
            Ok(v) => v,
            Err(e) => {
                last_err = DirectError::Malformed(e.to_string());
                continue;
            }
        };
        let key = rd
            .get("data")
            .and_then(|d| d.get("key"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if key.is_empty() {
            last_err = DirectError::Malformed("registerkey: missing key".into());
            continue;
        }
        match crypto::decrypt_register_key(key) {
            Ok(dec) if dec.len() == 16 => return Ok(hex::encode_upper(dec)),
            Ok(_) => last_err = DirectError::Crypto("registerkey: bad key length".into()),
            Err(e) => last_err = DirectError::Crypto(e),
        }
    }
    Err(last_err)
}
