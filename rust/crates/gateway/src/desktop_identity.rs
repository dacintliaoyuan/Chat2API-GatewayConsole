//! Confirm which local desktop gateway answered a health probe before a
//! supervisor attaches. This never replaces authorization on control routes.

use hmac::{Hmac, Mac};
use sha2::Sha256;

pub const CHALLENGE_HEADER: &str = "X-UM2API-Desktop-Challenge";
pub const PROOF_HEADER: &str = "X-UM2API-Desktop-Proof";
const DOMAIN: &[u8] = b"um2api.desktop.health.v1\0";

pub struct Challenge(String);

impl Challenge {
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut nonce = [0; 32];
        getrandom::getrandom(&mut nonce)?;
        Ok(Self(hex(&nonce)))
    }

    pub fn value(&self) -> &str {
        &self.0
    }

    pub fn accepts(&self, token: &str, proof: &str) -> bool {
        if proof.len() != 64 {
            return false;
        }
        answer(token, self.value()).is_some_and(|expected| {
            crate::gate::constant_time_eq(expected.as_bytes(), proof.as_bytes())
        })
    }
}

/// Build the proof for a local desktop health response using this instance's token.
/// The caller must independently enforce the listener, host and origin checks.
pub fn answer(token: &str, challenge: &str) -> Option<String> {
    if token.is_empty()
        || challenge.len() != 64
        || !challenge.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(token.as_bytes()).ok()?;
    mac.update(DOMAIN);
    mac.update(challenge.as_bytes());
    Some(hex(&mac.finalize().into_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut text, "{byte:02x}").expect("write to string");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_matches_hmac_sha256_known_vector_and_rejects_invalid_challenges() {
        assert_eq!(
            answer(
                "fixture-control-token",
                "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"
            ),
            Some("510139666e27b2044fb14321742bff5771394bf4430b4df92e94f831c525e92e".to_string())
        );
        assert!(answer("", &"a".repeat(64)).is_none());
        let non_hex = "x".repeat(64);
        let too_long = "a".repeat(65);
        for invalid in ["", "abc", non_hex.as_str(), too_long.as_str()] {
            assert!(
                answer("fixture-control-token", invalid).is_none(),
                "challenge {invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn challenge_is_random_hex_and_proof_is_bound_to_nonce_and_instance() {
        let first = Challenge::generate().expect("first challenge");
        let second = Challenge::generate().expect("second challenge");
        for challenge in [&first, &second] {
            assert_eq!(challenge.value().len(), 64);
            assert!(challenge
                .value()
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        }
        assert_ne!(first.value(), second.value());

        let proof = answer("synthetic-instance-a", first.value()).expect("proof");
        assert_eq!(proof.len(), 64);
        assert!(proof
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        assert!(first.accepts("synthetic-instance-a", &proof));
        assert!(!first.accepts("synthetic-instance-b", &proof));
        assert!(!second.accepts("synthetic-instance-a", &proof));
        assert!(!first.accepts("synthetic-instance-a", ""));
        assert!(!first.accepts("synthetic-instance-a", &"x".repeat(64)));
        assert!(!first.accepts("synthetic-instance-a", &proof[..63]));
        assert!(!first.accepts("synthetic-instance-a", &format!("{proof}0")));
    }
}
