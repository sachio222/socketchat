//! The private link, also shown as a QR code, that adds one device.

use socketchat_core::keys::KeyPair;
use socketchat_web::link::{admit, compare_code, receive, InboxLink, LinkError, MadeLink};
use socketchat_web::list::{Device, DeviceList, DAY};
use socketchat_web::packages::Packages;

const NOW: u64 = 1_800_000_000;

fn list(site: &KeyPair, keys: &[&KeyPair]) -> socketchat_web::list::SignedList {
    DeviceList {
        site: site.public(),
        number: 2,
        signed_unix: NOW,
        devices: keys
            .iter()
            .map(|k| Device {
                key: k.public(),
                added_unix: NOW,
            })
            .collect(),
    }
    .sign(site)
}

struct World {
    site: KeyPair,
    computer: KeyPair,
    phone: KeyPair,
    packs: Packages,
    link: InboxLink,
    made: MadeLink,
}

fn world() -> World {
    let site = KeyPair::generate();
    let (link, made) = InboxLink::new(&site.public(), NOW);
    World {
        site,
        computer: KeyPair::generate(),
        phone: KeyPair::generate(),
        packs: Packages::default(),
        link,
        made,
    }
}

fn now() -> u64 {
    socketchat_core::now_unix()
}

#[test]
fn a_link_survives_being_written_down() {
    let w = world();
    let text = w.link.fragment();
    assert!(text.len() < 100, "short enough for a QR code: {text}");
    assert_eq!(InboxLink::parse(&text), Some(w.link));
    assert_eq!(InboxLink::parse("nonsense"), None);
    assert_eq!(InboxLink::parse(&text[1..]), None);
}

#[test]
fn a_phone_with_the_link_is_let_in_and_gets_the_site_key() {
    let mut w = world();
    let ask = w.link.ask(&mut w.packs, &w.phone, now()).unwrap();
    w.made.check(&ask, NOW + 60).unwrap();
    let l = list(&w.site, &[&w.computer, &w.phone]);
    let a = admit(&w.site, &w.computer, l, &ask).unwrap();
    // What passes the server does not hold the site key's bytes.
    let seed = postcard::to_stdvec(&w.site).unwrap();
    assert!(!a.secret.windows(32).any(|x| x == seed));
    let got = receive(&mut w.packs, &w.phone, &w.link.site, &a).unwrap();
    assert_eq!(got.public(), w.site.public());
}

#[test]
fn a_server_cannot_ask_in_a_phones_name() {
    let mut w = world();
    let mut server = Packages::default();
    let sk = KeyPair::generate();
    let good = w.link.ask(&mut w.packs, &w.phone, now()).unwrap();
    // Its own device key and package under the phone's signature.
    let mut bad = good.clone();
    bad.device = sk.public();
    assert_eq!(w.made.check(&bad, NOW), Err(LinkError::Forged));
    let mut bad = good.clone();
    bad.package = server.make(&sk, now(), false).unwrap();
    assert_eq!(w.made.check(&bad, NOW), Err(LinkError::Forged));
    // A request signed with a link key it made up.
    let (other, _) = InboxLink::new(&w.site.public(), NOW);
    let mut forged = other.ask(&mut server, &sk, now()).unwrap();
    forged.link = good.link;
    assert_eq!(w.made.check(&forged, NOW), Err(LinkError::Forged));
}

#[test]
fn a_link_runs_out_after_a_day() {
    let mut w = world();
    let ask = w.link.ask(&mut w.packs, &w.phone, now()).unwrap();
    w.made.check(&ask, NOW + DAY).unwrap();
    assert_eq!(w.made.check(&ask, NOW + DAY + 1), Err(LinkError::Expired));
}

#[test]
fn a_phone_refuses_a_site_key_that_is_not_the_links() {
    let mut w = world();
    let ask = w.link.ask(&mut w.packs, &w.phone, now()).unwrap();
    // A server that answers with a site of its own.
    let fake = KeyPair::generate();
    let sk = KeyPair::generate();
    let l = list(&fake, &[&sk, &w.phone]);
    let a = admit(&fake, &sk, l, &ask).unwrap();
    assert!(receive(&mut w.packs, &w.phone, &w.link.site, &a).is_err());
    // Or with the real list and a key of its own.
    let l = list(&w.site, &[&w.computer, &w.phone]);
    let mut a = admit(&fake, &sk, l.clone(), &ask).unwrap();
    a.list = l;
    assert!(receive(&mut w.packs, &w.phone, &w.link.site, &a).is_err());
}

#[test]
fn both_screens_show_the_same_code_for_one_phone() {
    let (a, b) = (KeyPair::generate().public(), KeyPair::generate().public());
    assert_eq!(compare_code(&a), compare_code(&a));
    assert_ne!(compare_code(&a), compare_code(&b));
    assert_eq!(compare_code(&a).len(), 7, "three digits, a space, three");
}

#[test]
fn a_site_key_other_than_the_links_is_refused() {
    let mut w = world();
    let ask = w.link.ask(&mut w.packs, &w.phone, now()).unwrap();
    // The list is real, and a listed device hands over some other key.
    let l = list(&w.site, &[&w.computer, &w.phone]);
    let a = admit(&KeyPair::generate(), &w.computer, l, &ask).unwrap();
    assert!(receive(&mut w.packs, &w.phone, &w.link.site, &a).is_err());
}
