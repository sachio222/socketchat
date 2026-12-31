//! The devices that may answer for a website: a list signed by the site
//! key, numbered so an old one cannot come back, and dated so one that was
//! never replaced runs out.

use serde::{Deserialize, Serialize};
use socketchat_core::keys::{verify, Key, KeyPair, Sig};

/// A site key signing its device list.
pub const CTX_LIST: &[u8] = b"socketchat/v1/web-device-list";

pub const DAY: u64 = 24 * 3600;

/// How long a list is good for. A new customer has seen no earlier number,
/// so the date is what stops an old list being shown to them for ever.
pub const GOOD_FOR: u64 = 30 * DAY;

/// How far ahead of the reader's clock a list may be dated.
const AHEAD: u64 = DAY;

pub const MAX_DEVICES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub key: Key,
    pub added_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    pub site: Key,
    /// Goes up by one with every new list.
    pub number: u64,
    pub signed_unix: u64,
    pub devices: Vec<Device>,
}

/// A list as it travels: the exact bytes the site key signed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedList {
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
    pub sig: Sig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ListError {
    #[error("the device list was not signed by this site's key")]
    BadSignature,
    #[error("the device list does not read")]
    Unreadable,
    #[error("the device list must name between 1 and 8 different devices")]
    Devices,
    #[error("the device list is older than one already seen")]
    Old,
    #[error("two different device lists have the same number")]
    Changed,
    #[error("the device list is more than 30 days old")]
    Expired,
    #[error("the device list is dated in the future")]
    FromTheFuture,
}

impl DeviceList {
    pub fn sign(&self, site: &KeyPair) -> SignedList {
        let body = postcard::to_stdvec(self).expect("a device list always encodes");
        SignedList {
            sig: site.sign(CTX_LIST, &body),
            body,
        }
    }

    pub fn has(&self, k: &Key) -> bool {
        self.devices.iter().any(|d| d.key == *k)
    }

    pub fn keys(&self) -> Vec<Key> {
        self.devices.iter().map(|d| d.key).collect()
    }
}

impl SignedList {
    /// The list inside, once `site`'s signature and the list's shape check
    /// out. Says nothing about its number or its date.
    pub fn open(&self, site: &Key) -> Result<DeviceList, ListError> {
        if !verify(site, CTX_LIST, &self.body, &self.sig) {
            return Err(ListError::BadSignature);
        }
        let l: DeviceList = postcard::from_bytes(&self.body).map_err(|_| ListError::Unreadable)?;
        if l.site != *site {
            return Err(ListError::BadSignature);
        }
        let mut keys = l.keys();
        keys.sort();
        keys.dedup();
        if keys.is_empty() || keys.len() != l.devices.len() || keys.len() > MAX_DEVICES {
            return Err(ListError::Devices);
        }
        Ok(l)
    }
}

/// The newest list one browser or server has seen for a site.
#[derive(Clone, Debug, Default)]
pub struct Newest {
    held: Option<(SignedList, DeviceList)>,
}

impl Newest {
    /// Takes `offered` when it is good now and no older than the one held.
    /// Says whether it replaced anything.
    pub fn take(&mut self, site: &Key, offered: &SignedList, now: u64) -> Result<bool, ListError> {
        let l = self.check(site, offered, now)?;
        if now > l.signed_unix + GOOD_FOR {
            return Err(ListError::Expired);
        }
        Ok(self.hold(offered, l))
    }

    /// The same for the owner's devices and the server, which take a list
    /// that has run out so that a device on it can sign the next one.
    /// Customers never do.
    pub fn take_any_age(
        &mut self,
        site: &Key,
        offered: &SignedList,
        now: u64,
    ) -> Result<bool, ListError> {
        let l = self.check(site, offered, now)?;
        Ok(self.hold(offered, l))
    }

    fn check(&self, site: &Key, offered: &SignedList, now: u64) -> Result<DeviceList, ListError> {
        let l = offered.open(site)?;
        if let Some((held, old)) = &self.held {
            if l.number < old.number {
                return Err(ListError::Old);
            }
            if l.number == old.number && held.body != offered.body {
                return Err(ListError::Changed);
            }
        }
        if l.signed_unix > now + AHEAD {
            return Err(ListError::FromTheFuture);
        }
        Ok(l)
    }

    fn hold(&mut self, offered: &SignedList, l: DeviceList) -> bool {
        let new = self.held.as_ref().is_none_or(|(_, o)| o.number < l.number);
        self.held = Some((offered.clone(), l));
        new
    }

    /// Puts back a list this browser saved, whatever its date.
    pub fn restore(site: &Key, saved: Option<&SignedList>) -> Newest {
        Newest {
            held: saved.and_then(|s| Some((s.clone(), s.open(site).ok()?))),
        }
    }

    pub fn list(&self) -> Option<&DeviceList> {
        self.held.as_ref().map(|(_, l)| l)
    }

    pub fn signed(&self) -> Option<&SignedList> {
        self.held.as_ref().map(|(s, _)| s)
    }

    /// Whether the list held is still good at `now`.
    pub fn fresh(&self, now: u64) -> bool {
        self.list().is_some_and(|l| now <= l.signed_unix + GOOD_FOR)
    }
}
