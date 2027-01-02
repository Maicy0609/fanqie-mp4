use super::*;
use alloc::vec;
use base64::Engine as _;

fn entropy() -> SignEntropy {
    SignEntropy {
        timestamp_secs: 1_767_225_600,
        ladon_random: [1, 2, 3, 4],
        argus_rand: 12345,
        gorgon_random: [5, 6],
    }
}

fn identity() -> DeviceIdentity {
    DeviceIdentity {
        device_id: "1234567890123456".into(),
        install_id: "1234567890123457".into(),
        openudid: "0123456789abcdef".into(),
        cdid: "12345678-1234-4234-8234-123456789abc".into(),
        secret_key: "00112233445566778899AABBCCDDEEFF".into(),
    }
}

#[test]
fn identity_round_trip() {
    let id = identity();
    assert_eq!(DeviceIdentity::parse(&id.serialize()), Some(id));
    assert_eq!(DeviceIdentity::parse("FQDEV/1\tbad"), None);
}

#[test]
fn signing_is_deterministic_and_complete() {
    let signer = Signer::new();
    let q = "aid=1967&device_id=1234567890123456&version_name=6.5.1.32";
    let a = signer.headers(q, Some(b"body"), &entropy());
    let b = signer.headers(q, Some(b"body"), &entropy());
    assert_eq!(a, b);
    let names: Vec<&str> = a.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        names,
        [
            "x-ss-req-ticket",
            "x-khronos",
            "x-ladon",
            "x-argus",
            "x-ss-stub"
        ]
    );
    // argus 551 帧前缀 f2 81。
    let argus = &a[3].1;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(argus)
        .unwrap();
    assert_eq!(&raw[..2], &[0xf2, 0x81]);
}

#[test]
fn gzip_round_trip() {
    let data = "直连模式模拟器测试".repeat(50);
    let gz = crypto::gzip(data.as_bytes());
    assert_eq!(
        crypto::gunzip_capped(&gz, 1 << 20).unwrap(),
        data.as_bytes()
    );
    assert!(crypto::gunzip_capped(&gz, 16).is_err());
}

struct MockTransport {
    seen: Vec<String>,
    chapter_b64: String,
}

impl BlockingTransport for MockTransport {
    fn execute(&mut self, req: &HttpRequest) -> Result<HttpResponse, DirectError> {
        // 签名头必须齐全（注册链除外单独测）。
        for name in ["x-argus", "x-ladon", "x-khronos"] {
            assert!(
                req.headers.iter().any(|(k, _)| k == name),
                "missing {name} for {}",
                req.url
            );
        }
        self.seen.push(req.url.clone());
        let body = if req.url.contains("/search/tab/") {
            serde_json::json!({"code":0,"data":{"search_tabs":[
                {"tab_type":3,"data":[{"book_data":[{"book_id":"7143038691944959011","book_name":"十日终焉","author":"杀虫队队员","word_number":"3201288","serial_count":"1496"}]}]},
                {"tab_type":1,"data":[{"book_data":[{"book_id":"111","book_name":"短剧不应出现"}]}]}
            ]}})
            .to_string()
        } else if req.url.contains("/directory/all_items/") {
            serde_json::json!({"code":0,"data":{"item_data_list":[
                {"item_id":"7000000000000000001","title":"第一章"},
                {"item_id":"7000000000000000002","title":"第二章"}
            ],"book_info":{"book_id":"7143038691944959011","book_name":"十日终焉"}}})
            .to_string()
        } else if req.url.contains("/batch_full/") {
            serde_json::json!({"code":0,"data":[
                {"item_id":"7000000000000000001","title":"第一章","content":self.chapter_b64,"crypt_status":1}
            ]})
            .to_string()
        } else {
            return Err(DirectError::Transport(format!("unexpected {}", req.url)));
        };
        Ok(HttpResponse {
            status: 200,
            body: body.into_bytes(),
        })
    }
}

pub(crate) fn encrypted_chapter_pub() -> String {
    let key = hex::decode("00112233445566778899aabbccddeeff").unwrap();
    let iv = [7u8; 16];
    let plain = crypto::gzip("<p>第一段。</p><p>第二段 &amp; 结尾。</p>".as_bytes());
    let ct = crypto::aes_cbc_encrypt(&crypto::pkcs7_pad(&plain, 16), &key, &iv);
    let mut raw = iv.to_vec();
    raw.extend_from_slice(&ct);
    base64::engine::general_purpose::STANDARD.encode(raw)
}

#[test]
fn mock_end_to_end_search_directory_chapter() {
    let client = DirectClient::new(identity()).unwrap();
    let mut mock = MockTransport {
        seen: Vec::new(),
        chapter_b64: encrypted_chapter_pub(),
    };
    let hits = client.search(&mut mock, "十日终焉", &entropy()).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "十日终焉");
    let chapters = client
        .directory(&mut mock, &hits[0].book_id, &entropy())
        .unwrap();
    assert_eq!(chapters.len(), 2);
    let content = client
        .chapter(
            &mut mock,
            &hits[0].book_id,
            &chapters[0].item_id,
            &entropy(),
        )
        .unwrap();
    assert_eq!(content.paragraphs, ["第一段。", "第二段 & 结尾。"]);
    assert_eq!(mock.seen.len(), 3);
}

#[test]
fn invalid_params_never_sent() {
    let client = DirectClient::new(identity()).unwrap();
    let mut mock = MockTransport {
        seen: Vec::new(),
        chapter_b64: String::new(),
    };
    assert!(client.directory(&mut mock, "abc;drop", &entropy()).is_err());
    assert!(client.chapter(&mut mock, "123", "-1", &entropy()).is_err());
    assert!(client.search(&mut mock, "  ", &entropy()).is_err());
    assert!(mock.seen.is_empty());
}

struct StatusTransport(u16);
impl BlockingTransport for StatusTransport {
    fn execute(&mut self, _req: &HttpRequest) -> Result<HttpResponse, DirectError> {
        Ok(HttpResponse {
            status: self.0,
            body: Vec::new(),
        })
    }
}

#[test]
fn stop_loss_on_429() {
    let client = DirectClient::new(identity()).unwrap();
    let err = client
        .search(&mut StatusTransport(429), "x", &entropy())
        .unwrap_err();
    assert_eq!(err, DirectError::StopLoss(429));
}

struct RegisterMock {
    calls: usize,
}
impl BlockingTransport for RegisterMock {
    fn execute(&mut self, req: &HttpRequest) -> Result<HttpResponse, DirectError> {
        self.calls += 1;
        if req.url.contains("device_register") {
            assert!(req
                .body
                .as_ref()
                .unwrap()
                .starts_with(&[0x74, 0x63, 0x05, 0x10]));
            return Ok(HttpResponse {
                status: 200,
                body:
                    br#"{"device_id_str":"1234567890123456","install_id_str":"1234567890123457"}"#
                        .to_vec(),
            });
        }
        assert!(req.url.contains("registerkey"));
        for name in ["x-argus", "x-ladon", "x-gorgon", "x-ss-stub"] {
            assert!(req.headers.iter().any(|(k, _)| k == name), "missing {name}");
        }
        // 构造 registerkey 响应：iv + AES(master, pkcs7(secret16))
        let master = hex::decode("ac25c67ddd8f38c1b37a2348828e222e").unwrap();
        let iv = [9u8; 16];
        let secret = hex::decode("00112233445566778899aabbccddeeff").unwrap();
        let ct = crypto::aes_cbc_encrypt(&crypto::pkcs7_pad(&secret, 16), &master, &iv);
        let mut raw = iv.to_vec();
        raw.extend_from_slice(&ct);
        let key = base64::engine::general_purpose::STANDARD.encode(raw);
        Ok(HttpResponse {
            status: 200,
            body: serde_json::json!({"data":{"key":key}})
                .to_string()
                .into_bytes(),
        })
    }
}

#[test]
fn mock_register_device() {
    let mut mock = RegisterMock { calls: 0 };
    let entropy = RegisterEntropy {
        sign: entropy(),
        tt_random32: [3; 32],
        register_iv: [4; 16],
        openudid_bytes: [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
        cdid_bytes: [0x12; 16],
        uuid_bytes: [0x34; 16],
        mac_bytes: [0xaa; 6],
        rom_bytes: [0x55; 13],
    };
    let id = register_device(&mut mock, &entropy).unwrap();
    assert_eq!(mock.calls, 2);
    assert_eq!(id.device_id, "1234567890123456");
    assert_eq!(id.secret_key, "00112233445566778899AABBCCDDEEFF");
    assert!(id.is_complete());
    let _ = vec![0u8; 0];
}
