//! A web room: one MLS group that holds one customer and devices on the
//! owner's signed list, and nobody else.
//!
//! In the app the person who makes a room is its admin. Here an anonymous
//! customer makes it, so the room carries the owner's signed device list in
//! its own state instead, where every member sees the same bytes. The rule
//! every member and the server apply to every change is [`check_change`].

use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_rust_crypto::OpenMlsRustCrypto;
use serde::{Deserialize, Serialize};
use socketchat_core::appmsg::AppMsg;
use socketchat_core::keys::{Key, KeyPair};
use socketchat_core::suite::{post_quantum, PADDING_BLOCK, SUITE};

use crate::list::{DeviceList, ListError, SignedList};
use crate::packages::{check_package, credential_key, dump, fill, leaf_key, Kv, Packages};
use crate::RoomId;

/// GroupContext extension that holds who a web room is for (private-use
/// range of RFC 9420, after the app's own three).
pub const WEB_ROOM_EXT: u16 = 0xff03;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RoomError {
    #[error("someone who is not on the owner's device list")]
    NotOnList,
    #[error("a device that is still on the owner's list was put out")]
    StillOnList,
    #[error("a member changed their key")]
    KeyChanged,
    #[error("the room names another customer or another shop")]
    OtherRoom,
    #[error("someone outside the room tried to change it")]
    Outsider,
    #[error("this kind of change is not allowed in a website chat")]
    NotAllowed,
    #[error("the room is not post-quantum")]
    WrongSuite,
    #[error("the key package is not this device's, or is out of date")]
    BadPackage,
    #[error("none of the owner's devices can be reached")]
    NoDevice,
    #[error("{0}")]
    List(#[from] ListError),
    #[error("{0}")]
    Mls(String),
}

impl RoomError {
    pub(crate) fn mls(e: impl std::fmt::Display) -> RoomError {
        RoomError::Mls(e.to_string())
    }
}

pub(crate) fn key_of(b: &[u8]) -> Option<Key> {
    b.try_into().ok().map(Key)
}

/// Who a room is for, as every member holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WebRoom {
    customer: Key,
    list: SignedList,
}

/// [`WebRoom`] with its list read and its signature checked.
#[derive(Clone, Debug)]
pub struct Facts {
    pub customer: Key,
    pub signed: SignedList,
    pub list: DeviceList,
}

/// What a browser in a web room can do: the post-quantum suite and nothing
/// else, so MLS itself cannot settle on a weaker one.
pub fn web_capabilities() -> Capabilities {
    Capabilities::new(
        None,
        Some(&[SUITE]),
        // `LastResort` marks a reusable key package.
        Some(&[
            ExtensionType::Unknown(WEB_ROOM_EXT),
            ExtensionType::LastResort,
        ]),
        None,
        Some(&[CredentialType::Basic]),
    )
}

fn required() -> RequiredCapabilitiesExtension {
    RequiredCapabilitiesExtension::new(
        &[ExtensionType::Unknown(WEB_ROOM_EXT)],
        &[],
        &[CredentialType::Basic],
    )
}

pub fn room_extensions(customer: &Key, list: &SignedList) -> Extensions<GroupContext> {
    let body = postcard::to_stdvec(&WebRoom {
        customer: *customer,
        list: list.clone(),
    })
    .expect("always encodes");
    Extensions::from_vec(vec![
        Extension::RequiredCapabilities(required()),
        Extension::Unknown(WEB_ROOM_EXT, UnknownExtension(body)),
    ])
    .expect("two distinct extension types")
}

pub fn create_config(customer: &Key, list: &SignedList) -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(SUITE)
        .capabilities(web_capabilities())
        .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
        // The server takes a message only for the room's present keys, so
        // nothing needs the old ones and they go at once.
        .max_past_epochs(0)
        .with_group_context_extensions(room_extensions(customer, list))
        .use_ratchet_tree_extension(true)
        .padding_size(PADDING_BLOCK)
        .build()
}

pub(crate) fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
        .max_past_epochs(0)
        .use_ratchet_tree_extension(true)
        .padding_size(PADDING_BLOCK)
        .build()
}

/// Reads who a room is for. Anything beyond the two extensions a web room
/// has is refused, an MLS list of outside senders above all.
pub fn facts(exts: &Extensions<GroupContext>, site: &Key) -> Result<Facts, RoomError> {
    let mut room = None;
    for e in exts.iter() {
        match e {
            Extension::RequiredCapabilities(r) if *r == required() => {}
            Extension::Unknown(WEB_ROOM_EXT, UnknownExtension(b)) => {
                room = postcard::from_bytes::<WebRoom>(b).ok();
            }
            _ => return Err(RoomError::NotAllowed),
        }
    }
    let r = room.ok_or(RoomError::OtherRoom)?;
    let list = r.list.open(site)?;
    if list.has(&r.customer) {
        return Err(RoomError::OtherRoom);
    }
    Ok(Facts {
        customer: r.customer,
        signed: r.list,
        list,
    })
}

fn member_key(m: &Member) -> Option<Key> {
    let k = key_of(&m.signature_key)?;
    (credential_key(&m.credential) == Some(k)).then_some(k)
}

/// The keys of `members`, once each is the customer or on the room's list
/// and the customer is there.
fn check_members(f: &Facts, members: &[Key]) -> Result<(), RoomError> {
    if !members.contains(&f.customer) {
        return Err(RoomError::OtherRoom);
    }
    if members.iter().any(|k| *k != f.customer && !f.list.has(k)) {
        return Err(RoomError::NotOnList);
    }
    Ok(())
}

/// Checks a whole room: its suite, who it is for, and everyone in it.
pub fn check_room(
    suite: Ciphersuite,
    exts: &Extensions<GroupContext>,
    members: impl Iterator<Item = Member>,
    site: &Key,
) -> Result<Facts, RoomError> {
    if suite != SUITE {
        return Err(RoomError::WrongSuite);
    }
    let f = facts(exts, site)?;
    let keys: Option<Vec<Key>> = members.map(|m| member_key(&m)).collect();
    let keys = keys.ok_or(RoomError::KeyChanged)?;
    check_members(&f, &keys)?;
    if keys.len() < 2 {
        return Err(RoomError::NoDevice);
    }
    Ok(f)
}

/// The rule for every change to a room, applied by the server and again by
/// every member. `exts` and `members` are the room as it stands before.
pub fn check_change(
    exts: &Extensions<GroupContext>,
    members: impl Iterator<Item = Member>,
    site: &Key,
    sender: &Sender,
    sc: &StagedCommit,
) -> Result<Facts, RoomError> {
    let Sender::Member(from) = sender else {
        return Err(RoomError::Outsider);
    };
    let before = facts(exts, site)?;
    let after = facts(sc.group_context().extensions(), site)?;
    if after.customer != before.customer {
        return Err(RoomError::OtherRoom);
    }
    if after.list.number < before.list.number {
        return Err(ListError::Old.into());
    }
    if after.list.number == before.list.number && after.signed.body != before.signed.body {
        return Err(ListError::Changed.into());
    }
    let mut here: Vec<(LeafNodeIndex, Key)> = Vec::new();
    for m in members {
        here.push((m.index, member_key(&m).ok_or(RoomError::KeyChanged)?));
    }
    let key_at = |i: &LeafNodeIndex| here.iter().find(|(j, _)| j == i).map(|(_, k)| *k);
    let committer = key_at(from).ok_or(RoomError::Outsider)?;
    let mut now: Vec<Key> = here.iter().map(|(_, k)| *k).collect();
    for q in sc.queued_proposals() {
        if q.sender() != sender {
            return Err(RoomError::Outsider);
        }
        match q.proposal() {
            Proposal::Add(a) => {
                let k = leaf_key(a.key_package().leaf_node()).ok_or(RoomError::BadPackage)?;
                if a.key_package().ciphersuite() != SUITE {
                    return Err(RoomError::BadPackage);
                }
                if !after.list.has(&k) {
                    return Err(RoomError::NotOnList);
                }
                now.push(k);
            }
            Proposal::Remove(r) => {
                let k = key_at(&r.removed()).ok_or(RoomError::Outsider)?;
                if k == before.customer || after.list.has(&k) {
                    return Err(RoomError::StillOnList);
                }
                now.retain(|n| *n != k);
            }
            Proposal::GroupContextExtensions(_) => {}
            _ => return Err(RoomError::NotAllowed),
        }
    }
    if let Some(l) = sc.update_path_leaf_node() {
        if leaf_key(l) != Some(committer) {
            return Err(RoomError::KeyChanged);
        }
    }
    let count = now.len();
    now.sort();
    now.dedup();
    if now.len() != count {
        return Err(RoomError::NotAllowed);
    }
    check_members(&after, &now)?;
    Ok(after)
}

/// What the customer hands the server to open a room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    #[serde(with = "serde_bytes")]
    pub group_info: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub tree: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub welcome: Vec<u8>,
}

/// A change to a room, not yet taken by the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    #[serde(with = "serde_bytes")]
    pub commit: Vec<u8>,
    pub welcome: Option<serde_bytes::ByteBuf>,
}

/// What a room's locked bytes held. Read at once, never stored.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum Opened {
    Message {
        from: Key,
        msg: AppMsg,
    },
    /// The room's keys changed, with its members or without.
    Changed,
}

/// One member's side of a room.
pub struct Room {
    p: OpenMlsRustCrypto,
    g: MlsGroup,
    site: Key,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    id: RoomId,
    kv: Kv,
}

impl Room {
    /// Starts a customer's room with the owner's devices in it. Every
    /// package must be from a device on `list`; one bad package stops the
    /// room, because an honest server never sends one.
    pub fn start(
        me: &KeyPair,
        site: &Key,
        list: &SignedList,
        packages: &[(Key, Vec<u8>)],
    ) -> Result<(Room, Opening), RoomError> {
        let p = OpenMlsRustCrypto::default();
        let l = list.open(site)?;
        let kps = usable(&p, &l, packages)?;
        if kps.is_empty() {
            return Err(RoomError::NoDevice);
        }
        let mut id = [0u8; 16];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut id);
        let mut g = MlsGroup::new_with_group_id(
            &p,
            me,
            &create_config(&me.public(), list),
            GroupId::from_slice(&id),
            me.credential(),
        )
        .map_err(RoomError::mls)?;
        let (_, welcome, _) = g.add_members(&p, me, &kps).map_err(RoomError::mls)?;
        g.merge_pending_commit(&p).map_err(RoomError::mls)?;
        let room = Room { p, g, site: *site };
        room.check()?;
        let opening = Opening {
            group_info: room.group_info(me)?,
            tree: room
                .g
                .export_ratchet_tree()
                .tls_serialize_detached()
                .map_err(RoomError::mls)?,
            welcome: welcome.tls_serialize_detached().map_err(RoomError::mls)?,
        };
        Ok((room, opening))
    }

    /// Joins a room as an owner device, from the welcome a customer or
    /// another device made for it.
    pub fn join(
        packs: &mut Packages,
        me: &KeyPair,
        site: &Key,
        welcome: &[u8],
    ) -> Result<Room, RoomError> {
        let (p, g) = join_group(packs, welcome)?;
        let room = Room { p, g, site: *site };
        let f = room.check()?;
        if f.customer == me.public() || !f.list.has(&me.public()) {
            return Err(RoomError::OtherRoom);
        }
        Ok(room)
    }

    fn check(&self) -> Result<Facts, RoomError> {
        check_room(
            self.g.ciphersuite(),
            self.g.extensions(),
            self.g.members(),
            &self.site,
        )
    }

    /// Signed public state for the server, without the key that would let
    /// an outsider add themselves.
    fn group_info(&self, me: &KeyPair) -> Result<Vec<u8>, RoomError> {
        self.g
            .export_group_info(self.p.crypto(), me, false)
            .map_err(RoomError::mls)?
            .tls_serialize_detached()
            .map_err(RoomError::mls)
    }

    pub fn id(&self) -> RoomId {
        let mut b = [0u8; 16];
        let s = self.g.group_id().as_slice();
        if s.len() == 16 {
            b.copy_from_slice(s);
        }
        socketchat_proto::msg::GroupId(b)
    }

    pub fn suite(&self) -> Ciphersuite {
        self.g.ciphersuite()
    }

    pub fn post_quantum(&self) -> bool {
        post_quantum(self.g.ciphersuite())
    }

    pub fn epoch(&self) -> u64 {
        self.g.epoch().as_u64()
    }

    pub fn facts(&self) -> Result<Facts, RoomError> {
        facts(self.g.extensions(), &self.site)
    }

    /// The owner devices in the room now.
    pub fn devices(&self) -> Vec<Key> {
        let customer = self.facts().map(|f| f.customer).ok();
        self.g
            .members()
            .filter_map(|m| member_key(&m))
            .filter(|k| Some(*k) != customer)
            .collect()
    }

    /// Whether the room holds a device that `list` no longer names.
    pub fn has_removed(&self, list: &DeviceList) -> bool {
        self.devices().iter().any(|k| !list.has(k))
    }

    /// Devices `list` names that are not in the room yet.
    pub fn missing(&self, list: &DeviceList) -> Vec<Key> {
        let here = self.devices();
        list.keys()
            .into_iter()
            .filter(|k| !here.contains(k))
            .collect()
    }

    /// Whether `list` differs from the room's members.
    pub fn needs(&self, list: &SignedList, site: &Key) -> Result<bool, RoomError> {
        let l = list.open(site)?;
        Ok(self.has_removed(&l) || !self.missing(&l).is_empty())
    }

    pub fn seal(&mut self, me: &KeyPair, m: &AppMsg) -> Result<Vec<u8>, RoomError> {
        self.g
            .create_message(&self.p, me, &m.encode())
            .map_err(RoomError::mls)?
            .tls_serialize_detached()
            .map_err(RoomError::mls)
    }

    /// Opens what the server passed on: a message, or a change that this
    /// checks before taking. Bytes that do not open leave the room as it
    /// was, so an altered copy cannot use up the key of the real message.
    pub fn open(&mut self, bytes: &[u8]) -> Result<Opened, RoomError> {
        let r = self.open_in_place(bytes);
        if matches!(r, Err(RoomError::Mls(_))) {
            if let Ok(Some(g)) = MlsGroup::load(self.p.storage(), self.g.group_id()) {
                self.g = g;
            }
        }
        r
    }

    fn open_in_place(&mut self, bytes: &[u8]) -> Result<Opened, RoomError> {
        let m = MlsMessageIn::tls_deserialize_exact(bytes)
            .map_err(RoomError::mls)?
            .try_into_protocol_message()
            .map_err(RoomError::mls)?;
        let done = self.g.process_message(&self.p, m).map_err(RoomError::mls)?;
        let sender = done.sender().clone();
        let from = credential_key(done.credential());
        match done.into_content() {
            ProcessedMessageContent::ApplicationMessage(a) => {
                if !matches!(sender, Sender::Member(_)) {
                    return Err(RoomError::Outsider);
                }
                let msg = AppMsg::decode(&a.into_bytes()).ok_or(RoomError::NotAllowed)?;
                Ok(Opened::Message {
                    from: from.ok_or(RoomError::Outsider)?,
                    msg,
                })
            }
            ProcessedMessageContent::StagedCommitMessage(sc) => {
                check_change(
                    self.g.extensions(),
                    self.g.members(),
                    &self.site,
                    &sender,
                    &sc,
                )?;
                self.g
                    .merge_staged_commit(&self.p, *sc)
                    .map_err(RoomError::mls)?;
                Ok(Opened::Changed)
            }
            _ => Err(RoomError::NotAllowed),
        }
    }

    /// Brings the room in line with `list`: devices no longer named go, and
    /// the named ones in `packages` come in. The change waits until
    /// [`Room::confirm_change`].
    pub fn change(
        &mut self,
        me: &KeyPair,
        list: &SignedList,
        packages: &[(Key, Vec<u8>)],
    ) -> Result<Change, RoomError> {
        let before = self.facts()?;
        let l = list.open(&self.site)?;
        if l.number < before.list.number {
            return Err(ListError::Old.into());
        }
        let missing = self.missing(&l);
        let wanted: Vec<_> = packages
            .iter()
            .filter(|(k, _)| missing.contains(k))
            .cloned()
            .collect();
        let kps = usable(&self.p, &l, &wanted)?;
        let gone: Vec<LeafNodeIndex> = self
            .g
            .members()
            .filter(|m| member_key(m).is_none_or(|k| k != before.customer && !l.has(&k)))
            .map(|m| m.index)
            .collect();
        let Room { p, g, .. } = self;
        let bundle = g
            .commit_builder()
            .force_self_update(true)
            .propose_removals(gone)
            .propose_adds(kps)
            .propose_group_context_extensions(room_extensions(&before.customer, list))
            .map_err(RoomError::mls)?
            .load_psks(p.storage())
            .map_err(RoomError::mls)?
            .build(p.rand(), p.crypto(), me, |_| true)
            .map_err(RoomError::mls)?
            .stage_commit(p)
            .map_err(RoomError::mls)?;
        let (commit, welcome, _) = bundle.into_messages();
        let bytes = |m: MlsMessageOut| m.tls_serialize_detached().map_err(RoomError::mls);
        Ok(Change {
            commit: bytes(commit)?,
            welcome: welcome.map(bytes).transpose()?.map(Into::into),
        })
    }

    /// The server took the change: this side moves to the new keys.
    pub fn confirm_change(&mut self) -> Result<(), RoomError> {
        self.g
            .merge_pending_commit(&self.p)
            .map_err(RoomError::mls)?;
        self.check().map(|_| ())
    }

    /// The server took someone else's change first.
    pub fn drop_change(&mut self) -> Result<(), RoomError> {
        self.g
            .clear_pending_commit(self.p.storage())
            .map_err(RoomError::mls)
    }

    pub fn save(&self) -> Vec<u8> {
        postcard::to_stdvec(&Saved {
            id: self.id(),
            kv: dump(&self.p),
        })
        .expect("always encodes")
    }

    pub fn load(b: &[u8], site: &Key) -> Result<Room, RoomError> {
        let s: Saved = postcard::from_bytes(b).map_err(RoomError::mls)?;
        let p = OpenMlsRustCrypto::default();
        fill(&p, s.kv);
        let g = MlsGroup::load(p.storage(), &GroupId::from_slice(&s.id.0))
            .map_err(RoomError::mls)?
            .ok_or_else(|| RoomError::Mls("the saved room is not whole".into()))?;
        let room = Room { p, g, site: *site };
        room.check()?;
        Ok(room)
    }

    /// The MLS group itself, for tests that break the rules on purpose.
    #[cfg(feature = "test-hooks")]
    pub fn raw(&mut self) -> (&OpenMlsRustCrypto, &mut MlsGroup) {
        (&self.p, &mut self.g)
    }

    /// Public state with the key an outsider needs to let themselves in,
    /// which this crate never hands out.
    #[cfg(feature = "test-hooks")]
    pub fn group_info_for_tests(&self, me: &KeyPair) -> Result<Vec<u8>, RoomError> {
        self.g
            .export_group_info(self.p.crypto(), me, true)
            .map_err(RoomError::mls)?
            .tls_serialize_detached()
            .map_err(RoomError::mls)
    }
}

/// The packages, checked, each from a different device on `list`.
fn usable(
    p: &OpenMlsRustCrypto,
    list: &DeviceList,
    packages: &[(Key, Vec<u8>)],
) -> Result<Vec<KeyPackage>, RoomError> {
    let mut seen: Vec<Key> = Vec::new();
    let mut out = Vec::new();
    for (k, bytes) in packages {
        if !list.has(k) || seen.contains(k) {
            return Err(RoomError::NotOnList);
        }
        seen.push(*k);
        out.push(check_package(p.crypto(), k, bytes)?);
    }
    Ok(out)
}

/// Opens a welcome with one of the packages in `packs`, using it up, and
/// keeps the new group in a store of its own.
pub(crate) fn join_group(
    packs: &mut Packages,
    welcome: &[u8],
) -> Result<(OpenMlsRustCrypto, MlsGroup), RoomError> {
    let MlsMessageBodyIn::Welcome(w) = MlsMessageIn::tls_deserialize_exact(welcome)
        .map_err(RoomError::mls)?
        .extract()
    else {
        return Err(RoomError::NotAllowed);
    };
    let before = packs.save();
    let p = OpenMlsRustCrypto::default();
    fill(&p, before.clone());
    let g = StagedWelcome::new_from_welcome(&p, &join_config(), w, None)
        .map_err(RoomError::mls)?
        .into_group(&p)
        .map_err(RoomError::mls)?;
    if g.ciphersuite() != SUITE {
        return Err(RoomError::WrongSuite);
    }
    // The package used is gone from `p`; the others stay with the device
    // and out of the room's own store.
    let after = dump(&p);
    let left: Kv = before
        .iter()
        .filter(|e| after.contains(e))
        .cloned()
        .collect();
    let own: Kv = after.into_iter().filter(|e| !before.contains(e)).collect();
    fill(&p, own);
    fill(packs.provider(), left);
    Ok((p, g))
}
