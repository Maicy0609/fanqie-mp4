// 上游请求签名（Argus/Ladon/Gorgon）。移植自
// Maicy0609/fanqie-api-collection `crates/fqapi-core/src/sign`
// （GPL-3.0，与本仓同许可）；时钟与随机数由调用方注入，
// 本模块不读时钟、不取随机，确定性可测。

pub mod argus;
pub mod gorgon;
pub mod ladon;
pub mod protobuf;
pub mod simon;
pub mod sm3;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use md5::{Digest, Md5};

pub use argus::{ArgusBeanStyle, ArgusParams};

/// 签名装配输入：时间戳（秒）+ Ladon 4 随机字节 + Argus
/// bean field3 随机数 + Gorgon 2 随机字节。固件层用
/// esp_random 填充，host 测试给固定值对表。
#[derive(Debug, Clone, Copy)]
pub struct SignEntropy {
    pub timestamp_secs: i64,
    pub ladon_random: [u8; 4],
    pub argus_rand: i32,
    pub gorgon_random: [u8; 2],
}

#[derive(Debug, Clone)]
pub struct Signer {
    pub aid: i64,
    pub license_id: i64,
    pub enable_gorgon: bool,
}

impl Default for Signer {
    fn default() -> Self {
        Self::new()
    }
}

impl Signer {
    pub fn new() -> Self {
        Signer {
            aid: 1967,
            license_id: 1_611_921_764,
            enable_gorgon: false,
        }
    }

    /// 生成签名头：x-ss-req-ticket / x-khronos / x-ladon /
    /// x-argus，POST 非空 body 时加 x-ss-stub（body 的 MD5），
    /// enable_gorgon 时加 x-gorgon（注册 registerkey 用）。
    pub fn headers(
        &self,
        query_string: &str,
        post_data: Option<&[u8]>,
        entropy: &SignEntropy,
    ) -> Vec<(String, String)> {
        let aid = query_param(query_string, "aid")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(self.aid);
        let ts = entropy.timestamp_secs;
        let stub_hex = match post_data {
            Some(body) if !body.is_empty() => {
                let mut hasher = Md5::new();
                hasher.update(body);
                hex::encode(hasher.finalize())
            }
            _ => String::new(),
        };
        let mut headers = alloc::vec![
            ("x-ss-req-ticket".into(), (ts * 1000).to_string()),
            ("x-khronos".into(), ts.to_string()),
            (
                "x-ladon".into(),
                ladon::ladon_encrypt(ts, self.license_id, aid, &entropy.ladon_random),
            ),
            (
                "x-argus".into(),
                argus::argus_get_sign(&ArgusParams {
                    query_string: query_string.to_string(),
                    stub_hex: stub_hex.clone(),
                    timestamp: ts,
                    aid,
                    license_id: self.license_id,
                    device_id: query_param(query_string, "device_id").unwrap_or_default(),
                    install_id: String::new(),
                    style: ArgusBeanStyle::ArgusBean551,
                    rand_field: entropy.argus_rand,
                }),
            ),
        ];
        if !stub_hex.is_empty() {
            headers.push(("x-ss-stub".into(), stub_hex));
        }
        if self.enable_gorgon {
            headers.push((
                "x-gorgon".into(),
                gorgon::generate_x_gorgon_at(query_string, ts as u32, entropy.gorgon_random),
            ));
        }
        headers
    }
}

/// 从原始 query 串取参数（percent 解码最小实现：只解
/// %XX 与 +，与签名需要的 aid/device_id/version_name
/// 纯 ASCII 值足够）。
pub fn query_param(query_string: &str, name: &str) -> Option<String> {
    for pair in query_string.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == name {
            return Some(percent_decode(v));
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = core::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
