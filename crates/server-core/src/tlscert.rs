//! Chứng chỉ TLS của FTPS: tạo chứng chỉ tự ký, đọc lại từ PEM và dựng cấu hình rustls.
//!
//! Khóa riêng không bao giờ được ghi vào log.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tokio_rustls::rustls::crypto::ring::{default_provider, Ticketer};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;

use crate::timefmt::utc_from_unix;

/// Chứng chỉ tự ký có hiệu lực trong chừng này năm kể từ lúc tạo.
const VALIDITY_YEARS: i32 = 10;

#[derive(Debug, thiserror::Error)]
pub enum TlsCertError {
    #[error("the TLS certificate could not be generated: {0}")]
    Generate(String),
    #[error("the TLS certificate or key file is not valid PEM: {0}")]
    Pem(String),
    #[error("the TLS certificate and key cannot be used together: {0}")]
    Config(String),
}

/// Chứng chỉ và khóa riêng ở dạng PEM, như được lưu trên đĩa.
pub struct TlsPem {
    pub certificate: String,
    pub private_key: String,
}

/// Cấu hình TLS đã dựng cho máy chủ FTPS.
#[derive(Clone)]
pub struct TlsMaterial {
    /// Dùng cho kết nối điều khiển.
    pub control: Arc<ServerConfig>,
    /// Dùng cho kết nối dữ liệu: không phát session ticket sau bắt tay, để máy khách
    /// tải lên xong có thể đóng kết nối mà không còn dữ liệu chưa đọc (nếu còn,
    /// hệ điều hành gửi RST và phần cuối tệp có thể mất).
    pub data: Arc<ServerConfig>,
    /// SHA-256 của chứng chỉ đầu chuỗi, các cặp hex ngăn bằng dấu hai chấm.
    pub fingerprint_sha256: String,
    pub details: CertDetails,
}

/// Thông tin đọc từ chứng chỉ đầu chuỗi, để quản trị viên biết mình đang dùng chứng chỉ nào.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertDetails {
    /// Tên chung (CN) của chủ thể, hoặc toàn bộ tên nếu không có CN.
    pub subject: String,
    pub issuer: String,
    /// Thời điểm hết hạn (ms Unix).
    pub not_after_ms: i64,
    /// Chủ thể tự cấp cho chính mình: máy khách sẽ hỏi có tin chứng chỉ này không.
    pub self_signed: bool,
}

fn details_of(leaf: &[u8]) -> Result<CertDetails, TlsCertError> {
    let (_, certificate) = x509_parser::parse_x509_certificate(leaf)
        .map_err(|error| TlsCertError::Pem(error.to_string()))?;
    let name = |name: &x509_parser::x509::X509Name<'_>| {
        name.iter_common_name()
            .next()
            .and_then(|common| common.as_str().ok())
            .map_or_else(|| name.to_string(), str::to_string)
    };
    Ok(CertDetails {
        subject: name(certificate.subject()),
        issuer: name(certificate.issuer()),
        not_after_ms: certificate.validity().not_after.timestamp() * 1000,
        self_signed: certificate.subject().as_raw() == certificate.issuer().as_raw(),
    })
}

/// Tạo chứng chỉ tự ký ECDSA P-256 cho máy mang tên `host_name`.
pub fn generate(host_name: &str) -> Result<TlsPem, TlsCertError> {
    let failed = |error: rcgen::Error| TlsCertError::Generate(error.to_string());
    let mut names = vec!["localhost".to_string()];
    let host_name = host_name.trim();
    if !host_name.is_empty() && !host_name.eq_ignore_ascii_case("localhost") {
        names.insert(0, host_name.to_string());
    }
    let mut params = rcgen::CertificateParams::new(names).map_err(failed)?;
    let mut subject = rcgen::DistinguishedName::new();
    subject.push(rcgen::DnType::CommonName, "FyleServer");
    params.distinguished_name = subject;
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    // Lùi một ngày để máy khách lệch giờ không coi chứng chỉ là chưa có hiệu lực.
    let start = utc_from_unix(now - 86_400);
    params.not_before = rcgen::date_time_ymd(start.year, start.month, start.day);
    // Ngày 29/2 không tồn tại ở năm đích thì lùi về 28/2.
    let end_day = if (start.month, start.day) == (2, 29) {
        28
    } else {
        start.day
    };
    params.not_after = rcgen::date_time_ymd(start.year + VALIDITY_YEARS, start.month, end_day);

    let key = rcgen::KeyPair::generate().map_err(failed)?;
    let certificate = params.self_signed(&key).map_err(failed)?;
    Ok(TlsPem {
        certificate: certificate.pem(),
        private_key: key.serialize_pem(),
    })
}

/// Viết fingerprint SHA-256 theo kiểu `ab:cd:…`.
fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Dựng cấu hình TLS từ chứng chỉ và khóa riêng dạng PEM.
pub fn load(pem: &TlsPem) -> Result<TlsMaterial, TlsCertError> {
    let chain = CertificateDer::pem_slice_iter(pem.certificate.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| TlsCertError::Pem(error.to_string()))?;
    let leaf = chain
        .first()
        .ok_or_else(|| TlsCertError::Pem("no certificate found".to_string()))?;
    let fingerprint_sha256 = fingerprint(leaf.as_ref());
    let details = details_of(leaf.as_ref())?;
    let key = PrivateKeyDer::from_pem_slice(pem.private_key.as_bytes())
        .map_err(|error| TlsCertError::Pem(error.to_string()))?;

    let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsCertError::Config(error.to_string()))?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|error| TlsCertError::Config(error.to_string()))?;
    // Vé phiên không trạng thái, dùng lại được nhiều lần. Máy khách như FileZilla
    // nối lại phiên TLS của kết nối điều khiển cho *mọi* kết nối dữ liệu và từ chối
    // truyền nếu máy chủ không nối lại; vé có trạng thái của rustls chỉ dùng được một lần.
    let mut config = config;
    config.ticketer = Ticketer::new().map_err(|error| TlsCertError::Config(error.to_string()))?;
    // Kết nối dữ liệu dùng chung bộ mã hóa vé với kết nối điều khiển nhưng không phát vé mới.
    let mut data = config.clone();
    data.send_tls13_tickets = 0;
    Ok(TlsMaterial {
        control: Arc::new(config),
        data: Arc::new(data),
        fingerprint_sha256,
        details,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_details_are_read_and_mismatched_keys_are_refused() {
        let pem = generate("MAY-KE-TOAN").unwrap();
        let material = load(&pem).unwrap();
        let details = &material.details;
        assert_eq!(
            (
                details.subject.as_str(),
                details.issuer.as_str(),
                details.self_signed
            ),
            ("FyleServer", "FyleServer", true)
        );
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let years = (details.not_after_ms - now_ms) as f64 / (365.25 * 86_400_000.0);
        assert!((9.9..10.1).contains(&years), "{years}");

        // Khóa riêng của chứng chỉ khác: không dùng chung được.
        let other = generate("MAY-KHAC").unwrap();
        let mixed = TlsPem {
            certificate: pem.certificate.clone(),
            private_key: other.private_key,
        };
        assert!(matches!(load(&mixed), Err(TlsCertError::Config(_))));
        let garbage = TlsPem {
            certificate: "không phải PEM".to_string(),
            private_key: pem.private_key,
        };
        assert!(matches!(load(&garbage), Err(TlsCertError::Pem(_))));
    }

    #[test]
    fn generated_certificate_loads_with_a_stable_fingerprint() {
        let pem = generate("MAY-KE-TOAN").unwrap();
        assert!(pem.certificate.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(pem.private_key.contains("PRIVATE KEY-----"));
        let material = load(&pem).unwrap();
        // 32 byte SHA-256: 64 chữ số hex và 31 dấu hai chấm.
        assert_eq!(material.fingerprint_sha256.len(), 95);
        assert!(material
            .fingerprint_sha256
            .split(':')
            .all(|pair| pair.len() == 2 && pair.chars().all(|c| c.is_ascii_hexdigit())));
        assert_eq!(
            load(&pem).unwrap().fingerprint_sha256,
            material.fingerprint_sha256
        );
        assert_eq!(material.data.send_tls13_tickets, 0);
        assert!(material.control.send_tls13_tickets > 0);

        let other = generate("MAY-KE-TOAN").unwrap();
        assert_ne!(
            load(&other).unwrap().fingerprint_sha256,
            material.fingerprint_sha256
        );
    }

    #[test]
    fn broken_or_mismatched_material_is_rejected() {
        let pem = generate("a").unwrap();
        let other = generate("b").unwrap();
        assert!(matches!(
            load(&TlsPem {
                certificate: "not pem".into(),
                private_key: pem.private_key.clone()
            }),
            Err(TlsCertError::Pem(_))
        ));
        assert!(matches!(
            load(&TlsPem {
                certificate: pem.certificate.clone(),
                private_key: String::new()
            }),
            Err(TlsCertError::Pem(_))
        ));
        // Khóa không khớp chứng chỉ.
        assert!(matches!(
            load(&TlsPem {
                certificate: pem.certificate,
                private_key: other.private_key
            }),
            Err(TlsCertError::Config(_))
        ));
    }
}
