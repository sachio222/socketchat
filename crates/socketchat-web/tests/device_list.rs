//! The signed, numbered, dated list of the devices that may answer.

use socketchat_core::keys::KeyPair;
use socketchat_web::list::{Device, DeviceList, ListError, Newest, SignedList, DAY, MAX_DEVICES};

const NOW: u64 = 1_800_000_000;

fn devices(n: usize) -> Vec<Device> {
    (0..n)
        .map(|_| Device {
            key: KeyPair::generate().public(),
            added_unix: NOW,
        })
        .collect()
}

fn signed(site: &KeyPair, number: u64, at: u64, devices: Vec<Device>) -> SignedList {
    DeviceList {
        site: site.public(),
        number,
        signed_unix: at,
        devices,
    }
    .sign(site)
}

#[test]
fn a_list_signed_by_the_site_key_is_taken() {
    let site = KeyPair::generate();
    let d = devices(2);
    let mut n = Newest::default();
    n.take(&site.public(), &signed(&site, 1, NOW, d.clone()), NOW)
        .unwrap();
    assert_eq!(n.list().unwrap().devices, d);
}

#[test]
fn a_list_signed_by_anyone_else_is_refused() {
    let (site, server) = (KeyPair::generate(), KeyPair::generate());
    let mut n = Newest::default();
    // The server signs its own list and claims the site's name on it.
    let forged = DeviceList {
        site: site.public(),
        number: 1,
        signed_unix: NOW,
        devices: devices(1),
    }
    .sign(&server);
    assert_eq!(
        n.take(&site.public(), &forged, NOW),
        Err(ListError::BadSignature)
    );
    // Or it offers a list that is honest, for another site.
    let other = signed(&server, 1, NOW, devices(1));
    assert_eq!(
        n.take(&site.public(), &other, NOW),
        Err(ListError::BadSignature)
    );
    assert!(n.list().is_none());
}

#[test]
fn one_changed_byte_anywhere_is_refused() {
    let site = KeyPair::generate();
    let good = signed(&site, 1, NOW, devices(2));
    for i in 0..good.body.len() {
        let mut bad = good.clone();
        bad.body[i] ^= 1;
        assert!(
            Newest::default().take(&site.public(), &bad, NOW).is_err(),
            "byte {i}"
        );
    }
}

#[test]
fn an_older_list_is_refused_after_a_newer_one() {
    let site = KeyPair::generate();
    let (phone, stolen) = (devices(1), devices(1));
    let both = [phone.clone(), stolen].concat();
    let old = signed(&site, 4, NOW, both);
    let new = signed(&site, 5, NOW + 10, phone);
    let mut n = Newest::default();
    n.take(&site.public(), &old, NOW).unwrap();
    n.take(&site.public(), &new, NOW + 10).unwrap();
    assert_eq!(n.take(&site.public(), &old, NOW + 20), Err(ListError::Old));
    assert_eq!(n.list().unwrap().number, 5);
}

#[test]
fn two_lists_with_one_number_are_not_both_taken() {
    let site = KeyPair::generate();
    let a = signed(&site, 3, NOW, devices(1));
    let b = signed(&site, 3, NOW, devices(1));
    let mut n = Newest::default();
    n.take(&site.public(), &a, NOW).unwrap();
    n.take(&site.public(), &a, NOW).unwrap();
    assert_eq!(n.take(&site.public(), &b, NOW), Err(ListError::Changed));
}

#[test]
fn a_list_older_than_thirty_days_is_refused() {
    let site = KeyPair::generate();
    let l = signed(&site, 1, NOW, devices(1));
    let mut n = Newest::default();
    n.take(&site.public(), &l, NOW + 30 * DAY).unwrap();
    assert!(n.fresh(NOW + 30 * DAY));
    assert!(!n.fresh(NOW + 30 * DAY + 1));
    let mut n = Newest::default();
    assert_eq!(
        n.take(&site.public(), &l, NOW + 30 * DAY + 1),
        Err(ListError::Expired)
    );
}

#[test]
fn a_date_in_the_future_cannot_stretch_the_thirty_days() {
    let site = KeyPair::generate();
    let l = signed(&site, 1, NOW + 2 * DAY, devices(1));
    assert_eq!(
        Newest::default().take(&site.public(), &l, NOW),
        Err(ListError::FromTheFuture)
    );
    // A clock a few hours out still works.
    let l = signed(&site, 1, NOW + DAY / 2, devices(1));
    Newest::default().take(&site.public(), &l, NOW).unwrap();
}

#[test]
fn a_list_names_between_one_and_eight_different_devices() {
    let site = KeyPair::generate();
    let take = |d| Newest::default().take(&site.public(), &signed(&site, 1, NOW, d), NOW);
    assert_eq!(take(vec![]), Err(ListError::Devices));
    assert_eq!(take(devices(MAX_DEVICES + 1)), Err(ListError::Devices));
    let one = devices(1);
    assert_eq!(take([one.clone(), one].concat()), Err(ListError::Devices));
    take(devices(MAX_DEVICES)).unwrap();
}

#[test]
fn a_signature_for_another_purpose_is_not_a_list() {
    let site = KeyPair::generate();
    let good = signed(&site, 1, NOW, devices(1));
    let reused = SignedList {
        sig: site.sign(socketchat_core::keys::CTX_AUTH, &good.body),
        body: good.body,
    };
    assert_eq!(
        Newest::default().take(&site.public(), &reused, NOW),
        Err(ListError::BadSignature)
    );
}
