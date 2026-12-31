//! An owner device's key packages: the public bundles customers use to add
//! it to a room while it is offline, and their private halves.

use openmls::prelude::tls_codec::Serialize as _;
use openmls::prelude::*;
use openmls_rust_crypto::OpenMlsRustCrypto;
use socketchat_core::keys::{Key, KeyPair};
use socketchat_core::suite::SUITE;

use crate::list::DAY;
use crate::room::{key_of, web_capabilities, RoomError};

/// Single-use packages a device keeps waiting on the server.
pub const KEEP: usize = 20;

/// How long a package is good for. MLS allows up to 84 days.
const GOOD_FOR: u64 = 80 * DAY;

/// Packages count as valid from a day before they were made, so a
/// customer's clock may run that far behind.
const BACKDATED: u64 = DAY;

/// The private halves of a device's packages.
#[derive(Default)]
pub struct Packages {
    p: OpenMlsRustCrypto,
}

pub(crate) type Kv = Vec<(Vec<u8>, Vec<u8>)>;

pub(crate) fn dump(p: &OpenMlsRustCrypto) -> Kv {
    let m = p.storage().values.read().unwrap_or_else(|e| e.into_inner());
    let mut kv: Kv = m.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    kv.sort();
    kv
}

pub(crate) fn fill(p: &OpenMlsRustCrypto, kv: Kv) {
    let mut m = p
        .storage()
        .values
        .write()
        .unwrap_or_else(|e| e.into_inner());
    m.clear();
    m.extend(kv);
}

impl Packages {
    /// A new package for `key`. A reusable one stays good for any number
    /// of rooms, for when the single-use ones have run out.
    pub fn make(&mut self, key: &KeyPair, now: u64, reusable: bool) -> Result<Vec<u8>, RoomError> {
        let mut b = KeyPackage::builder()
            .leaf_node_capabilities(web_capabilities())
            .key_package_lifetime(Lifetime::init(now - BACKDATED, now + GOOD_FOR));
        if reusable {
            b = b.mark_as_last_resort();
        }
        b.build(SUITE, &self.p, key, key.credential())
            .map_err(RoomError::mls)?
            .key_package()
            .tls_serialize_detached()
            .map_err(RoomError::mls)
    }

    pub fn provider(&self) -> &OpenMlsRustCrypto {
        &self.p
    }

    pub fn save(&self) -> Kv {
        dump(&self.p)
    }

    pub fn load(kv: Kv) -> Packages {
        let p = OpenMlsRustCrypto::default();
        fill(&p, kv);
        Packages { p }
    }
}

/// The package in `bytes`, once it is signed, current, on the one allowed
/// suite and made by `device` itself.
pub fn check_package(
    crypto: &impl openmls_traits::crypto::OpenMlsCrypto,
    device: &Key,
    bytes: &[u8],
) -> Result<KeyPackage, RoomError> {
    use openmls::prelude::tls_codec::Deserialize as _;
    let kp = KeyPackageIn::tls_deserialize_exact(bytes)
        .map_err(|_| RoomError::BadPackage)?
        .validate(crypto, ProtocolVersion::Mls10)
        .map_err(|_| RoomError::BadPackage)?;
    if kp.ciphersuite() != SUITE || leaf_key(kp.leaf_node()) != Some(*device) {
        return Err(RoomError::BadPackage);
    }
    Ok(kp)
}

/// The key a leaf signs with, when its credential names that same key.
pub(crate) fn leaf_key(l: &LeafNode) -> Option<Key> {
    let k = key_of(l.signature_key().as_slice())?;
    (credential_key(l.credential()) == Some(k)).then_some(k)
}

pub(crate) fn credential_key(c: &Credential) -> Option<Key> {
    let b = BasicCredential::try_from(c.clone()).ok()?;
    key_of(b.identity())
}
