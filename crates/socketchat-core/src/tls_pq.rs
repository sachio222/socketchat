//! Post-quantum hybrid TLS 1.3 key exchange: `X25519MLKEM768` (IANA `0x11EC`,
//! IETF `draft-ietf-tls-ecdhe-mlkem`).
//!
//! Composes FIPS 203 ML-KEM-768 (from the RustCrypto `ml-kem` crate already
//! linked for MLS) with `ring`'s X25519 key exchange inside a `rustls`
//! [`CryptoProvider`]. New peers negotiate `X25519MLKEM768` in one round trip;
//! because the client also exposes the X25519 hybrid component, older
//! classical-only peers fall back to `X25519` in one round trip as well.

use std::sync::{Arc, OnceLock};

use ml_kem::array::Array;
use ml_kem::ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey};
use ml_kem::{Decapsulate, FromSeed, KeyExport, MlKem768, Seed};
use rand_core::{OsRng, RngCore};
use rustls::crypto::{
    ring, ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
};
use rustls::ffdhe_groups::FfdheGroup;
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};
use zeroize::Zeroizing;

const INVALID_KEY_SHARE: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

/// Length of an ML-KEM-768 encapsulation key (FIPS 203).
pub const MLKEM768_EK_LEN: usize = 1184;
/// Length of an ML-KEM-768 ciphertext (FIPS 203).
pub const MLKEM768_CT_LEN: usize = 1088;
/// Length of an X25519 public key share.
pub const X25519_LEN: usize = 32;
/// Length of an `X25519MLKEM768` client key share (`ek_mlkem768 || pk_x25519`).
pub const CLIENT_SHARE_LEN: usize = MLKEM768_EK_LEN + X25519_LEN;
/// Length of an `X25519MLKEM768` server key share (`ct_mlkem768 || pk_x25519`).
pub const SERVER_SHARE_LEN: usize = MLKEM768_CT_LEN + X25519_LEN;

/// Hybrid `X25519MLKEM768` (`0x11EC`) key exchange group for TLS 1.3.
pub static X25519MLKEM768: &dyn SupportedKxGroup = &X25519MlKem768;

/// The `rustls` crypto provider Socketchat uses for TLS 1.3: `ring` with
/// hybrid post-quantum `X25519MLKEM768` preferred first and classical groups
/// kept for interoperability with older peers.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| {
            let mut provider = ring::default_provider();
            provider.kx_groups = vec![
                X25519MLKEM768,
                ring::kx_group::X25519,
                ring::kx_group::SECP256R1,
                ring::kx_group::SECP384R1,
            ];
            Arc::new(provider)
        })
        .clone()
}

/// Whether `group` is a post-quantum key exchange group.
pub fn is_post_quantum(group: NamedGroup) -> bool {
    group == NamedGroup::X25519MLKEM768
}

#[derive(Debug)]
struct X25519MlKem768;

impl SupportedKxGroup for X25519MlKem768 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let classical = ring::kx_group::X25519.start()?;
        let mut seed = Zeroizing::new([0u8; 64]);
        OsRng.fill_bytes(seed.as_mut());
        let (dk, ek) = MlKem768::from_seed(&Seed::from(*seed));
        let mut combined_pub_key = Vec::with_capacity(CLIENT_SHARE_LEN);
        combined_pub_key.extend_from_slice(&ek.to_bytes());
        combined_pub_key.extend_from_slice(classical.pub_key());
        Ok(Box::new(ActiveX25519MlKem768 {
            classical,
            dk,
            combined_pub_key,
        }))
    }

    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        if client_share.len() != CLIENT_SHARE_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (pq_share, classical_share) = client_share.split_at(MLKEM768_EK_LEN);
        // Validate the ML-KEM-768 encapsulation key per FIPS 203 (length and
        // modulus check on every 12-bit coefficient) before doing X25519 work.
        let ek_arr = Array::try_from(pq_share).map_err(|_| INVALID_KEY_SHARE)?;
        let ek = EncapsulationKey::new(&ek_arr).map_err(|_| INVALID_KEY_SHARE)?;
        let cl = ring::kx_group::X25519.start_and_complete(classical_share)?;

        let mut randomness = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(randomness.as_mut());
        let (ct, pq_ss) = ek.encapsulate_deterministic(&Array::from(*randomness));
        let pq_ss = Zeroizing::new(pq_ss);

        let mut pub_key = Vec::with_capacity(SERVER_SHARE_LEN);
        pub_key.extend_from_slice(ct.as_slice());
        pub_key.extend_from_slice(&cl.pub_key);

        let mut secret = Zeroizing::new(Vec::with_capacity(32 + cl.secret.secret_bytes().len()));
        secret.extend_from_slice(pq_ss.as_slice());
        secret.extend_from_slice(cl.secret.secret_bytes());

        Ok(CompletedKeyExchange {
            group: NamedGroup::X25519MLKEM768,
            pub_key,
            secret: SharedSecret::from(secret.as_slice()),
        })
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

struct ActiveX25519MlKem768 {
    classical: Box<dyn ActiveKeyExchange>,
    dk: DecapsulationKey,
    combined_pub_key: Vec<u8>,
}

impl ActiveKeyExchange for ActiveX25519MlKem768 {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        if peer_pub_key.len() != SERVER_SHARE_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (pq_share, classical_share) = peer_pub_key.split_at(MLKEM768_CT_LEN);
        let ct = Ciphertext::try_from(pq_share).map_err(|_| INVALID_KEY_SHARE)?;
        let cl = self.classical.complete(classical_share)?;
        let pq_ss = Zeroizing::new(self.dk.decapsulate(&ct));

        let mut secret = Zeroizing::new(Vec::with_capacity(32 + cl.secret_bytes().len()));
        secret.extend_from_slice(pq_ss.as_slice());
        secret.extend_from_slice(cl.secret_bytes());
        Ok(SharedSecret::from(secret.as_slice()))
    }

    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((self.classical.group(), self.classical.pub_key()))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        peer_pub_key: &[u8],
    ) -> Result<SharedSecret, Error> {
        self.classical.complete(peer_pub_key)
    }

    fn pub_key(&self) -> &[u8] {
        &self.combined_pub_key
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_key_exchange_roundtrip_and_wire_sizes() {
        let client = X25519MLKEM768.start().unwrap();
        assert_eq!(client.group(), NamedGroup::X25519MLKEM768);
        assert_eq!(client.pub_key().len(), CLIENT_SHARE_LEN);
        assert_eq!(
            client.hybrid_component().map(|(g, k)| (g, k.len())),
            Some((NamedGroup::X25519, X25519_LEN))
        );
        // The classical component sits at the tail of the client share.
        assert_eq!(
            &client.pub_key()[MLKEM768_EK_LEN..],
            client.hybrid_component().unwrap().1
        );

        let server = X25519MLKEM768.start_and_complete(client.pub_key()).unwrap();
        assert_eq!(server.group, NamedGroup::X25519MLKEM768);
        assert_eq!(server.pub_key.len(), SERVER_SHARE_LEN);
        assert_eq!(server.secret.secret_bytes().len(), 64);

        let client_secret = client.complete(&server.pub_key).unwrap();
        assert_eq!(client_secret.secret_bytes(), server.secret.secret_bytes());
    }

    #[test]
    fn hybrid_component_falls_back_to_x25519() {
        let client = X25519MLKEM768.start().unwrap();
        let (group, x25519_pk) = client.hybrid_component().unwrap();
        assert_eq!(group, NamedGroup::X25519);
        let server = ring::kx_group::X25519
            .start_and_complete(x25519_pk)
            .unwrap();
        let client_secret = client.complete_hybrid_component(&server.pub_key).unwrap();
        assert_eq!(client_secret.secret_bytes(), server.secret.secret_bytes());
    }

    #[test]
    fn malformed_shares_are_rejected() {
        assert!(X25519MLKEM768.start_and_complete(&[]).is_err());
        assert!(X25519MLKEM768
            .start_and_complete(&vec![0u8; CLIENT_SHARE_LEN - 1])
            .is_err());
        assert!(X25519MLKEM768
            .start_and_complete(&vec![0u8; CLIENT_SHARE_LEN + 1])
            .is_err());
        // Coefficients >= q (3329): all 0xFF bytes fail FIPS 203 modulus check.
        assert!(X25519MLKEM768
            .start_and_complete(&vec![0xFFu8; CLIENT_SHARE_LEN])
            .is_err());

        let client = X25519MLKEM768.start().unwrap();
        assert!(client.complete(&vec![0u8; SERVER_SHARE_LEN - 1]).is_err());
    }

    #[test]
    fn tampered_mlkem_ciphertext_changes_shared_secret() {
        let client = X25519MLKEM768.start().unwrap();
        let mut server = X25519MLKEM768.start_and_complete(client.pub_key()).unwrap();
        // Flip one bit inside the ML-KEM-768 ciphertext while keeping X25519 intact.
        server.pub_key[0] ^= 1;
        let client_secret = client.complete(&server.pub_key).unwrap();
        // The X25519 half (bytes 32..64) still matches, while ML-KEM implicit
        // rejection makes the PQ half (bytes 0..32) completely different.
        assert_eq!(
            &client_secret.secret_bytes()[32..],
            &server.secret.secret_bytes()[32..]
        );
        assert_ne!(
            &client_secret.secret_bytes()[..32],
            &server.secret.secret_bytes()[..32]
        );
    }

    #[test]
    fn tls13_only_and_preferred_in_provider() {
        assert!(X25519MLKEM768.usable_for_version(ProtocolVersion::TLSv1_3));
        assert!(!X25519MLKEM768.usable_for_version(ProtocolVersion::TLSv1_2));
        let p = crypto_provider();
        assert_eq!(p.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
        assert_eq!(p.kx_groups[1].name(), NamedGroup::X25519);
    }
}
