//! Portable, signed export/import of the self model (the Alma Protocol promise).
//!
//! The export is a **compact JWS** (`header.payload.signature`, each base64url):
//! - header: `{ alg: EdDSA, typ, jwk }` carrying the Ed25519 **public** key, so
//!   any third party can verify integrity without a prior key exchange;
//! - payload: the `SelfBundle` (`meta` + the full event log, the source of
//!   truth, replayed on import so projected facets are reconstructed, not
//!   trusted);
//! - signature: Ed25519 over `header.payload`.
//!
//! Key custody (where the private key lives) is the caller's concern; this
//! module is filesystem-agnostic and only signs/verifies in memory.

use anyhow::{anyhow, ensure, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::model::Event;

/// Schema version of the exported bundle; import refuses a mismatch.
pub const SCHEMA_VERSION: u32 = 1;

const ALG: &str = "EdDSA";
const TYP: &str = "alma-self+jws";
const KEY_TYPE: &str = "OKP";
const CURVE: &str = "Ed25519";

/// An Ed25519 keypair that signs a self export. The 32-byte seed is the secret.
pub struct SelfKey {
    signing: SigningKey,
}

impl SelfKey {
    /// Generates a fresh keypair from the OS CSPRNG.
    pub fn generate() -> Result<Self> {
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|err| anyhow!("key generation failed: {err}"))?;
        Ok(Self {
            signing: SigningKey::from_bytes(&seed),
        })
    }

    /// Rebuilds a keypair from its 32-byte seed (as persisted by the caller).
    #[must_use]
    pub fn from_bytes(seed: &[u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(seed),
        }
    }

    /// The 32-byte secret seed, for the caller to persist securely.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }

    /// The 32-byte Ed25519 public key.
    #[must_use]
    pub fn public_bytes(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }
}

/// Metadata describing an exported bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BundleMeta {
    /// Bundle schema version, for forward compatibility.
    pub schema_version: u32,
    /// The exported subject.
    pub subject_id: String,
    /// When the bundle was exported (RFC 3339).
    pub exported_at: String,
}

/// The verified contents of an imported self export.
#[derive(Debug, Clone)]
pub struct ImportedSelf {
    /// The replayed event log.
    pub events: Vec<Event>,
    /// Bundle metadata.
    pub meta: BundleMeta,
    /// The Ed25519 public key that signed (and verified) the bundle.
    pub public_key: [u8; 32],
}

/// Signed export payload before compact-JWS encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ExportBundle {
    /// Bundle metadata.
    pub meta: BundleMeta,
    /// Full event log to replay on import.
    pub events: Vec<Event>,
}

#[derive(Serialize, Deserialize)]
struct Jwk {
    kty: String,
    crv: String,
    x: String,
}

#[derive(Serialize, Deserialize)]
struct JwsHeader {
    alg: String,
    typ: String,
    jwk: Jwk,
}

/// Exports the event log as a signed, portable compact-JWS string.
pub fn export_self(
    events: &[Event],
    subject_id: &str,
    key: &SelfKey,
    now: DateTime<Utc>,
) -> Result<String> {
    let bundle = ExportBundle {
        meta: BundleMeta {
            schema_version: SCHEMA_VERSION,
            subject_id: subject_id.to_string(),
            exported_at: now.to_rfc3339(),
        },
        events: events.to_vec(),
    };
    let header = JwsHeader {
        alg: ALG.to_string(),
        typ: TYP.to_string(),
        jwk: Jwk {
            kty: KEY_TYPE.to_string(),
            crv: CURVE.to_string(),
            x: B64.encode(key.public_bytes()),
        },
    };
    let header_b64 = B64.encode(serde_json::to_vec(&header)?);
    let payload_b64 = B64.encode(serde_json::to_vec(&bundle)?);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let signature = key.signing.sign(signing_input.as_bytes());
    Ok(format!(
        "{signing_input}.{}",
        B64.encode(signature.to_bytes())
    ))
}

/// Verifies a signed export and returns its events, metadata and public key.
/// Errors on a malformed envelope, a failed signature, or a schema mismatch.
pub fn import_self(envelope: &str) -> Result<ImportedSelf> {
    let parts: Vec<&str> = envelope.trim().split('.').collect();
    ensure!(
        parts.len() == 3,
        "envelope must have three base64url segments"
    );

    let header: JwsHeader =
        serde_json::from_slice(&B64.decode(parts[0]).context("invalid header encoding")?)
            .context("invalid header json")?;
    ensure!(header.alg == ALG, "unsupported alg: {}", header.alg);
    ensure!(header.jwk.crv == CURVE, "unsupported key curve");

    let public_key = decode_key(&header.jwk.x)?;
    let verifying = VerifyingKey::from_bytes(&public_key).context("invalid public key")?;
    let signature =
        Signature::from_slice(&B64.decode(parts[2]).context("invalid signature encoding")?)
            .context("invalid signature")?;
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    verifying
        .verify(signing_input.as_bytes(), &signature)
        .map_err(|_| anyhow!("signature verification failed"))?;

    let payload = B64.decode(parts[1]).context("invalid payload encoding")?;
    let bundle: ExportBundle = serde_json::from_slice(&payload).context("invalid payload json")?;
    ensure!(
        bundle.meta.schema_version == SCHEMA_VERSION,
        "unsupported schema_version: {}",
        bundle.meta.schema_version
    );

    Ok(ImportedSelf {
        events: bundle.events,
        meta: bundle.meta,
        public_key,
    })
}

fn decode_key(encoded: &str) -> Result<[u8; 32]> {
    let bytes = B64.decode(encoded).context("invalid jwk key encoding")?;
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| anyhow!("public key must be 32 bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Event, ValueType};
    use serde_json::json;

    fn sample_events() -> Vec<Event> {
        vec![
            Event::claim_created("s", "identity.role", json!("builder"), ValueType::Narrative),
            Event::lens_entitled("s", "big_five", None),
        ]
    }

    fn exported() -> (SelfKey, String) {
        let key = SelfKey::generate().unwrap();
        let envelope = export_self(&sample_events(), "s", &key, Utc::now()).unwrap();
        (key, envelope)
    }

    #[test]
    fn export_then_import_round_trips_events() {
        let events = sample_events();
        let key = SelfKey::generate().unwrap();
        let envelope = export_self(&events, "s", &key, Utc::now()).unwrap();

        let imported = import_self(&envelope).unwrap();
        assert_eq!(imported.events, events);
        assert_eq!(imported.meta.subject_id, "s");
        assert_eq!(imported.meta.schema_version, SCHEMA_VERSION);
        assert_eq!(imported.public_key, key.public_bytes());
    }

    #[test]
    fn seed_round_trips_through_bytes() {
        let key = SelfKey::generate().unwrap();
        let restored = SelfKey::from_bytes(&key.to_bytes());
        assert_eq!(restored.public_bytes(), key.public_bytes());
    }

    #[test]
    fn tampered_payload_fails_verification() {
        let (_key, envelope) = exported();
        let mut parts: Vec<String> = envelope.split('.').map(String::from).collect();
        let mut payload = B64.decode(&parts[1]).unwrap();
        payload[0] ^= 0x01;
        parts[1] = B64.encode(payload);
        let tampered = parts.join(".");
        assert!(import_self(&tampered).is_err());
    }

    #[test]
    fn signature_from_another_key_is_rejected() {
        let (_key, envelope) = exported();
        let parts: Vec<&str> = envelope.split('.').collect();
        let other = SelfKey::generate().unwrap();
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let forged = other.signing.sign(signing_input.as_bytes());
        let envelope = format!("{signing_input}.{}", B64.encode(forged.to_bytes()));
        assert!(import_self(&envelope).is_err());
    }

    #[test]
    fn malformed_envelope_is_rejected() {
        assert!(import_self("only.two").is_err());
        assert!(import_self("not-base64.@@@.###").is_err());
    }
}
