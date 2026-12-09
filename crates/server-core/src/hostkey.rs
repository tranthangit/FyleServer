//! SSH host key của máy chủ: tạo, đọc, ghi và lấy fingerprint.
//!
//! Khóa riêng không bao giờ được ghi vào log; kiểu `PrivateKey` cũng không in
//! phần bí mật khi format bằng `Debug`.

use fyle_shared::HostKeyInfo;
use russh::keys::ssh_key::public::KeyData;
use russh::keys::ssh_key::LineEnding;
pub use russh::keys::PrivateKey;
use russh::keys::{Algorithm, HashAlg, PublicKey};

#[derive(Debug, thiserror::Error)]
pub enum HostKeyError {
    #[error("host key could not be generated: {0}")]
    Generate(String),
    #[error("host key file is not a valid OpenSSH private key: {0}")]
    Parse(String),
    #[error("host key could not be encoded: {0}")]
    Encode(String),
}

/// Tạo khóa Ed25519 mới.
pub fn generate() -> Result<PrivateKey, HostKeyError> {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .map_err(|err| HostKeyError::Generate(err.to_string()))
}

/// Mã hóa khóa riêng theo định dạng OpenSSH để lưu ra tệp.
pub fn to_openssh(key: &PrivateKey) -> Result<String, HostKeyError> {
    key.to_openssh(LineEnding::LF)
        .map(|pem| pem.to_string())
        .map_err(|err| HostKeyError::Encode(err.to_string()))
}

pub fn from_openssh(pem: &str) -> Result<PrivateKey, HostKeyError> {
    PrivateKey::from_openssh(pem).map_err(|err| HostKeyError::Parse(err.to_string()))
}

/// Khóa RSA ngắn hơn mức này bị từ chối.
pub const MIN_RSA_BITS: u32 = 2048;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum UserKeyError {
    #[error("this is not a valid OpenSSH public key: {0}")]
    Invalid(String),
    #[error("this is a private key; paste the public key (the .pub file) instead")]
    PrivateKey,
    #[error("{0} keys are not supported; use an Ed25519, ECDSA or RSA key")]
    Unsupported(String),
    #[error("RSA keys must have at least {MIN_RSA_BITS} bits; this key has {0}")]
    WeakRsa(u32),
}

/// Một khóa công khai của người dùng, đã kiểm tra và chuẩn hóa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserKey {
    /// Dòng OpenSSH chuẩn hóa: `<thuật toán> <base64> [ghi chú]`.
    pub openssh: String,
    pub algorithm: String,
    /// Fingerprint kiểu OpenSSH, bắt đầu bằng `SHA256:`.
    pub fingerprint: String,
    pub comment: String,
}

const USER_KEY_ALGORITHMS: [&str; 5] = [
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
];

/// Đọc tệp khóa công khai kiểu RFC 4716 (`---- BEGIN SSH2 PUBLIC KEY ----`), định
/// dạng mà PuTTYgen lưu ra.
fn parse_rfc4716(text: &str) -> Option<PublicKey> {
    let mut lines = text.lines().map(str::trim);
    if !lines.next()?.starts_with("---- BEGIN SSH2 PUBLIC KEY") {
        return None;
    }
    let (mut body, mut comment) = (String::new(), String::new());
    let mut continued = false;
    for line in lines {
        if line.starts_with("---- END") {
            break;
        }
        // Dòng tiêu đề có dạng `Tên: giá trị` và nối sang dòng sau bằng dấu `\` cuối dòng.
        let header = continued || line.contains(':');
        continued = header && line.ends_with('\\');
        if !header {
            body.push_str(line);
        } else if let Some(value) = line.strip_prefix("Comment:") {
            comment = value
                .trim()
                .trim_matches('"')
                .trim_end_matches('\\')
                .to_string();
        }
    }
    // Phần base64 là đúng khối dữ liệu của dòng OpenSSH; thuật toán nằm bên trong nó, và
    // chỉ tên thuật toán khớp mới đọc được.
    USER_KEY_ALGORITHMS.iter().find_map(|algorithm| {
        PublicKey::from_openssh(&format!("{algorithm} {body} {comment}")).ok()
    })
}

/// Đọc một khóa công khai do quản trị viên dán vào: một dòng OpenSSH (như trong
/// `id_ed25519.pub` hay `authorized_keys`) hoặc tệp RFC 4716 của PuTTYgen.
pub fn parse_user_key(text: &str) -> Result<UserKey, UserKeyError> {
    let text = text.trim();
    if text.contains("PRIVATE KEY") {
        return Err(UserKeyError::PrivateKey);
    }
    let key = match parse_rfc4716(text) {
        Some(key) => key,
        None => {
            PublicKey::from_openssh(text).map_err(|err| UserKeyError::Invalid(err.to_string()))?
        }
    };
    match key.key_data() {
        KeyData::Ed25519(_) | KeyData::Ecdsa(_) => {}
        KeyData::Rsa(rsa) if rsa.key_size() < MIN_RSA_BITS => {
            return Err(UserKeyError::WeakRsa(rsa.key_size()))
        }
        KeyData::Rsa(_) => {}
        other => {
            return Err(UserKeyError::Unsupported(
                other.algorithm().as_str().to_string(),
            ))
        }
    }
    Ok(UserKey {
        openssh: key
            .to_openssh()
            .map_err(|err| UserKeyError::Invalid(err.to_string()))?,
        algorithm: key.algorithm().as_str().to_string(),
        fingerprint: fingerprint_of(&key),
        comment: key.comment().to_string(),
    })
}

/// Fingerprint SHA-256 kiểu OpenSSH của một khóa công khai.
pub fn fingerprint_of(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// Thông tin công khai để hiển thị cho người dùng đối chiếu khi kết nối.
pub fn describe(key: &PrivateKey) -> HostKeyInfo {
    let public = key.public_key();
    HostKeyInfo {
        algorithm: key.algorithm().as_str().to_string(),
        fingerprint_sha256: public.fingerprint(HashAlg::Sha256).to_string(),
        public_key: public.to_openssh().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_survives_a_round_trip_with_the_same_fingerprint() {
        let key = generate().unwrap();
        let info = describe(&key);
        assert_eq!(info.algorithm, "ssh-ed25519");
        assert!(info.fingerprint_sha256.starts_with("SHA256:"), "{info:?}");
        assert!(info.public_key.starts_with("ssh-ed25519 AAAA"), "{info:?}");

        let pem = to_openssh(&key).unwrap();
        assert!(pem.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        let restored = from_openssh(&pem).unwrap();
        assert_eq!(describe(&restored), info);

        let other = generate().unwrap();
        assert_ne!(describe(&other).fingerprint_sha256, info.fingerprint_sha256);
        assert!(from_openssh("not a key").is_err());
        // Debug không được lộ khóa riêng.
        assert!(!format!("{key:?}").contains(&pem[40..80]));
    }

    // Các khóa công khai dưới đây do `ssh-keygen` của OpenSSH tạo ra.
    const ED25519: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBw8VrkgCBrzGlMPw8wR/hcWButiqGjDYoCKCEq5Vthr an@may-van-phong";
    const ED25519_FINGERPRINT: &str = "SHA256:yZgvAC294f0vpSDh1oYnljyEGvdqu4bjvCVRzWOcZ+c";
    const ECDSA: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBBqub+1eysfL6tw19ODYX700mrEHT8Ua5teMMB4b5JTdTT7myIortyHHYiWaH1duU3nVetXWq300PNrHT+pXhew= ecdsa";
    const RSA_1024: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQC0y/GuChbQlEcgZyaUCWIbHiCPWtK6zjHEIwEzzEZoccvPInola54Mymf/DmIAmUVPddWsKv8QV0eb7hgkaRSCZqlSHg6LKbhV4l0zvvWvr4sYUxoOO4u1PVWGyjm96uOtu7892aJ84pNe1AS4PM5/YHJBmyHMowD1a6lV8eEHHw== rsa-1024";
    const DSA: &str = "ssh-dss AAAAB3NzaC1kc3MAAACBAIewdhoZa4MQIlKfJUZyCjSJKjvnAPcmRWnP/6t5jgE1+5856WtGuqsYZwFifZOXXuyVxw4VJAfiN1rVMzXamlK1P244//OJF3uYJsasIOvQD+68XaIt6G6szoSOOMjtSDUeKbpesuND2V0K/7utmTAIA83VgMznRegQQImiIRwfAAAAFQDrXrDVZxRo24k/QFdqUpMSw1MDNwAAAIBDbMzoEEgz5GXj29mpqxln+9uFNggTIeYeprUAARwiRh2zlyB2Cw0RALnR6IUt80CWNgvoUJgDiq7t+dkT3+wNOnQxAylKFXRDPMD6XQ+DxoUn0qGz/c9dzgcMs23J25eRQ/o9e7vmQzXW/F8N1ICfBGn+Am/gtx3kl3vzcO258AAAAIAdgz8jxvUtiZ4OgJK6YgrLskPI5/6K0kqQgVds5KwvnIaKgVVybuyG+ojiy/Yek1zDjtTF1K/tjSypaNeyKJbmA3uLjEulUTkKPnYpE3knYphUVihIyWofGaW5KBXtgp4/tUPbBnyWTMMWAD++iCWfHic5PNEjnXhvXtHW5meonw== dsa";

    #[test]
    fn user_keys_are_validated_and_normalised() {
        let key = parse_user_key(&format!("  {ED25519}\r\n")).unwrap();
        assert_eq!(key.openssh, ED25519);
        assert_eq!(key.algorithm, "ssh-ed25519");
        assert_eq!(key.fingerprint, ED25519_FINGERPRINT);
        assert_eq!(key.comment, "an@may-van-phong");
        // Không có ghi chú cũng được.
        let bare = ED25519.rsplit_once(' ').unwrap().0;
        assert_eq!(parse_user_key(bare).unwrap().comment, "");
        assert_eq!(
            parse_user_key(ECDSA).unwrap().algorithm,
            "ecdsa-sha2-nistp256"
        );

        // Tệp RFC 4716 mà PuTTYgen và `ssh-keygen -e` tạo ra cho cùng một khóa.
        let rfc4716 = "---- BEGIN SSH2 PUBLIC KEY ----\r\nComment: \"256-bit ED25519, converted \\\r\nfrom OpenSSH\"\r\nAAAAC3NzaC1lZDI1NTE5AAAAIBw8VrkgCBrzGlMPw8wR\r\n/hcWButiqGjDYoCKCEq5Vthr\r\n---- END SSH2 PUBLIC KEY ----\r\n";
        let converted = parse_user_key(rfc4716).unwrap();
        assert_eq!(converted.fingerprint, ED25519_FINGERPRINT);
        assert_eq!(converted.comment, "256-bit ED25519, converted");

        assert_eq!(parse_user_key(RSA_1024), Err(UserKeyError::WeakRsa(1024)));
        assert_eq!(
            parse_user_key(DSA),
            Err(UserKeyError::Unsupported("ssh-dss".into()))
        );
        let private = to_openssh(&generate().unwrap()).unwrap();
        assert_eq!(parse_user_key(&private), Err(UserKeyError::PrivateKey));
        for garbage in [
            "",
            "ssh-ed25519",
            "ssh-ed25519 khong-phai-base64",
            "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIBw8VrkgCBrzGlMPw8wR/hcWButiqGjDYoCKCEq5Vthr",
            "---- BEGIN SSH2 PUBLIC KEY ----\nAAAA\n---- END SSH2 PUBLIC KEY ----",
        ] {
            assert!(
                matches!(parse_user_key(garbage), Err(UserKeyError::Invalid(_))),
                "{garbage}"
            );
        }
    }
}
