//! Integration tests against a real server. Set `MORGOTH_TEST_URI`, e.g.
//! `MORGOTH_TEST_URI=mongodb://127.0.0.1:27099 cargo test -p morgoth-core`.

use std::time::Duration;

use morgoth_core::bson::{Bson, doc};
use morgoth_core::client::{self, FindSpec};
use morgoth_core::connection::ConnectionProfile;
use morgoth_core::{ejson, shell};

fn profile() -> Option<ConnectionProfile> {
    let uri = std::env::var("MORGOTH_TEST_URI").ok()?;
    Some(ConnectionProfile {
        use_uri: true,
        uri,
        ..Default::default()
    })
}

#[tokio::test]
async fn end_to_end() {
    let Some(p) = profile() else {
        eprintln!("MORGOTH_TEST_URI not set; skipping");
        return;
    };
    let (c, info) = client::connect(&p).await.unwrap();
    assert!(!info.version.is_empty());
    let db = format!("morgoth_test_{}", std::process::id());
    let coll = "people";

    client::create_collection(&c, &db, coll).await.unwrap();
    let docs: Vec<_> = (0..25).map(|i| doc! { "n": i, "name": format!("p{i}"), "even": i % 2 == 0 }).collect();
    let ids = client::insert_documents(&c, &db, coll, docs).await.unwrap();
    assert_eq!(ids.len(), 25);

    let dbs = client::list_databases(&c).await.unwrap();
    assert!(dbs.iter().any(|d| d.name == db));
    let colls = client::list_collections(&c, &db).await.unwrap();
    assert_eq!(colls.len(), 1);

    // Paged find with shell-syntax filter, sort and projection.
    let spec = FindSpec {
        filter: ejson::parse_document("{even: true}").unwrap(),
        projection: Some(ejson::parse_document("{name: 1}").unwrap()),
        sort: Some(ejson::parse_document("{n: -1}").unwrap()),
        skip: 2,
        limit: 5,
    };
    let r = client::find(&c, &db, coll, &spec, true).await.unwrap();
    assert_eq!(r.total, Some(13));
    assert_eq!(r.docs.len(), 5);
    assert_eq!(r.docs[0].get_str("name").unwrap(), "p20");
    assert!(r.docs[0].get("n").is_none());

    let explain = client::explain_find(&c, &db, coll, &spec).await.unwrap();
    assert!(explain.contains_key("queryPlanner"));

    let agg = client::aggregate(
        &c,
        &db,
        coll,
        ejson::parse_pipeline("[{$group: {_id: '$even', c: {$sum: 1}}}, {$sort: {_id: 1}}]").unwrap(),
        100,
    )
    .await
    .unwrap();
    assert_eq!(agg.docs.len(), 2);

    // CRUD on a single document.
    let first = client::find(
        &c,
        &db,
        coll,
        &FindSpec {
            filter: doc! {"n": 0},
            ..Default::default()
        },
        false,
    )
    .await
    .unwrap()
    .docs
    .remove(0);
    let id = first.get("_id").unwrap().clone();
    client::set_field(&c, &db, coll, &id, "name", Some(Bson::String("zero".into()))).await.unwrap();
    let mut edited = first.clone();
    edited.insert("extra", doc! { "a": 1 });
    edited.insert("name", "zero!");
    client::replace_document(&c, &db, coll, &id, edited).await.unwrap();
    let again = client::find(
        &c,
        &db,
        coll,
        &FindSpec {
            filter: doc! {"_id": id.clone()},
            ..Default::default()
        },
        false,
    )
    .await
    .unwrap()
    .docs;
    assert_eq!(again[0].get_str("name").unwrap(), "zero!");
    let dup = client::duplicate_document(&c, &db, coll, &again[0]).await.unwrap();
    assert_ne!(dup, id);
    assert_eq!(client::delete_documents(&c, &db, coll, vec![id, dup]).await.unwrap(), 2);

    // Indexes.
    let name = client::create_index(&c, &db, coll, doc! { "name": 1 }, None, true, false).await.unwrap();
    let idx = client::list_indexes(&c, &db, coll).await.unwrap();
    assert!(idx.iter().any(|i| i.name == name && i.unique));
    client::drop_index(&c, &db, coll, &name).await.unwrap();

    client::rename_collection(&c, &db, coll, "people2").await.unwrap();

    // Shell through mongosh, when available.
    if let Some(sh) = shell::find_mongosh() {
        let out = shell::run_mongosh(&sh, &p.to_uri(true), &db, "db.people2.countDocuments({})", Duration::from_secs(60))
            .await
            .unwrap();
        assert!(out.success, "{out:?}");
        assert_eq!(out.stdout.trim(), "24");
    }

    client::drop_database(&c, &db).await.unwrap();
}

#[tokio::test]
async fn export_import_round_trip() {
    use morgoth_core::transfer::{self, ExportFormat, ExportSpec, ImportFormat};
    let Some(p) = profile() else {
        eprintln!("MORGOTH_TEST_URI not set; skipping");
        return;
    };
    let (c, _) = client::connect(&p).await.unwrap();
    let db = format!("morgoth_xfer_{}", std::process::id());
    let docs: Vec<_> = (0..12)
        .map(|i| doc! { "n": i, "name": format!("p{i}"), "addr": { "city": "X", "zip": "007" }, "tags": ["a"], "when": morgoth_core::bson::DateTime::from_millis(1_600_000_000_000 + i) })
        .collect();
    client::insert_documents(&c, &db, "src", docs).await.unwrap();
    let dir = std::env::temp_dir().join(format!("morgoth_xfer_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (fmt, ifmt) in [
        (ExportFormat::JsonArray, ImportFormat::Json),
        (ExportFormat::JsonLines, ImportFormat::Json),
        (ExportFormat::Csv, ImportFormat::Csv),
    ] {
        let path = dir.join(format!("out.{}", fmt.extension())).display().to_string();
        let spec = ExportSpec {
            filter: doc! { "n": { "$gte": 2 } },
            projection: None,
            sort: Some(doc! { "n": 1 }),
            format: fmt,
            path: path.clone(),
        };
        assert_eq!(transfer::export_collection(&c, &db, "src", &spec).await.unwrap(), 10);
        let dst = format!("dst_{}", fmt.extension());
        assert_eq!(transfer::import_file(&c, &db, &dst, &path, ifmt).await.unwrap(), 10);
        let r = client::find(
            &c,
            &db,
            &dst,
            &FindSpec {
                filter: doc! { "n": 5 },
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
        let d = &r.docs[0];
        assert_eq!(d.get_str("name").unwrap(), "p5", "{fmt:?}");
        assert_eq!(d.get_document("addr").unwrap().get_str("zip").unwrap(), "007", "{fmt:?}");
        assert!(d.get_datetime("when").is_ok(), "{fmt:?}: {d}");
        assert!(matches!(d.get("_id"), Some(Bson::ObjectId(_))), "{fmt:?}");
    }
    client::drop_database(&c, &db).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
