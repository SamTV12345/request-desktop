//! `pdf-signature-checker`
//!
//! What can be said about a signed PDF without asking anyone: whether the bytes
//! are the ones that were signed, whether the signature belongs to the certificate
//! in it, and whether anything was added afterwards. What it does **not** say is
//! whether that certificate deserves trust — that takes a list of trusted roots
//! and a look at revocation, and every caller has to show that this was not done.
use crate::{Args, Category, Kind, Tool};
use anyhow::{Context, Result, bail};
use cms::cert::CertificateChoices;
use cms::content_info::ContentInfo;
use cms::signed_data::{SignedData, SignerIdentifier, SignerInfo};
use rsa::pkcs8::DecodePublicKey;
use x509_cert::Certificate;
use x509_cert::der::asn1::{ObjectIdentifier, OctetString};
use x509_cert::der::{Decode, Encode};
use x509_cert::time::Time;

const SIGNED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.2");
const MESSAGE_DIGEST: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.4");
const SIGNING_TIME: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.5");
const COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
const SUBJECT_KEY_ID: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.14");

/// What one signature in the file came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The signed bytes are unchanged and the signature is the certificate's.
    Intact,
    /// The bytes under the signature are not the ones that were signed.
    Altered,
    /// The bytes are, but the signature is not by the key in the certificate.
    Forged,
    /// Neither was established, and why. Never to be read as "fine".
    Unchecked(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfSignature {
    pub verdict: Verdict,
    /// The certificate's common name, or its whole subject when it has none.
    pub signer: String,
    pub issuer: String,
    pub serial: String,
    pub valid_from: String,
    pub valid_until: String,
    /// What the signer's own clock said; nobody vouches for it.
    pub signed_at: Option<String>,
    /// Issued by itself, so nobody else vouches for the name either.
    pub self_signed: bool,
    pub algorithm: String,
    /// Whether the signature covers the file to its last byte. When it does not,
    /// something was added after signing: another signature, or other content.
    pub whole_file: bool,
}

/// Every signature in `pdf`, in file order. Empty for an unsigned document.
pub fn pdf_signatures(pdf: &[u8]) -> Result<Vec<PdfSignature>> {
    // The header may be preceded by a little junk; readers accept it, so do we.
    if !pdf[..pdf.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        bail!("this is not a PDF file");
    }
    Ok(byte_ranges(pdf)
        .into_iter()
        .map(|range| check(pdf, range))
        .collect())
}

/// Each `/ByteRange [a b c d]`.
///
/// Found by looking for it, without parsing the document: the signature has to
/// name offsets in the file as it is, so its dictionary can stand neither in a
/// compressed stream nor behind encryption.
fn byte_ranges(pdf: &[u8]) -> Vec<[usize; 4]> {
    const KEY: &[u8] = b"/ByteRange";
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = pdf[at..].windows(KEY.len()).position(|w| w == KEY) {
        at += found + KEY.len();
        let rest = &pdf[at..pdf.len().min(at + 200)];
        let Some(open) = rest.iter().position(|b| !b.is_ascii_whitespace()) else {
            continue;
        };
        let Some(close) = rest.iter().position(|b| *b == b']') else {
            continue;
        };
        if rest[open] != b'[' || close < open {
            continue;
        }
        let numbers: Option<Vec<usize>> = std::str::from_utf8(&rest[open + 1..close])
            .ok()
            .and_then(|s| s.split_whitespace().map(|n| n.parse().ok()).collect());
        if let Some(Ok(range)) = numbers.map(<[usize; 4]>::try_from) {
            out.push(range);
        }
    }
    out
}

fn check(pdf: &[u8], range: [usize; 4]) -> PdfSignature {
    inspect(pdf, range).unwrap_or_else(|e| PdfSignature {
        verdict: Verdict::Unchecked(format!("{e:#}")),
        signer: String::new(),
        issuer: String::new(),
        serial: String::new(),
        valid_from: String::new(),
        valid_until: String::new(),
        signed_at: None,
        self_signed: false,
        algorithm: String::new(),
        whole_file: false,
    })
}

fn inspect(pdf: &[u8], [a, len_a, c, len_c]: [usize; 4]) -> Result<PdfSignature> {
    let end_a = a.checked_add(len_a).context("the signed range overflows")?;
    let end_c = c.checked_add(len_c).context("the signed range overflows")?;
    // The one gap in a signed file is the signature itself. A range that leaves
    // out anything else would call a document unchanged whose changes it skips.
    if a != 0 || end_a > c || end_c > pdf.len() {
        bail!("the signed range does not fit the file");
    }
    let gap = pdf[end_a..c].trim_ascii();
    let hex = gap
        .strip_prefix(b"<")
        .and_then(|g| g.strip_suffix(b">"))
        .context("the signed range leaves out more than the signature")?;
    let der = unhex(hex)?;
    let signed = signed_data(&der)?;
    let signer = signed
        .signer_infos
        .0
        .iter()
        .next()
        .context("the signature names no signer")?;
    let certificate = certificate_of(&signed, signer).context("the certificate is missing")?;
    let tbs = &certificate.tbs_certificate;

    let content = [&pdf[..end_a], &pdf[c..end_c]];
    let digest = Digest::of(&signer.digest_alg.oid)?;
    let (verdict, algorithm) = match verify(signer, certificate, digest, &content) {
        Ok(done) => done,
        Err(e) => (Verdict::Unchecked(format!("{e:#}")), String::new()),
    };
    Ok(PdfSignature {
        verdict,
        signer: name(&tbs.subject),
        issuer: name(&tbs.issuer),
        serial: tbs
            .serial_number
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        valid_from: time(&tbs.validity.not_before),
        valid_until: time(&tbs.validity.not_after),
        signed_at: attribute::<Time>(signer, &SIGNING_TIME).map(|t| time(&t)),
        self_signed: tbs.subject == tbs.issuer,
        algorithm,
        whole_file: pdf[end_c..].trim_ascii().is_empty(),
    })
}

/// The CMS object in the padded hex string. The space for it is reserved before
/// signing and filled with zeros, so the object ends where its own length says.
fn signed_data(padded: &[u8]) -> Result<SignedData> {
    use x509_cert::der::{Header, Reader, SliceReader};
    let mut reader = SliceReader::new(padded).context("the signature is empty")?;
    let header = Header::decode(&mut reader).context("the signature is not readable")?;
    let len = usize::try_from(reader.position())? + usize::try_from(header.length)?;
    let der = padded.get(..len).context("the signature is cut off")?;
    let info = ContentInfo::from_der(der).context("the signature is not readable")?;
    if info.content_type != SIGNED_DATA {
        bail!("this kind of signature is not supported");
    }
    info.content
        .decode_as()
        .context("the signature is not readable")
}

fn certificate_of<'a>(signed: &'a SignedData, signer: &SignerInfo) -> Option<&'a Certificate> {
    signed
        .certificates
        .as_ref()?
        .0
        .iter()
        .filter_map(|c| match c {
            CertificateChoices::Certificate(c) => Some(c),
            CertificateChoices::Other(_) => None,
        })
        .find(|c| match &signer.sid {
            SignerIdentifier::IssuerAndSerialNumber(id) => {
                c.tbs_certificate.issuer == id.issuer
                    && c.tbs_certificate.serial_number == id.serial_number
            }
            SignerIdentifier::SubjectKeyIdentifier(id) => c
                .tbs_certificate
                .extensions
                .iter()
                .flatten()
                .filter(|e| e.extn_id == SUBJECT_KEY_ID)
                .filter_map(|e| OctetString::from_der(e.extn_value.as_bytes()).ok())
                .any(|found| found == id.0),
        })
}

fn verify(
    signer: &SignerInfo,
    certificate: &Certificate,
    digest: Digest,
    content: &[&[u8]],
) -> Result<(Verdict, String)> {
    let of_content = digest.hash(content);
    // With signed attributes the signature is over those, and they hold the
    // document's digest; without them it is over the document itself.
    let signed_hash = match &signer.signed_attrs {
        Some(attributes) => {
            let claimed = attribute::<OctetString>(signer, &MESSAGE_DIGEST)
                .context("the signature holds no digest")?;
            if claimed.as_bytes() != of_content {
                return Ok((Verdict::Altered, String::new()));
            }
            digest.hash(&[&attributes.to_der()?])
        }
        None => of_content,
    };
    let key = certificate
        .tbs_certificate
        .subject_public_key_info
        .to_der()?;
    let bits = certificate
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .as_bytes()
        .context("the public key is not readable")?;
    let signature = signer.signature.as_bytes();
    let oid = signer.signature_algorithm.oid.to_string();
    let (good, algorithm) = match oid.as_str() {
        // rsaEncryption, and the shaXWithRSAEncryption family.
        "1.2.840.113549.1.1.1"
        | "1.2.840.113549.1.1.5"
        | "1.2.840.113549.1.1.11"
        | "1.2.840.113549.1.1.12"
        | "1.2.840.113549.1.1.13" => {
            let key = rsa::RsaPublicKey::from_public_key_der(&key).context("not an RSA key")?;
            (
                key.verify(digest.pkcs1v15(), &signed_hash, signature)
                    .is_ok(),
                format!("RSA-{}, {}", key_bits(&key), digest.name()),
            )
        }
        "1.2.840.113549.1.1.10" => {
            let key = rsa::RsaPublicKey::from_public_key_der(&key).context("not an RSA key")?;
            let parameters = signer
                .signature_algorithm
                .parameters
                .as_ref()
                .context("the RSA-PSS parameters are missing")?
                .to_der()?;
            let parameters = rsa::pkcs1::RsaPssParams::try_from(parameters.as_slice())
                .context("the RSA-PSS parameters are not readable")?;
            (
                key.verify(
                    digest.pss(usize::from(parameters.salt_len)),
                    &signed_hash,
                    signature,
                )
                .is_ok(),
                format!("RSA-PSS-{}, {}", key_bits(&key), digest.name()),
            )
        }
        "1.2.840.10045.4.1"
        | "1.2.840.10045.4.3.2"
        | "1.2.840.10045.4.3.3"
        | "1.2.840.10045.4.3.4" => ecdsa(certificate, bits, &signed_hash, signature, digest)?,
        other => bail!("the signature algorithm {other} is not supported"),
    };
    let verdict = if good {
        Verdict::Intact
    } else {
        Verdict::Forged
    };
    Ok((verdict, algorithm))
}

fn ecdsa(
    certificate: &Certificate,
    point: &[u8],
    hash: &[u8],
    signature: &[u8],
    digest: Digest,
) -> Result<(bool, String)> {
    let curve: ObjectIdentifier = certificate
        .tbs_certificate
        .subject_public_key_info
        .algorithm
        .parameters
        .as_ref()
        .context("the key names no curve")?
        .decode_as()
        .context("the key names no curve")?;
    Ok(match curve.to_string().as_str() {
        "1.2.840.10045.3.1.7" => {
            use p256::ecdsa::signature::hazmat::PrehashVerifier as _;
            let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(point)
                .map_err(|_| anyhow::anyhow!("the public key is not readable"))?;
            let good = p256::ecdsa::DerSignature::try_from(signature)
                .is_ok_and(|s| key.verify_prehash(hash, &s).is_ok());
            (good, format!("ECDSA P-256, {}", digest.name()))
        }
        "1.3.132.0.34" => {
            use p384::ecdsa::signature::hazmat::PrehashVerifier as _;
            let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(point)
                .map_err(|_| anyhow::anyhow!("the public key is not readable"))?;
            let good = p384::ecdsa::DerSignature::try_from(signature)
                .is_ok_and(|s| key.verify_prehash(hash, &s).is_ok());
            (good, format!("ECDSA P-384, {}", digest.name()))
        }
        other => bail!("the curve {other} is not supported"),
    })
}

fn key_bits(key: &rsa::RsaPublicKey) -> usize {
    use rsa::traits::PublicKeyParts as _;
    key.size() * 8
}

#[derive(Clone, Copy)]
enum Digest {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Digest {
    fn of(oid: &ObjectIdentifier) -> Result<Self> {
        Ok(match oid.to_string().as_str() {
            "1.3.14.3.2.26" => Self::Sha1,
            "2.16.840.1.101.3.4.2.1" => Self::Sha256,
            "2.16.840.1.101.3.4.2.2" => Self::Sha384,
            "2.16.840.1.101.3.4.2.3" => Self::Sha512,
            other => bail!("the digest {other} is not supported"),
        })
    }

    fn name(self) -> &'static str {
        match self {
            // Said here because the verdict alone would not: SHA-1 collisions
            // have been practical since 2017.
            Self::Sha1 => "SHA-1 (broken)",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    fn hash(self, parts: &[&[u8]]) -> Vec<u8> {
        fn run<D: rsa::sha2::Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let mut hasher = D::new();
            for part in parts {
                hasher.update(part);
            }
            hasher.finalize().to_vec()
        }
        match self {
            Self::Sha1 => run::<sha1::Sha1>(parts),
            Self::Sha256 => run::<rsa::sha2::Sha256>(parts),
            Self::Sha384 => run::<rsa::sha2::Sha384>(parts),
            Self::Sha512 => run::<rsa::sha2::Sha512>(parts),
        }
    }

    fn pkcs1v15(self) -> rsa::Pkcs1v15Sign {
        match self {
            Self::Sha1 => rsa::Pkcs1v15Sign::new::<sha1::Sha1>(),
            Self::Sha256 => rsa::Pkcs1v15Sign::new::<rsa::sha2::Sha256>(),
            Self::Sha384 => rsa::Pkcs1v15Sign::new::<rsa::sha2::Sha384>(),
            Self::Sha512 => rsa::Pkcs1v15Sign::new::<rsa::sha2::Sha512>(),
        }
    }

    fn pss(self, salt: usize) -> rsa::Pss {
        match self {
            Self::Sha1 => rsa::Pss::new_with_salt::<sha1::Sha1>(salt),
            Self::Sha256 => rsa::Pss::new_with_salt::<rsa::sha2::Sha256>(salt),
            Self::Sha384 => rsa::Pss::new_with_salt::<rsa::sha2::Sha384>(salt),
            Self::Sha512 => rsa::Pss::new_with_salt::<rsa::sha2::Sha512>(salt),
        }
    }
}

/// The value of a signed attribute that has exactly one.
fn attribute<T: for<'a> Decode<'a>>(signer: &SignerInfo, oid: &ObjectIdentifier) -> Option<T> {
    let attribute = signer
        .signed_attrs
        .as_ref()?
        .iter()
        .find(|a| a.oid == *oid)?;
    match attribute.values.as_slice() {
        [only] => T::from_der(&only.to_der().ok()?).ok(),
        _ => None,
    }
}

fn unhex(hex: &[u8]) -> Result<Vec<u8>> {
    let digits: Option<Vec<u8>> = hex
        .iter()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| char::from(*b).to_digit(16).map(|d| d as u8))
        .collect();
    let digits = digits.context("the signature is not hexadecimal")?;
    // An odd last digit counts as followed by a zero, says the PDF standard.
    Ok(digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0))
        .collect())
}

fn name(name: &x509_cert::name::Name) -> String {
    use x509_cert::der::asn1::{PrintableStringRef, Utf8StringRef};
    name.0
        .iter()
        .flat_map(|rdn| rdn.0.iter())
        .filter(|part| part.oid == COMMON_NAME)
        .find_map(|part| {
            let value = &part.value;
            (value.decode_as::<Utf8StringRef>().map(|s| s.to_string()))
                .or_else(|_| {
                    value
                        .decode_as::<PrintableStringRef>()
                        .map(|s| s.to_string())
                })
                .ok()
        })
        .unwrap_or_else(|| name.to_string())
}

fn time(time: &Time) -> String {
    let t = time.to_date_time();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        t.year(),
        t.month(),
        t.day(),
        t.hour(),
        t.minutes()
    )
}

pub(crate) fn run_pdf_signature(_: &Args) -> Result<String> {
    // it-tools: a drag-and-drop .pdf upload, then one panel per embedded
    // signature. No text input at all, hence no fields and Kind::Custom.
    bail!("needs bespoke UI: pick or drop a PDF to see the signatures in it")
}

pub static TOOL: Tool = Tool {
    id: "pdf-signature-checker",
    name: "PDF signature checker",
    description: "Verify the digital signatures embedded in a PDF file.",
    category: Category::Crypto,
    keywords: &["pdf", "signature", "certificate", "verify", "sign"],
    fields: &[],
    kind: Kind::Custom,
    run: run_pdf_signature,
};

/// The files in `tests/pdf` were signed with pyHanko 0.x and throwaway keys.
#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: &[u8] = include_bytes!("../tests/pdf/plain.pdf");
    const RSA: &[u8] = include_bytes!("../tests/pdf/rsa.pdf");
    const TWO: &[u8] = include_bytes!("../tests/pdf/two.pdf");
    const P384: &[u8] = include_bytes!("../tests/pdf/p384.pdf");
    const PSS: &[u8] = include_bytes!("../tests/pdf/pss.pdf");

    fn only(pdf: &[u8]) -> PdfSignature {
        let mut all = pdf_signatures(pdf).unwrap();
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    /// `pdf` with the first `from` replaced by the equally long `to`.
    fn swap(pdf: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len());
        let at = pdf.windows(from.len()).position(|w| w == from).unwrap();
        let mut out = pdf.to_vec();
        out[at..at + to.len()].copy_from_slice(to);
        out
    }

    #[test]
    fn a_signed_file_is_intact_and_names_its_signer() {
        let s = only(RSA);
        assert_eq!(s.verdict, Verdict::Intact);
        assert_eq!(s.signer, "Ada");
        assert_eq!(s.serial, "1267");
        assert_eq!(s.algorithm, "RSA-2048, SHA-256");
        assert_eq!(s.valid_from, "2025-01-01 00:00 UTC");
        assert!(s.self_signed && s.whole_file && s.signed_at.is_some());
    }

    #[test]
    fn the_other_algorithms_verify_too() {
        assert_eq!(only(P384).verdict, Verdict::Intact);
        assert_eq!(only(P384).algorithm, "ECDSA P-384, SHA-384");
        assert_eq!(only(PSS).verdict, Verdict::Intact);
        assert_eq!(only(PSS).algorithm, "RSA-PSS-2048, SHA-512");
    }

    /// The first signature is still good, and it says that it no longer speaks for
    /// the whole file.
    #[test]
    fn a_second_signature_leaves_the_first_intact_but_not_whole() {
        let all = pdf_signatures(TWO).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|s| s.verdict == Verdict::Intact));
        assert_eq!((all[0].whole_file, all[1].whole_file), (false, true));
        assert_eq!(all[1].signer, "Linus");
        assert_eq!(all[1].algorithm, "ECDSA P-256, SHA-256");
    }

    #[test]
    fn a_changed_byte_is_altered_in_every_file() {
        for pdf in [RSA, P384, PSS] {
            assert_eq!(
                only(&swap(pdf, b"%PDF-1.7", b"%PDF-1.6")).verdict,
                Verdict::Altered
            );
        }
    }

    /// The document's digest is right, the signature over it is not: one flipped
    /// bit in the signature value, which is the last thing before the padding.
    #[test]
    fn a_signature_by_another_key_is_forged() {
        for pdf in [RSA, P384, PSS] {
            let [_, a, c, _] = byte_ranges(pdf)[0];
            let last = pdf[a..c]
                .iter()
                .rposition(|b| b.is_ascii_hexdigit() && *b != b'0')
                .unwrap()
                + a;
            let mut forged = pdf.to_vec();
            forged[last] = if pdf[last] == b'1' { b'2' } else { b'1' };
            assert_eq!(only(&forged).verdict, Verdict::Forged);
        }
    }

    /// A range that skips more than the signature must not pass as intact.
    #[test]
    fn a_range_with_a_hole_is_not_accepted() {
        let [_, a, c, d] = byte_ranges(RSA)[0];
        let from = format!("[0 {a} {c} {d}]");
        let to = format!("[0 {} {c} {d}]", a - 9);
        assert_eq!(from.len(), to.len());
        let s = only(&swap(RSA, from.as_bytes(), to.as_bytes()));
        assert!(matches!(s.verdict, Verdict::Unchecked(_)), "{s:?}");
    }

    #[test]
    fn appended_content_shows() {
        let mut more = RSA.to_vec();
        more.extend_from_slice(b"\n9 0 obj\n<<>>\nendobj\n");
        let s = only(&more);
        assert_eq!(s.verdict, Verdict::Intact);
        assert!(!s.whole_file);
    }

    #[test]
    fn no_signature_and_no_pdf_are_different_answers() {
        assert_eq!(pdf_signatures(PLAIN).unwrap(), []);
        assert!(pdf_signatures(b"hello").is_err());
        assert!(pdf_signatures(b"").is_err());
    }

    #[test]
    fn nonsense_never_panics() {
        for tail in [
            "/ByteRange [0 0 0 0]",
            "/ByteRange [0 99999999999999999999 1 1]",
            "/ByteRange [0 18446744073709551615 18446744073709551615 1]",
            "/ByteRange [0 9 11 4] <>",
            "/ByteRange ]",
            "/ByteRange",
        ] {
            let pdf = format!("%PDF-1.7\n{tail}");
            for s in pdf_signatures(pdf.as_bytes()).unwrap() {
                assert!(matches!(s.verdict, Verdict::Unchecked(_)));
            }
        }
        for cut in (0..RSA.len()).step_by(97) {
            let _ = pdf_signatures(&RSA[..cut]);
        }
    }
}
