//! A web room holds one customer and devices on the owner's signed list.
//! Each test that breaks a rule acts as someone who would like to: the
//! server, a customer, or a device that was taken off the list.

use openmls::credentials::NewSignerBundle;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_rust_crypto::OpenMlsRustCrypto;
use socketchat_core::appmsg::AppMsg;
use socketchat_core::keys::{Key, KeyPair};
use socketchat_core::suite;
use socketchat_web::list::{Device, DeviceList, SignedList};
use socketchat_web::packages::Packages;
use socketchat_web::room::{room_extensions, web_capabilities, Opened, Room, RoomError};

const NOW: u64 = 1_800_000_000;

fn text(s: &str) -> AppMsg {
    AppMsg::Text { body: s.into() }
}

struct Phone {
    key: KeyPair,
    packs: Packages,
}

impl Phone {
    fn new() -> Phone {
        Phone {
            key: KeyPair::generate(),
            packs: Packages::default(),
        }
    }
    fn package(&mut self) -> (Key, Vec<u8>) {
        let p = self.packs.make(&self.key, now(), false).unwrap();
        (self.key.public(), p)
    }
}

/// KeyPackages are checked against the real clock.
fn now() -> u64 {
    socketchat_core::now_unix()
}

struct Shop {
    site: KeyPair,
    phones: Vec<Phone>,
    number: u64,
}

impl Shop {
    fn new(phones: usize) -> Shop {
        Shop {
            site: KeyPair::generate(),
            phones: (0..phones).map(|_| Phone::new()).collect(),
            number: 1,
        }
    }
    fn list_of(&self, keys: &[Key]) -> SignedList {
        DeviceList {
            site: self.site.public(),
            number: self.number,
            signed_unix: NOW,
            devices: keys
                .iter()
                .map(|k| Device {
                    key: *k,
                    added_unix: NOW,
                })
                .collect(),
        }
        .sign(&self.site)
    }
    fn keys(&self) -> Vec<Key> {
        self.phones.iter().map(|p| p.key.public()).collect()
    }
    fn list(&self) -> SignedList {
        self.list_of(&self.keys())
    }
}

/// A customer's room with every phone of `shop` in it.
fn open(shop: &mut Shop) -> (KeyPair, Room, Vec<Room>) {
    let me = KeyPair::generate();
    let list = shop.list();
    let packs: Vec<_> = shop.phones.iter_mut().map(|p| p.package()).collect();
    let (room, opening) = Room::start(&me, &shop.site.public(), &list, &packs).unwrap();
    let site = shop.site.public();
    let rooms = shop
        .phones
        .iter_mut()
        .map(|p| Room::join(&mut p.packs, &p.key, &site, &opening.welcome).unwrap())
        .collect();
    (me, room, rooms)
}

fn read(r: &mut Room, bytes: &[u8]) -> String {
    match r.open(bytes).unwrap() {
        Opened::Message {
            msg: AppMsg::Text { body },
            ..
        } => body,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_customer_and_two_devices_read_each_other() {
    let mut shop = Shop::new(2);
    let (me, mut room, mut phones) = open(&mut shop);
    assert_eq!(room.suite(), suite::SUITE);
    assert!(room.post_quantum());
    let m = room.seal(&me, &text("size 6?")).unwrap();
    for p in &mut phones {
        assert_eq!(read(p, &m), "size 6?");
    }
    let r = phones[1].seal(&shop.phones[1].key, &text("yes")).unwrap();
    assert_eq!(read(&mut room, &r), "yes");
    assert_eq!(read(&mut phones[0], &r), "yes");
    let Opened::Message { from, .. } = room
        .open(&phones[0].seal(&shop.phones[0].key, &text("x")).unwrap())
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(from, shop.phones[0].key.public());
}

#[test]
fn a_package_from_a_device_not_on_the_list_is_refused() {
    let mut shop = Shop::new(1);
    let mut server = Phone::new();
    let list = shop.list();
    let me = KeyPair::generate();
    let site = shop.site.public();
    let theirs = server.package();
    // Under its own name, and under the name of the owner's phone.
    let err = Room::start(&me, &site, &list, std::slice::from_ref(&theirs)).err();
    assert_eq!(err, Some(RoomError::NotOnList));
    let named = (shop.phones[0].key.public(), theirs.1);
    let err = Room::start(&me, &site, &list, &[named]).err();
    assert_eq!(err, Some(RoomError::BadPackage));
    // Beside an honest one, too.
    let good = shop.phones[0].package();
    let extra = server.package();
    let err = Room::start(&me, &site, &list, &[good, extra]).err();
    assert_eq!(err, Some(RoomError::NotOnList));
}

#[test]
fn a_room_is_never_made_with_ordinary_encryption() {
    let shop = Shop::new(1);
    let p = OpenMlsRustCrypto::default();
    let phone = &shop.phones[0].key;
    let weak = KeyPackage::builder()
        .leaf_node_capabilities(suite::capabilities())
        .build(suite::FALLBACK_SUITE, &p, phone, phone.credential())
        .unwrap();
    let bytes = weak.key_package().tls_serialize_detached().unwrap();
    let err = Room::start(
        &KeyPair::generate(),
        &shop.site.public(),
        &shop.list(),
        &[(phone.public(), bytes)],
    )
    .err();
    assert_eq!(err, Some(RoomError::BadPackage));
}

#[test]
fn a_room_needs_at_least_one_of_the_owners_devices() {
    let shop = Shop::new(1);
    let err = Room::start(&KeyPair::generate(), &shop.site.public(), &shop.list(), &[]).err();
    assert_eq!(err, Some(RoomError::NoDevice));
}

#[test]
fn altered_and_repeated_messages_are_refused() {
    let mut shop = Shop::new(1);
    let (me, mut room, mut phones) = open(&mut shop);
    let m = room.seal(&me, &text("pay account 1")).unwrap();
    for i in [m.len() - 5, m.len() / 2] {
        let mut bad = m.clone();
        bad[i] ^= 1;
        assert!(phones[0].open(&bad).is_err());
    }
    assert_eq!(read(&mut phones[0], &m), "pay account 1");
    for _ in 0..3 {
        assert!(phones[0].open(&m).is_err(), "the same bytes again");
    }
    let saved = phones[0].save();
    let mut back = Room::load(&saved, &shop.site.public()).unwrap();
    assert!(back.open(&m).is_err(), "the same bytes after a reload");
    let next = room.seal(&me, &text("still here")).unwrap();
    assert_eq!(read(&mut phones[0], &next), "still here");
}

#[test]
fn a_new_list_adds_a_device_and_takes_one_out() {
    let mut shop = Shop::new(2);
    let (me, mut room, mut phones) = open(&mut shop);
    // The owner loses phone 0 and adds a third.
    let mut third = Phone::new();
    shop.number = 2;
    let list = shop.list_of(&[shop.phones[1].key.public(), third.key.public()]);
    let pack = third.package();
    assert!(room.needs(&list, &shop.site.public()).unwrap());
    let ch = room.change(&me, &list, &[pack]).unwrap();
    room.confirm_change().unwrap();
    assert!(!room.needs(&list, &shop.site.public()).unwrap());
    assert!(matches!(phones[1].open(&ch.commit), Ok(Opened::Changed)));
    let site = shop.site.public();
    let mut r3 = Room::join(&mut third.packs, &third.key, &site, &ch.welcome.unwrap()).unwrap();
    // The lost phone follows the change as far as it can, and reads nothing.
    let _ = phones[0].open(&ch.commit);
    let m = room.seal(&me, &text("after")).unwrap();
    assert!(
        phones[0].open(&m).is_err(),
        "a removed device reads nothing"
    );
    assert_eq!(read(&mut phones[1], &m), "after");
    assert_eq!(read(&mut r3, &m), "after");
}

#[test]
fn an_owner_device_can_make_the_same_change() {
    let mut shop = Shop::new(2);
    let (_, mut room, mut phones) = open(&mut shop);
    shop.number = 2;
    let list = shop.list_of(&[shop.phones[1].key.public()]);
    let ch = phones[1].change(&shop.phones[1].key, &list, &[]).unwrap();
    phones[1].confirm_change().unwrap();
    assert!(matches!(room.open(&ch.commit), Ok(Opened::Changed)));
    let r = phones[1].seal(&shop.phones[1].key, &text("hi")).unwrap();
    assert_eq!(read(&mut room, &r), "hi");
    assert!(phones[0].open(&r).is_err());
}

/// The commit a member makes when their app does not follow the rules.
fn rogue(
    r: &mut Room,
    me: &impl openmls_traits::signatures::Signer,
    f: impl for<'a> FnOnce(CommitBuilder<'a, Initial>) -> CommitBuilder<'a, Initial>,
) -> Vec<u8> {
    let (p, g) = r.raw();
    let b = f(g.commit_builder());
    let bundle = b
        .load_psks(p.storage())
        .unwrap()
        .build(p.rand(), p.crypto(), me, |_| true)
        .unwrap()
        .stage_commit(p)
        .unwrap();
    bundle.into_commit().tls_serialize_detached().unwrap()
}

fn package_of(p: &mut Phone) -> KeyPackage {
    let (_, bytes) = p.package();
    KeyPackageIn::tls_deserialize_exact(&bytes)
        .unwrap()
        .validate(p.packs.provider().crypto(), ProtocolVersion::Mls10)
        .unwrap()
}

#[test]
fn a_customer_cannot_bring_someone_in() {
    let mut shop = Shop::new(1);
    let (me, mut room, mut phones) = open(&mut shop);
    let friend = package_of(&mut Phone::new());
    let c = rogue(&mut room, &me, |b| b.propose_adds([friend]));
    assert_eq!(phones[0].open(&c).err(), Some(RoomError::NotOnList));
}

#[test]
fn a_customer_cannot_sign_a_list_of_their_own() {
    let mut shop = Shop::new(1);
    let (me, mut room, mut phones) = open(&mut shop);
    let mut friend = Phone::new();
    let forged = DeviceList {
        site: shop.site.public(),
        number: 9,
        signed_unix: NOW,
        devices: vec![
            Device {
                key: shop.phones[0].key.public(),
                added_unix: NOW,
            },
            Device {
                key: friend.key.public(),
                added_unix: NOW,
            },
        ],
    }
    .sign(&me);
    let kp = package_of(&mut friend);
    let c = rogue(&mut room, &me, |b| {
        b.propose_group_context_extensions(room_extensions(&me.public(), &forged))
            .unwrap()
            .propose_adds([kp])
    });
    assert!(matches!(phones[0].open(&c), Err(RoomError::List(_))));
}

#[test]
fn an_old_list_cannot_bring_a_removed_device_back() {
    let mut shop = Shop::new(2);
    let old = shop.list();
    let (me, mut room, mut phones) = open(&mut shop);
    shop.number = 2;
    let list = shop.list_of(&[shop.phones[1].key.public()]);
    let ch = room.change(&me, &list, &[]).unwrap();
    room.confirm_change().unwrap();
    phones[1].open(&ch.commit).unwrap();
    // The customer, or the server through them, plays list 1 again.
    let stolen = package_of(&mut shop.phones[0]);
    let c = rogue(&mut room, &me, |b| {
        b.propose_group_context_extensions(room_extensions(&me.public(), &old))
            .unwrap()
            .propose_adds([stolen])
    });
    assert!(matches!(phones[1].open(&c), Err(RoomError::List(_))));
    // Our own code refuses to make that change at all.
    room.drop_change().unwrap();
    assert!(room.change(&me, &old, &[]).is_err());
}

#[test]
fn a_customer_cannot_put_out_a_listed_device() {
    let mut shop = Shop::new(2);
    let (me, mut room, mut phones) = open(&mut shop);
    let k0 = shop.phones[0].key.public();
    let i = {
        let (_, g) = room.raw();
        let i = g.members().find(|m| m.signature_key == k0.0).unwrap().index;
        i
    };
    let c = rogue(&mut room, &me, |b| b.propose_removals([i]));
    assert_eq!(phones[1].open(&c).err(), Some(RoomError::StillOnList));
}

#[test]
fn nobody_can_change_their_key_inside_a_room() {
    let mut shop = Shop::new(1);
    let (me, mut room, mut phones) = open(&mut shop);
    let other = KeyPair::generate();
    let (p, g) = room.raw();
    let c = g.self_update_with_new_signer(
        p,
        &me,
        NewSignerBundle {
            signer: &other,
            credential_with_key: other.credential(),
        },
        LeafNodeParameters::default(),
    );
    let c = c.unwrap().into_commit().tls_serialize_detached().unwrap();
    assert_eq!(phones[0].open(&c).err(), Some(RoomError::KeyChanged));
}

#[test]
fn the_room_cannot_change_customer_or_shop() {
    let mut shop = Shop::new(1);
    let (me, mut room, mut phones) = open(&mut shop);
    let list = shop.list();
    let someone = KeyPair::generate().public();
    let c = rogue(&mut room, &me, |b| {
        b.propose_group_context_extensions(room_extensions(&someone, &list))
            .unwrap()
    });
    assert_eq!(phones[0].open(&c).err(), Some(RoomError::OtherRoom));
}

/// The server holds the room's public state, so it can try the way MLS
/// lets an outsider join without being asked.
#[test]
fn the_server_cannot_let_itself_in_from_outside() {
    let mut shop = Shop::new(1);
    let (me, room, mut phones) = open(&mut shop);
    let info = room.group_info_for_tests(&me).unwrap();
    let MlsMessageBodyIn::GroupInfo(vgi) = MlsMessageIn::tls_deserialize_exact(&info)
        .unwrap()
        .extract()
    else {
        panic!()
    };
    let (sp, sk) = (OpenMlsRustCrypto::default(), KeyPair::generate());
    let built = MlsGroup::external_commit_builder()
        .with_config(suite::group_join_config())
        .build_group(&sp, vgi, sk.credential())
        .map(|b| {
            b.leaf_node_parameters(
                LeafNodeParameters::builder()
                    .with_capabilities(web_capabilities())
                    .build(),
            )
            .load_psks(sp.storage())
            .unwrap()
            .build(sp.rand(), sp.crypto(), &sk, |_| true)
            .unwrap()
            .finalize(&sp)
            .unwrap()
        });
    let (_, bundle) = built.expect("MLS itself lets an outsider make this");
    let c = bundle.into_commit().tls_serialize_detached().unwrap();
    assert_eq!(phones[0].open(&c).err(), Some(RoomError::Outsider));
}

#[test]
fn an_owner_device_refuses_a_room_that_breaks_the_rules() {
    let mut shop = Shop::new(1);
    let list = shop.list();
    let site = shop.site.public();
    let me = KeyPair::generate();
    let owner = package_of(&mut shop.phones[0]);
    let mut spy = Phone::new();
    let extra = package_of(&mut spy);
    let p = OpenMlsRustCrypto::default();
    let cfg = socketchat_web::room::create_config(&me.public(), &list);
    let mut g = MlsGroup::new(&p, &me, &cfg, me.credential()).unwrap();
    let (_, w, _) = g.add_members(&p, &me, &[owner, extra]).unwrap();
    let w = w.tls_serialize_detached().unwrap();
    let phone = &mut shop.phones[0];
    let err = Room::join(&mut phone.packs, &phone.key, &site, &w).err();
    assert_eq!(err, Some(RoomError::NotOnList));
}

#[test]
fn a_reusable_package_opens_two_rooms_and_a_single_one_does_not() {
    let mut shop = Shop::new(1);
    let site = shop.site.public();
    let list = shop.list();
    let k = shop.phones[0].key.public();
    let phone = &mut shop.phones[0];
    let once = phone.packs.make(&phone.key, now(), false).unwrap();
    let many = phone.packs.make(&phone.key, now(), true).unwrap();
    let mut join = |pack: &Vec<u8>| {
        let me = KeyPair::generate();
        let (_, o) = Room::start(&me, &site, &list, &[(k, pack.clone())]).unwrap();
        Room::join(&mut phone.packs, &phone.key, &site, &o.welcome).map(|_| ())
    };
    assert!(join(&once).is_ok());
    assert!(join(&once).is_err());
    assert!(join(&many).is_ok());
    assert!(join(&many).is_ok());
}

#[test]
fn a_room_survives_a_reload_with_a_change_half_done() {
    let mut shop = Shop::new(2);
    let (me, mut room, mut phones) = open(&mut shop);
    shop.number = 2;
    let list = shop.list_of(&[shop.phones[1].key.public()]);
    let ch = room.change(&me, &list, &[]).unwrap();
    let saved = room.save();
    drop(room);
    let mut room = Room::load(&saved, &shop.site.public()).unwrap();
    room.confirm_change().unwrap();
    phones[1].open(&ch.commit).unwrap();
    let m = room.seal(&me, &text("back")).unwrap();
    assert_eq!(read(&mut phones[1], &m), "back");
    assert!(phones[0].open(&m).is_err());
}

#[test]
fn unlocked_bytes_are_never_visible() {
    let mut shop = Shop::new(1);
    let (me, mut room, _) = open(&mut shop);
    let a = room.seal(&me, &text("a surprise")).unwrap();
    assert!(!a.windows(8).any(|w| w == b"surprise"));
    let b = room.seal(&me, &text(&"x".repeat(160))).unwrap();
    assert_eq!(a.len(), b.len(), "short messages have one size");
}
