//! Équipage, de bout en bout sur une vraie base : un MULTIPASS inscrit devient ami réciproque du Capitaine, chacun a la fiche
//! de l'autre dans son carnet (celle du Capitaine remplie de ce que sa « Ma fiche » publie), une seule fois ; et « Relier »
//! par email trouve un membre d'une station sœur.

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use astro_crypto::FileKeySource;
use astro_dav::{DavConfig, DavState, FsBlobStore, ingest};
use astro_db::{Db, SqliteReplayStore};
use astro_nostr_proto::{Event, UnsignedEvent};
use astro_sync::Projector;
use astroportd::address_book::AddressBook;
use astroportd::crew::{Crew, GROUP_CAPTAIN, GROUP_MEMBERS};
use astroportd::identity_links::IdentityLinks;
use astroportd::invites::Invites;
use astroportd::register::{Limits, PublishFn, Registrar};
use rusqlite::types::Value as V;
use serde_json::Value;

const CAPTAIN: [u8; 32] = [0xC1; 32];

fn hex(s: &[u8; 32]) -> String {
    astro_nostr_proto::pubkey_of(s).unwrap()
}

struct Bench {
    db: Arc<Db>,
    registrar: Arc<Registrar>,
    book: Arc<AddressBook<FsBlobStore>>,
    links: Arc<IdentityLinks<FsBlobStore>>,
    dav: Arc<DavState<FsBlobStore>>,
    crew: Crew<FsBlobStore>,
    dir: std::path::PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn store(db: &Db, e: Event) {
    db.writer()
        .transaction(move |tx| {
            astro_db::events::insert_event(tx, &e)?;
            astro_db::apply_statements(tx, &Projector::plan(&e).unwrap())?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn bench(tag: &str) -> Bench {
    let dir = std::env::temp_dir().join(format!("astroportd-crew-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("nostr");
    std::fs::create_dir_all(root.join("capitaine@example.org")).unwrap();
    let nsec = bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").unwrap(), &CAPTAIN).unwrap();
    std::fs::write(root.join("capitaine@example.org/.secret.nostr"), format!("NSEC={nsec}; NPUB=x; HEX={}\n", hex(&CAPTAIN))).unwrap();
    let db = Arc::new(Db::open(&dir.join("u.db"), 2).unwrap());
    db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'captain', 'capitaine@example.org', 1)", vec![V::Text(hex(&CAPTAIN))]).await.unwrap();
    // « Ma fiche » du Capitaine, publiée : son profil.
    let profile = serde_json::json!({ "name": "Fred Capitaine", "about": "Capitaine de la station", "website": "https://station.example" }).to_string();
    store(&db, UnsignedEvent { created_at: 1_700_000_000, kind: 0, tags: vec![], content: profile }.sign(&CAPTAIN).unwrap()).await;
    let blobs = Arc::new(FsBlobStore::open(dir.join("blobs")).unwrap());
    let keys: Arc<dyn astro_crypto::KeySource> = Arc::new(FileKeySource::new(&root));
    let dav = Arc::new(DavState { db: db.clone(), blobs: blobs.clone(), replay: Arc::new(SqliteReplayStore::in_memory().unwrap()), publisher: None, config: DavConfig::new(b"secret".to_vec()), on_upload: None });
    let links = Arc::new(IdentityLinks::new(db.clone(), dav.clone(), None, None));
    let registrar = Arc::new(Registrar::new(db.clone(), root, "0".repeat(64), Arc::new(|hex| format!("jeton-{}", &hex[..8])), Limits::default()).with_captain(Some(hex(&CAPTAIN))));
    let published: Arc<Mutex<Vec<Event>>> = Arc::default();
    let publish: PublishFn = Arc::new(move |e| {
        let sink = published.clone();
        Box::pin(async move {
            sink.lock().unwrap().push(e);
            Ok(())
        })
    });
    let invites = Arc::new(Invites::new(db.clone(), blobs, keys, registrar.clone(), publish).with_links(links.clone()));
    let book = Arc::new(AddressBook::new(db.clone(), dav.clone(), links.clone(), None));
    let crew = Crew::new(db.clone(), invites, Some(book.clone()), None);
    Bench { db, registrar, book, links, dav, crew, dir }
}

async fn follows(db: &Db, who: &str, target: &str) -> bool {
    astroportd::friends::mutual(db, who, target).await
}

/// Fiches du carnet de `owner` rangées dans `group`.
async fn in_group(b: &Bench, owner: &str, group: &str) -> Vec<Value> {
    b.book.list(owner, "", Some(group)).await.unwrap()["contacts"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_new_member_and_the_captain_become_mutual_friends_with_each_others_card_once() {
    let b = bench("link").await;
    let captain = hex(&CAPTAIN);
    let member = b.registrar.register(None, "lea@example.org", "fr").await.unwrap().account.hex;
    let guest = b.registrar.register_guest(None, Some("passant"), "fr").await.unwrap().account.hex;
    assert!(!follows(&b.db, &member, &captain).await, "avant : le membre suit le Capitaine, sans retour");

    let report = b.crew.sweep().await.unwrap();
    assert_eq!((report.linked, report.failed), (1, 0), "l'invité attend d'être devenu membre");
    assert!(follows(&b.db, &member, &captain).await && follows(&b.db, &captain, &member).await, "amis réciproques");
    assert!(!follows(&b.db, &guest, &captain).await);
    // Amis réciproques : « Ami » par défaut dans les cercles, sans rien ranger.
    assert_eq!(astroportd::proximity::default_level(true), 3);

    // Chez le membre : la fiche du Capitaine, remplie de son profil publié.
    let cap_cards = in_group(&b, &member, GROUP_CAPTAIN).await;
    assert_eq!(cap_cards.len(), 1, "{cap_cards:?}");
    assert_eq!((cap_cards[0]["name"].as_str(), cap_cards[0]["pubkey"].as_str()), (Some("Fred Capitaine"), Some(captain.as_str())));
    let card = b.book.get(&member, cap_cards[0]["path"].as_str().unwrap()).await.unwrap();
    assert_eq!(card["fields"]["about"], "Capitaine de la station");
    // Chez le Capitaine : la fiche du membre, reliée à sa clé.
    let crew_cards = in_group(&b, &captain, GROUP_MEMBERS).await;
    assert_eq!((crew_cards.len(), crew_cards[0]["pubkey"].as_str()), (1, Some(member.as_str())), "{crew_cards:?}");

    // Une seule fois : le membre efface la fiche du Capitaine, le passage suivant ne la recrée pas.
    b.book.delete(&member, cap_cards[0]["path"].as_str().unwrap()).await.unwrap();
    assert_eq!(b.crew.sweep().await.unwrap().linked, 0);
    assert!(in_group(&b, &member, GROUP_CAPTAIN).await.is_empty());
}

#[tokio::test]
async fn linking_a_card_by_email_finds_a_member_of_a_sister_station() {
    let b = bench("email").await;
    let captain = hex(&CAPTAIN);
    // Jerry est inscrit sur une station sœur : son DID public est arrivé par le crawl (hosted = 0).
    let jerry = hex(&[0x0E; 32]);
    b.db.writer().execute("INSERT INTO identities(hex, role, email, hosted) VALUES (?1, 'multipass', 'jerry@mumbu.example', 0)", vec![V::Text(jerry.clone())]).await.unwrap();
    let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Jerry\r\nEND:VCARD\r\n";
    let path = ingest::ingest(&b.dav, &captain, "/_/Contacts", "jerry.vcf", Some("text/vcard"), std::io::Cursor::new(card.as_bytes().to_vec())).await.unwrap().path;
    b.links.sync_owner(&captain).await.unwrap();

    b.links.link(&captain, &path, Some("Jerry@Mumbu.example")).await.unwrap();
    assert_eq!(b.book.get(&captain, &path).await.unwrap()["pubkey"].as_str(), Some(jerry.as_str()));
    // Adresse inconnue partout : le refus dit quoi faire.
    let err = b.links.link(&captain, &path, Some("personne@nulle.part")).await.unwrap_err();
    assert!(format!("{err:?}").contains("npub"), "{err:?}");
}
