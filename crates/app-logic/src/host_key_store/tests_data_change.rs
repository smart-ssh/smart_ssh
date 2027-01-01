use super::*;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// Issue #672: trusting a key notifies `HostKeys`; a plain check does not.
#[tokio::test(flavor = "multi_thread")]
async fn test_trust_notifies_host_keys_and_check_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let notifier = DataChangeNotifier::with_window(Duration::from_millis(30));
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    notifier.subscribe(Arc::new(move |k| {
        tx.lock().unwrap().send(k.clone()).unwrap()
    }));
    let store = crate::test_support::database_host_keys(dir.path())
        .await
        .with_data_changes(notifier);

    store.check("example.invalid", 22, b"k");
    assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
    store.trust("example.invalid", 22, b"k").unwrap();
    let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(got, std::collections::BTreeSet::from([DataKind::HostKeys]));
}

/// A failed write of the trusted key sends no notification.
#[tokio::test(flavor = "multi_thread")]
async fn test_failed_trust_does_not_notify() {
    let dir = tempfile::tempdir().unwrap();
    let notifier = DataChangeNotifier::with_window(Duration::from_millis(30));
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    notifier.subscribe(Arc::new(move |k| {
        tx.lock().unwrap().send(k.clone()).unwrap()
    }));
    let db = crate::test_support::security_store(dir.path()).await;
    let store = DatabaseHostKeyStore::load(db.clone())
        .await
        .unwrap()
        .with_data_changes(notifier);
    db.close().await;

    assert!(store.trust("example.invalid", 22, b"k").is_err());
    assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
}
