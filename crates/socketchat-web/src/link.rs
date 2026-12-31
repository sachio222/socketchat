//! Inbox links: a private link that adds one phone or computer.
//!
//! The link holds the site's public key and a random secret, after the `#`,
//! which browsers do not send to a server. The secret gives a signing key;
//! the server and the device that made the link keep only its public half.
//! So the server can see that a link was used but cannot use it, and the
//! owner's device checks for itself that whoever asks held the link.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_rust_crypto::OpenMlsRustCrypto;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use socketchat_core::appmsg::{AppMsg, Extension as AppExtension};
use socketchat_core::keys::{invite_signing_key, verify, Key, KeyPair};
use zeroize::Zeroizing;

use crate::list::{SignedList, DAY};
use crate::packages::{check_package, credential_key, Packages};
use crate::room::{join_config, join_group, web_capabilities, RoomError};
use crate::wire::{Admission, LinkUse};

/// A new device's request, signed with the key from the link: the message
/// is `site || device || SHA-256(package)`.
pub const CTX_LINK: &[u8] = b"socketchat/v1/web-inbox-link";

pub const LINK_GOOD_FOR: u64 = DAY;

/// Marks the message that hands over the site key.
const NAMESPACE: &str = "web";
const SITE_KEY: &str = "site-key";

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("the request was not made with this link")]
    Forged,
    #[error("the link has run out")]
    Expired,
}

/// The link itself. Whoever holds it can ask to join the inbox.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxLink {
    pub site: Key,
    secret: [u8; 32],
}

impl std::fmt::Debug for InboxLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InboxLink(secret)")
    }
}

/// What the device that made a link keeps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeLink {
    pub link: [u8; 16],
    pub key: Key,
    pub site: Key,
    pub expires_unix: u64,
}

fn link_id(key: &Key) -> [u8; 16] {
    let h: [u8; 32] = Sha256::digest(key.0).into();
    let mut id = [0u8; 16];
    id.copy_from_slice(&h[..16]);
    id
}

fn request(site: &Key, device: &Key, package: &[u8]) -> Vec<u8> {
    [
        site.0.as_slice(),
        &device.0,
        Sha256::digest(package).as_slice(),
    ]
    .concat()
}

/// Whether `u` was signed by the link whose public key is `key`.
pub fn link_use_ok(key: &Key, site: &Key, u: &LinkUse) -> bool {
    u.link == link_id(key) && verify(key, CTX_LINK, &request(site, &u.device, &u.package), &u.sig)
}

impl InboxLink {
    pub fn new(site: &Key, now: u64) -> (InboxLink, MadeLink) {
        let mut secret = [0u8; 32];
        OsRng.fill_bytes(&mut secret);
        let l = InboxLink {
            site: *site,
            secret,
        };
        let key = invite_signing_key(&l.secret).public();
        let made = MadeLink {
            link: link_id(&key),
            key,
            site: *site,
            expires_unix: now + LINK_GOOD_FOR,
        };
        (l, made)
    }

    /// The part of the address after `#`.
    pub fn fragment(&self) -> String {
        URL_SAFE_NO_PAD.encode([self.site.0, self.secret].concat())
    }

    pub fn parse(s: &str) -> Option<InboxLink> {
        let b = Zeroizing::new(URL_SAFE_NO_PAD.decode(s).ok()?);
        if b.len() != 64 {
            return None;
        }
        let (mut site, mut secret) = ([0u8; 32], [0u8; 32]);
        site.copy_from_slice(&b[..32]);
        secret.copy_from_slice(&b[32..]);
        Some(InboxLink {
            site: Key(site),
            secret,
        })
    }

    /// The request a new device sends: its own fresh key, a package to be
    /// answered with, and the link's signature over both.
    pub fn ask(
        &self,
        packs: &mut Packages,
        device: &KeyPair,
        now: u64,
    ) -> Result<LinkUse, RoomError> {
        let signing = invite_signing_key(&self.secret);
        let package = packs.make(device, now, false)?;
        let device = device.public();
        Ok(LinkUse {
            link: link_id(&signing.public()),
            sig: signing.sign(CTX_LINK, &request(&self.site, &device, &package)),
            device,
            package,
        })
    }
}

impl MadeLink {
    /// Checks a request against this device's own record of the link.
    pub fn check(&self, u: &LinkUse, now: u64) -> Result<(), LinkError> {
        if !link_use_ok(&self.key, &self.site, u) {
            return Err(LinkError::Forged);
        }
        if now > self.expires_unix {
            return Err(LinkError::Expired);
        }
        Ok(())
    }
}

/// Six digits both screens show, so the owner can tell their own phone
/// from someone else who got hold of the link.
pub fn compare_code(device: &Key) -> String {
    let h: [u8; 32] = Sha256::digest([CTX_LINK, &device.0].concat()).into();
    let n = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// Locks the site key for the device in `u`, in an MLS group that holds the
/// two devices only. `list` must already name the new device.
pub fn admit(
    site: &KeyPair,
    me: &KeyPair,
    list: SignedList,
    u: &LinkUse,
) -> Result<Admission, RoomError> {
    let p = OpenMlsRustCrypto::default();
    let kp = check_package(p.crypto(), &u.device, &u.package)?;
    let cfg = MlsGroupCreateConfig::builder()
        .ciphersuite(socketchat_core::suite::SUITE)
        .capabilities(web_capabilities())
        .wire_format_policy(join_config().wire_format_policy())
        .use_ratchet_tree_extension(true)
        .padding_size(socketchat_core::suite::PADDING_BLOCK)
        .build();
    let mut g = MlsGroup::new(&p, me, &cfg, me.credential()).map_err(RoomError::mls)?;
    let (_, welcome, _) = g.add_members(&p, me, &[kp]).map_err(RoomError::mls)?;
    g.merge_pending_commit(&p).map_err(RoomError::mls)?;
    let seed = Zeroizing::new(postcard::to_stdvec(site).map_err(RoomError::mls)?);
    let m = Zeroizing::new(
        AppMsg::Extension(AppExtension {
            namespace: NAMESPACE.into(),
            kind: SITE_KEY.into(),
            version: 1,
            body: seed.to_vec(),
            summary: None,
        })
        .encode(),
    );
    Ok(Admission {
        list,
        welcome: welcome.tls_serialize_detached().map_err(RoomError::mls)?,
        secret: g
            .create_message(&p, me, &m)
            .map_err(RoomError::mls)?
            .tls_serialize_detached()
            .map_err(RoomError::mls)?,
    })
}

/// Opens the site key as the new device. It is taken only from a device on
/// the list, and only when it is the key the link named.
pub fn receive(
    packs: &mut Packages,
    me: &KeyPair,
    site: &Key,
    a: &Admission,
) -> Result<KeyPair, RoomError> {
    let list = a.list.open(site)?;
    if !list.has(&me.public()) {
        return Err(RoomError::NotOnList);
    }
    let (p, mut g) = join_group(packs, &a.welcome)?;
    let m = MlsMessageIn::tls_deserialize_exact(&a.secret)
        .map_err(RoomError::mls)?
        .try_into_protocol_message()
        .map_err(RoomError::mls)?;
    let done = g.process_message(&p, m).map_err(RoomError::mls)?;
    let from = credential_key(done.credential()).ok_or(RoomError::Outsider)?;
    if from == me.public() || !list.has(&from) {
        return Err(RoomError::NotOnList);
    }
    let ProcessedMessageContent::ApplicationMessage(m) = done.into_content() else {
        return Err(RoomError::NotAllowed);
    };
    let bytes = Zeroizing::new(m.into_bytes());
    let Some(AppMsg::Extension(e)) = AppMsg::decode(&bytes) else {
        return Err(RoomError::NotAllowed);
    };
    if e.namespace != NAMESPACE || e.kind != SITE_KEY {
        return Err(RoomError::NotAllowed);
    }
    let body = Zeroizing::new(e.body);
    let key: KeyPair = postcard::from_bytes(&body).map_err(|_| RoomError::NotAllowed)?;
    if key.public() != *site {
        return Err(RoomError::OtherRoom);
    }
    Ok(key)
}
