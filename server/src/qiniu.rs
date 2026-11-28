//! Qiniu Kodo private bucket client (pure Rust SHA-1 / HMAC-SHA1, UploadToken, Private URL & RS Delete).

use std::env;
use std::fmt::Write as _;

use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use chrono::Utc;
use serde::Serialize;
use subtle::ConstantTimeEq;

const DEFAULT_UPLOAD_TTL_SECS: i64 = 3600;
const DEFAULT_LINK_TTL_SECS: u64 = 600;
const MIN_LINK_TTL_SECS: u64 = 60;
const MAX_LINK_TTL_SECS: u64 = 86400;

#[derive(Debug, Clone)]
pub struct QiniuConfig {
    pub access_key: String,
    pub secret_key: String,
    pub bucket: String,
    pub domain: String,
    pub upload_url: String,
    pub rs_url: String,
    pub key_prefix: String,
    pub link_ttl_secs: u64,
    pub delete_on_remove: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QiniuPublicInfo {
    pub bucket: String,
    pub domain: String,
    pub key_prefix: String,
    pub link_ttl_secs: u64,
    pub delete_on_remove: bool,
}

impl QiniuConfig {
    /// Load Qiniu configuration from environment variables.
    /// Returns `Ok(None)` if none of the 4 core variables are set (falls back to local storage).
    /// Returns `Err` if only a subset of the 4 core variables is configured.
    pub fn from_env() -> Result<Option<Self>> {
        let ak = env_non_empty("QINIU_ACCESS_KEY");
        let sk = env_non_empty("QINIU_SECRET_KEY");
        let bucket = env_non_empty("QINIU_BUCKET");
        let domain_raw = env_non_empty("QINIU_DOMAIN");

        let core = [&ak, &sk, &bucket, &domain_raw];
        let set_count = core.iter().filter(|v| v.is_some()).count();
        if set_count == 0 {
            return Ok(None);
        }
        if set_count < 4 {
            let mut missing = Vec::new();
            if ak.is_none() {
                missing.push("QINIU_ACCESS_KEY");
            }
            if sk.is_none() {
                missing.push("QINIU_SECRET_KEY");
            }
            if bucket.is_none() {
                missing.push("QINIU_BUCKET");
            }
            if domain_raw.is_none() {
                missing.push("QINIU_DOMAIN");
            }
            return Err(anyhow!(
                "七牛云环境变量配置不完整，缺少: {}",
                missing.join(", ")
            ));
        }

        let access_key = ak.unwrap();
        let secret_key = sk.unwrap();
        let bucket = bucket.unwrap();
        let domain = normalize_domain(&domain_raw.unwrap())?;

        let region = env_non_empty("QINIU_REGION").unwrap_or_else(|| "z0".to_string());
        let upload_url = match env_non_empty("QINIU_UPLOAD_URL") {
            Some(u) => normalize_endpoint_url(&u, "QINIU_UPLOAD_URL")?,
            None => region_upload_url(&region)?.to_string(),
        };
        let rs_url = match env_non_empty("QINIU_RS_URL") {
            Some(u) => normalize_endpoint_url(&u, "QINIU_RS_URL")?,
            None => "https://rs.qiniuapi.com".to_string(),
        };

        let key_prefix = match env_non_empty("QINIU_KEY_PREFIX") {
            Some(raw) => normalize_key_prefix(&raw),
            None => "esp32-photo/".to_string(),
        };

        let link_ttl_secs = match env_non_empty("QINIU_LINK_TTL_SECS") {
            Some(raw) => raw
                .parse::<u64>()
                .context("QINIU_LINK_TTL_SECS 必须为正整数")?
                .clamp(MIN_LINK_TTL_SECS, MAX_LINK_TTL_SECS),
            None => DEFAULT_LINK_TTL_SECS,
        };

        let delete_on_remove = match env_non_empty("QINIU_DELETE_ON_REMOVE") {
            Some(raw) => !matches!(
                raw.to_ascii_lowercase().as_str(),
                "false" | "0" | "no" | "off"
            ),
            None => true,
        };

        Ok(Some(Self {
            access_key,
            secret_key,
            bucket,
            domain,
            upload_url,
            rs_url,
            key_prefix,
            link_ttl_secs,
            delete_on_remove,
        }))
    }

    pub fn public_info(&self) -> QiniuPublicInfo {
        QiniuPublicInfo {
            bucket: self.bucket.clone(),
            domain: self.domain.clone(),
            key_prefix: self.key_prefix.clone(),
            link_ttl_secs: self.link_ttl_secs,
            delete_on_remove: self.delete_on_remove,
        }
    }

    /// Returns `scheme://host[:port]` suitable for CSP `img-src`.
    pub fn domain_origin(&self) -> String {
        if let Some(scheme_end) = self.domain.find("://") {
            let after_scheme = &self.domain[scheme_end + 3..];
            let host_end = after_scheme
                .find('/')
                .map(|i| scheme_end + 3 + i)
                .unwrap_or(self.domain.len());
            self.domain[..host_end].to_string()
        } else {
            self.domain.clone()
        }
    }

    pub fn build_object_key(&self, album_id: &str, photo_id: &str, ext: &str) -> String {
        let clean_album = album_id.trim_matches('/');
        let clean_ext = ext.trim_start_matches('.');
        format!("{}{clean_album}/{photo_id}.{clean_ext}", self.key_prefix)
    }

    /// Generate Qiniu UploadToken for `<bucket>:<key>`.
    pub fn create_upload_token(&self, key: &str, deadline_unix: i64) -> String {
        let scope = format!("{}:{}", self.bucket, key);
        let policy = serde_json::json!({
            "scope": scope,
            "deadline": deadline_unix,
        })
        .to_string();
        let encoded_policy = urlsafe_b64(policy.as_bytes());
        let sign = hmac_sha1(self.secret_key.as_bytes(), encoded_policy.as_bytes());
        let encoded_sign = urlsafe_b64(&sign);
        format!("{}:{}:{}", self.access_key, encoded_sign, encoded_policy)
    }

    /// Sign a private bucket download URL with expiration `e` and HMAC-SHA1 `token`.
    pub fn sign_private_download_url(
        &self,
        key: &str,
        query: Option<&str>,
        ttl_secs: Option<u64>,
    ) -> (String, i64) {
        let effective_ttl = ttl_secs
            .unwrap_or(self.link_ttl_secs)
            .clamp(MIN_LINK_TTL_SECS, MAX_LINK_TTL_SECS);
        let deadline = Utc::now().timestamp() + effective_ttl as i64;
        let encoded_key = encode_qiniu_key_path(key);
        let mut base = format!("{}/{}", self.domain, encoded_key);
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            base.push('?');
            base.push_str(q);
            base.push_str(&format!("&e={deadline}"));
        } else {
            base.push_str(&format!("?e={deadline}"));
        }
        let sign = hmac_sha1(self.secret_key.as_bytes(), base.as_bytes());
        let encoded_sign = urlsafe_b64(&sign);
        let signed = format!("{base}&token={}:{encoded_sign}", self.access_key);
        (signed, deadline)
    }

    /// Verify a private download URL signature (`url_with_e` before `&token=`, and `token` value).
    pub fn verify_private_download_signature(&self, url_with_e: &str, token: &str) -> bool {
        let Some((ak, sig_part)) = token.split_once(':') else {
            return false;
        };
        if ak.as_bytes().ct_eq(self.access_key.as_bytes()).unwrap_u8() != 1 {
            return false;
        }
        let expected = urlsafe_b64(&hmac_sha1(self.secret_key.as_bytes(), url_with_e.as_bytes()));
        sig_part.as_bytes().ct_eq(expected.as_bytes()).unwrap_u8() == 1
    }

    /// Generate Qiniu QBox management authorization header value (`QBox <AK>:<encodedSign>`).
    pub fn create_qbox_token(&self, path_and_query: &str) -> String {
        let signing_str = format!("{path_and_query}\n");
        let sign = hmac_sha1(self.secret_key.as_bytes(), signing_str.as_bytes());
        let encoded_sign = urlsafe_b64(&sign);
        format!("QBox {}:{}", self.access_key, encoded_sign)
    }

    /// Upload bytes directly to Qiniu Kodo via multipart/form-data.
    pub async fn upload_bytes(
        &self,
        client: &reqwest::Client,
        key: &str,
        filename: &str,
        content_type: &str,
        data: &[u8],
    ) -> Result<()> {
        let deadline = Utc::now().timestamp() + DEFAULT_UPLOAD_TTL_SECS;
        let token = self.create_upload_token(key, deadline);
        let boundary = format!("----EspPhotoQiniuBoundary{:016x}", rand::random::<u64>());
        let safe_filename = filename.replace(['"', '\r', '\n'], "_");
        let safe_ct = content_type.replace(['\r', '\n'], "");

        let mut body = Vec::with_capacity(data.len() + 512);
        write_multipart_text(&mut body, &boundary, "token", &token);
        write_multipart_text(&mut body, &boundary, "key", key);
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe_filename}\"\r\nContent-Type: {safe_ct}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let resp = client
            .post(&self.upload_url)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .context("连接七牛云上传节点失败")?;

        let status = resp.status();
        if !status.is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            return Err(anyhow!("七牛云上传失败 (HTTP {status}): {err_text}"));
        }
        Ok(())
    }

    /// Delete an object from Qiniu Kodo via RS API. Treats 200 and 612 (not found) as success.
    pub async fn delete_object(&self, client: &reqwest::Client, key: &str) -> Result<()> {
        let entry = format!("{}:{}", self.bucket, key);
        let encoded_entry = urlsafe_b64(entry.as_bytes());
        let path = format!("/delete/{encoded_entry}");
        let auth = self.create_qbox_token(&path);
        let url = format!("{}{}", self.rs_url, path);

        let resp = client
            .post(&url)
            .header(reqwest::header::AUTHORIZATION, auth)
            .send()
            .await
            .context("连接七牛云资源管理节点失败")?;

        let status = resp.status();
        if status.is_success() || status.as_u16() == 612 {
            return Ok(());
        }
        let err_text = resp.text().await.unwrap_or_default();
        Err(anyhow!("七牛云删除对象失败 (HTTP {status}): {err_text}"))
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn normalize_domain(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(anyhow!("QINIU_DOMAIN 不能为空"));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c == ';' || c.is_control())
    {
        return Err(anyhow!("QINIU_DOMAIN 包含非法字符"));
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("https://{trimmed}"))
    }
}

fn normalize_endpoint_url(raw: &str, var_name: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(anyhow!("{var_name} 必须以 http:// 或 https:// 开头"));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c == ';' || c.is_control())
    {
        return Err(anyhow!("{var_name} 包含非法字符"));
    }
    Ok(trimmed.to_string())
}

fn normalize_key_prefix(raw: &str) -> String {
    let clean = raw.trim().trim_matches('/');
    if clean.is_empty() {
        String::new()
    } else {
        format!("{clean}/")
    }
}

fn region_upload_url(region: &str) -> Result<&'static str> {
    match region.trim().to_ascii_lowercase().as_str() {
        "z0" | "cn-east-1" => Ok("https://up-z0.qiniup.com"),
        "cn-east-2" => Ok("https://up-cn-east-2.qiniup.com"),
        "z1" | "cn-north-1" => Ok("https://up-z1.qiniup.com"),
        "z2" | "cn-south-1" => Ok("https://up-z2.qiniup.com"),
        "na0" | "us-north-1" => Ok("https://up-na0.qiniup.com"),
        "as0" | "ap-southeast-1" => Ok("https://up-as0.qiniup.com"),
        "ap-southeast-2" => Ok("https://up-ap-southeast-2.qiniup.com"),
        "ap-southeast-3" => Ok("https://up-ap-southeast-3.qiniup.com"),
        other => Err(anyhow!(
            "不支持的 QINIU_REGION: {other}（支持 z0/cn-east-2/z1/z2/na0/as0/ap-southeast-2/ap-southeast-3，或直接配置 QINIU_UPLOAD_URL）"
        )),
    }
}

fn write_multipart_text(buf: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    buf.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
            .as_bytes(),
    );
}

/// Percent-encode each segment of an object key per RFC 3986 unreserved characters while preserving `/`.
pub fn encode_qiniu_key_path(key: &str) -> String {
    key.trim_start_matches('/')
        .split('/')
        .map(percent_encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

/// Qiniu requires URL-safe Base64 WITH `=` padding.
pub fn urlsafe_b64(bytes: &[u8]) -> String {
    URL_SAFE.encode(bytes)
}

/// Pure Rust RFC 3174 SHA-1 implementation.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            let j = i * 4;
            w[i] = u32::from_be_bytes([chunk[j], chunk[j + 1], chunk[j + 2], chunk[j + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Pure Rust RFC 2104 HMAC-SHA1 implementation.
pub fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1(key);
        k_block[..20].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = k_block[i] ^ 0x36;
        opad[i] = k_block[i] ^ 0x5c;
    }

    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha1(&inner);

    let mut outer = Vec::with_capacity(64 + 20);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha1(&outer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_standard_vectors() {
        assert_eq!(to_hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            to_hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            to_hex(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn hmac_sha1_rfc2202_vectors() {
        // Case 1
        assert_eq!(
            to_hex(&hmac_sha1(&[0x0b; 20], b"Hi There")),
            "b617318655057264e28bc0b6fb378c8ef146be00"
        );
        // Case 2
        assert_eq!(
            to_hex(&hmac_sha1(b"Jefe", b"what do ya want for nothing?")),
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"
        );
        // Case 3
        assert_eq!(
            to_hex(&hmac_sha1(&[0xaa; 20], &[0xdd; 50])),
            "125d7342b9ac11cd91a39af48aa17b4f63f175d3"
        );
        // Case 6: key > 64 bytes
        assert_eq!(
            to_hex(&hmac_sha1(
                &[0xaa; 80],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
    }

    #[test]
    fn qiniu_tokens_and_private_urls_match_spec() {
        let cfg = QiniuConfig {
            access_key: "demo-ak".into(),
            secret_key: "demo-sk".into(),
            bucket: "demo-bucket".into(),
            domain: "https://img.example.com".into(),
            upload_url: "https://up-z0.qiniup.com".into(),
            rs_url: "https://rs.qiniuapi.com".into(),
            key_prefix: "esp32-photo/".into(),
            link_ttl_secs: 600,
            delete_on_remove: true,
        };

        let key = cfg.build_object_key("travel", "pic-1", "jpg");
        assert_eq!(key, "esp32-photo/travel/pic-1.jpg");
        assert_eq!(cfg.domain_origin(), "https://img.example.com");

        let up_token = cfg.create_upload_token(&key, 1_800_000_000);
        let parts: Vec<&str> = up_token.split(':').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "demo-ak");
        let expected_sign = urlsafe_b64(&hmac_sha1(b"demo-sk", parts[2].as_bytes()));
        assert_eq!(parts[1], expected_sign);
        let decoded_policy = String::from_utf8(URL_SAFE.decode(parts[2]).unwrap()).unwrap();
        let policy_json: serde_json::Value = serde_json::from_str(&decoded_policy).unwrap();
        assert_eq!(policy_json["scope"], "demo-bucket:esp32-photo/travel/pic-1.jpg");
        assert_eq!(policy_json["deadline"], 1_800_000_000);

        // Private download URL without query
        let (signed_plain, exp1) = cfg.sign_private_download_url(&key, None, Some(300));
        assert!(exp1 > Utc::now().timestamp());
        let (url_with_e, token) = signed_plain.rsplit_once("&token=").unwrap();
        assert!(url_with_e.starts_with("https://img.example.com/esp32-photo/travel/pic-1.jpg?e="));
        assert!(cfg.verify_private_download_signature(url_with_e, token));
        assert!(!cfg.verify_private_download_signature(url_with_e, "demo-ak:bad"));

        // Private download URL with imageView2 query
        let (signed_thumb, _) =
            cfg.sign_private_download_url(&key, Some("imageView2/2/w/320/h/240"), None);
        let (thumb_with_e, thumb_token) = signed_thumb.rsplit_once("&token=").unwrap();
        assert!(thumb_with_e.contains("?imageView2/2/w/320/h/240&e="));
        assert!(cfg.verify_private_download_signature(thumb_with_e, thumb_token));

        // QBox token
        let qbox = cfg.create_qbox_token("/delete/abc");
        let expected_qbox = format!(
            "QBox demo-ak:{}",
            urlsafe_b64(&hmac_sha1(b"demo-sk", b"/delete/abc\n"))
        );
        assert_eq!(qbox, expected_qbox);
    }
}
