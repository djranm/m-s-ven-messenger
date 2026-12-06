//! Invariants 2 and 3 at the MLS layer: forged DeviceCert leaves and foreign
//! ciphersuites are rejected, and a rejected Welcome/commit leaves no state behind.
//! Also prints the PQ message sizes.

use std::collections::HashMap;

use msv_core::keys::{AccountKey, DeviceKey, Id, make_device_cert, new_uuid_v7};
use msv_core::mls::{self, MlsError, Processed};
use msv_core::storage::mls::{MlsProvider, new_crypto};
use msv_core::storage::{Identity, Store};
use msv_proto::wire;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::{
    BasicCredential, Ciphersuite, CredentialWithKey, KeyPackage, KeyPackageIn, ProtocolVersion,
};
use openmls_basic_credential::SignatureKeyPair;
use openmls_libcrux_crypto::CryptoProvider;
use openmls_traits::OpenMlsProvider as _;
use openmls_traits::types::SignatureScheme;

struct Party {
    _dir: tempfile::TempDir,
    store: Store,
    crypto: CryptoProvider,
    id: Identity,
}

impl Party {
    fn new(aik: &AccountKey, account: Id, signer_aik: &AccountKey) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db"), &[3u8; 32]).unwrap();
        let device = DeviceKey::generate();
        let device_id = new_uuid_v7();
        // `signer_aik` signs the cert: a forger uses their own AIK for someone else's account.
        let cert = make_device_cert(
            signer_aik,
            &account,
            &device_id,
            &device.public_key(),
            wire::DeviceKind::Desktop,
            1,
        )
        .unwrap();
        let id = Identity {
            account_id: account,
            device_id,
            email: String::new(),
            aik: AccountKey::from_seed(aik.seed()),
            device,
            device_kind: wire::DeviceKind::Desktop,
            device_name: String::new(),
            cert,
            display_name: String::new(),
        };
        Party {
            _dir: dir,
            store,
            crypto: new_crypto().unwrap(),
            id,
        }
    }

    fn p(&self) -> MlsProvider<'_> {
        MlsProvider::new(&self.crypto, self.store.conn())
    }

    fn key_package(&self) -> Vec<u8> {
        mls::generate_key_packages(&self.p(), &self.id, 1, false)
            .unwrap()
            .pop()
            .unwrap()
    }
}

struct Pins(HashMap<Id, Vec<u8>>);

impl Pins {
    fn resolver(&self) -> impl Fn(&Id) -> Option<Vec<u8>> + '_ {
        |a| self.0.get(a).cloned()
    }
}

#[test]
fn forged_leaves_and_foreign_suites_are_rejected() {
    let (aik_a, aik_b, aik_m) = (
        AccountKey::generate(),
        AccountKey::generate(),
        AccountKey::generate(),
    );
    let (acct_a, acct_b, acct_m) = (new_uuid_v7(), new_uuid_v7(), new_uuid_v7());
    let pins = Pins(HashMap::from([
        (acct_a, aik_a.public_key()),
        (acct_b, aik_b.public_key()),
        (acct_m, aik_m.public_key()),
    ]));
    let aiks = pins.resolver();

    let alice = Party::new(&aik_a, acct_a, &aik_a);
    let bob = Party::new(&aik_b, acct_b, &aik_b);
    // Mallory (a contact of Bob's) pretends to be a device of Alice.
    let fake_alice = Party::new(&aik_m, acct_a, &aik_m);

    // 1. A KeyPackage whose DeviceCert isn't signed by the pinned AIK.
    let forged_kp = fake_alice.key_package();
    let err = mls::validate_key_package(
        &bob.p(),
        &forged_kp,
        &acct_a,
        &fake_alice.id.device_id,
        &aiks,
    )
    .unwrap_err();
    assert!(
        matches!(err, MlsError::Rejected(ref m) if m.contains("signature")),
        "{err}"
    );

    // 2. A valid cert whose key isn't the leaf's signature key.
    let mut mismatched = Party::new(&aik_a, acct_a, &aik_a);
    mismatched.id.device = DeviceKey::generate();
    let kp = mismatched.key_package();
    let err = mls::validate_key_package(&bob.p(), &kp, &acct_a, &mismatched.id.device_id, &aiks)
        .unwrap_err();
    assert!(
        matches!(err, MlsError::Rejected(ref m) if m.contains("leaf signature key")),
        "{err}"
    );

    // 3. Right cert, wrong expected account/device.
    let kp = alice.key_package();
    assert!(mls::validate_key_package(&bob.p(), &kp, &acct_b, &alice.id.device_id, &aiks).is_err());
    mls::validate_key_package(&bob.p(), &kp, &acct_a, &alice.id.device_id, &aiks).unwrap();

    // 4. A KeyPackage for another ciphersuite (invariant 3).
    let cs = Ciphersuite::MLS_128_DHKEMX25519_CHACHA20POLY1305_SHA256_Ed25519;
    let ed = SignatureKeyPair::new(SignatureScheme::ED25519).unwrap();
    let foreign = KeyPackage::builder()
        .build(
            cs,
            &alice.p(),
            &ed,
            CredentialWithKey {
                credential: BasicCredential::new(alice.id.cert_bytes()).into(),
                signature_key: ed.public().into(),
            },
        )
        .unwrap();
    let foreign = foreign.key_package().tls_serialize_detached().unwrap();
    let err = mls::validate_key_package(&bob.p(), &foreign, &acct_a, &alice.id.device_id, &aiks)
        .unwrap_err();
    assert!(
        matches!(err, MlsError::Rejected(ref m) if m.contains("ciphersuite")),
        "{err}"
    );

    // 5. A Welcome from a group whose other leaf is the forged "Alice".
    let gid = mls::dm_group_id(&acct_a, &acct_b);
    let bob_kp_bytes = bob.key_package();
    let bob_kp =
        mls::validate_key_package(&bob.p(), &bob_kp_bytes, &acct_b, &bob.id.device_id, &aiks)
            .unwrap();
    let mut g = mls::create_group(&fake_alice.p(), &fake_alice.id, &gid, &mls::dm_meta()).unwrap();
    let (_commit, welcome) = mls::add_members(
        &fake_alice.p(),
        &mut g,
        &fake_alice.id,
        std::slice::from_ref(&bob_kp),
    )
    .unwrap();
    let res = bob
        .store
        .tx(|c| mls::join_welcome(&MlsProvider::new(&bob.crypto, c), &welcome, &aiks).map(|_| ()));
    let err = res.unwrap_err();
    assert!(
        matches!(err, MlsError::Rejected(ref m) if m.contains("signature")),
        "{err}"
    );
    assert!(
        mls::load_group(&bob.p(), &gid).unwrap().is_none(),
        "rejected welcome left a group behind"
    );

    // The rollback also kept Bob's KeyPackage private key: the real Alice can use it.
    let mut ga = mls::create_group(&alice.p(), &alice.id, &gid, &mls::dm_meta()).unwrap();
    let (commit, welcome) = mls::add_members(&alice.p(), &mut ga, &alice.id, &[bob_kp]).unwrap();
    mls::merge_pending(&alice.p(), &mut ga).unwrap();
    let joined = bob
        .store
        .tx(|c| mls::join_welcome(&MlsProvider::new(&bob.crypto, c), &welcome, &aiks))
        .unwrap();
    assert_eq!(joined.group_id, gid);
    assert_eq!(joined.members.len(), 2);
    let mut gb = joined.group;

    // Sizes (PQ suite 0x0052, DeviceCert credentials).
    let text = msv_core::messages::pad(b"hello").unwrap();
    let app = mls::encrypt(&alice.p(), &mut ga, &alice.id, &text).unwrap();
    let big = mls::encrypt(
        &alice.p(),
        &mut ga,
        &alice.id,
        &msv_core::messages::pad(&[7u8; 3000]).unwrap(),
    )
    .unwrap();
    println!(
        "sizes: key_package={} add_commit(1 device)={} welcome={} app_message(256 B bucket)={} app_message(4 KiB bucket)={}",
        bob_kp_bytes.len(),
        commit.len(),
        welcome.len(),
        app.len(),
        big.len()
    );
    assert!(
        bob_kp_bytes.len() < 16 << 10,
        "KeyPackage must fit msvd's 16 KiB limit"
    );
    match mls::process(&bob.p(), &mut gb, &app, &aiks).unwrap() {
        Processed::Application { sender, plaintext, .. } => {
            assert_eq!(sender.account_id, acct_a);
            assert_eq!(msv_core::messages::unpad(&plaintext).unwrap(), b"hello");
        }
        _ => panic!("expected application message"),
    }

    let update = mls::self_update(&bob.p(), &mut gb, &bob.id).unwrap();
    println!("sizes: self_update_commit={}", update.len());
    mls::clear_pending(&bob.p(), &mut gb).unwrap();

    // 6. A commit by a genuine member that adds a forged leaf for Bob's account.
    let fake_bob = Party::new(&aik_m, acct_b, &aik_m);
    let fake_bob_kp = KeyPackageIn::tls_deserialize_exact(fake_bob.key_package())
        .unwrap()
        .validate(alice.p().crypto(), ProtocolVersion::Mls10)
        .unwrap();
    let (bad_commit, _w) =
        mls::add_members(&alice.p(), &mut ga, &alice.id, &[fake_bob_kp]).unwrap();
    let epoch = gb.epoch();
    let res = bob.store.tx(|c| {
        let p = MlsProvider::new(&bob.crypto, c);
        let mut g = mls::load_group(&p, &gid)?.unwrap();
        mls::process(&p, &mut g, &bad_commit, &aiks).map(|_| ())
    });
    assert!(
        matches!(res, Err(MlsError::Rejected(ref m)) if m.contains("signature")),
        "{res:?}"
    );
    let reloaded = mls::load_group(&bob.p(), &gid).unwrap().unwrap();
    assert_eq!(
        reloaded.epoch(),
        epoch,
        "rejected commit must not advance the epoch"
    );
}

#[test]
fn group_ids_are_deterministic() {
    let (a, b) = ([1u8; 16], [2u8; 16]);
    assert_eq!(mls::dm_group_id(&a, &b), mls::dm_group_id(&b, &a));
    assert_ne!(mls::dm_group_id(&a, &b), mls::self_group_id(&a));
    // SHA-256("msv-dm" || 01*16 || 02*16)[..16]
    let mut input = b"msv-dm".to_vec();
    input.extend_from_slice(&a);
    input.extend_from_slice(&b);
    use sha2::Digest;
    assert_eq!(
        mls::dm_group_id(&a, &b).as_slice(),
        &sha2::Sha256::digest(&input)[..16]
    );
}
