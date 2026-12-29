use super::*;
use crate::google::Drive;
use crate::library::tests::{Note, Temp};
use crate::{Doc, Library};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// На диске только метка, содержимое держим отдельно. Чтение или запись мимо
/// хранилища сразу видны при следующем открытии.
#[derive(Default)]
pub(crate) struct Backend {
    files: Mutex<std::collections::HashMap<PathBuf, Vec<u8>>>,
    pub backups: Mutex<Vec<(String, Vec<u8>)>>,
    pub fail_write: AtomicBool,
    pub fail_backup: AtomicBool,
    pub during_backup: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    writes: AtomicUsize,
}

impl LibraryStorage for Backend {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        assert!(path.is_absolute());
        if fs::read(path)? != b"stored" {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.files.lock().unwrap().get(path).cloned().ok_or(io::ErrorKind::NotFound.into())
    }

    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        assert!(path.is_absolute());
        self.writes.fetch_add(1, Relaxed);
        if self.fail_write.load(Relaxed) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, b"stored")?;
        self.files.lock().unwrap().insert(path.to_owned(), data.to_vec());
        Ok(())
    }

    fn backup(&self, name: &str, data: &[u8]) -> io::Result<()> {
        if self.fail_backup.load(Relaxed) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        if let Some(change) = self.during_backup.lock().unwrap().take() {
            change();
        }
        self.backups.lock().unwrap().push((name.to_owned(), data.to_vec()));
        Ok(())
    }
}

#[test]
fn storage_read_errors_abort_before_writes_or_cleanup() {
    let dir = Temp::new("storage-read");
    let backend = Arc::new(Backend::default());
    let open = || Library::<Note>::open_with_storage(dir.0.clone(), || panic!(), backend.clone());
    fs::create_dir_all(&dir.0).unwrap();
    let legacy = dir.0.join("drive.state");
    fs::write(&legacy, b"not ours").unwrap();
    for name in ["google.state", "icloud.state", "server.state", "server-address.state", "doc.json"] {
        let path = dir.0.join(name);
        fs::write(&path, b"untouched").unwrap();
        assert_eq!(open().err().unwrap().kind(), io::ErrorKind::PermissionDenied, "{name}");
        assert_eq!(fs::read(&path).unwrap(), b"untouched");
        fs::remove_file(path).unwrap();
    }
    let doc = dir.0.join("doc.json");
    fs::write(&doc, b"stored").unwrap();
    assert_eq!(open().err().unwrap().kind(), io::ErrorKind::NotFound);
    assert_eq!(backend.writes.load(Relaxed), 0);
    backend.write(&doc, b"{}").unwrap();
    assert_eq!(open().err().unwrap().kind(), io::ErrorKind::InvalidData);
    fs::remove_file(doc).unwrap();
    backend.write(&dir.0.join("google.state"), b"{}").unwrap();
    assert_eq!(open().err().unwrap().kind(), io::ErrorKind::InvalidData);
    backend.write(&dir.0.join("google.state"), b"").unwrap();
    open().unwrap();
    assert_eq!(fs::read(legacy).unwrap(), b"not ours");
}

#[test]
fn storage_retries_deferred_saves_and_keeps_drafts_until_committed() {
    let dir = Temp::new("storage-deferred");
    let backend = Arc::new(Backend::default());
    let open = || Library::open_with_storage(dir.0.clone(), || vec![Doc::new("a", "First", 5, Note("one".into()))], backend.clone()).unwrap();
    let mut lib = open();
    assert!(!dir.0.exists());
    lib.drive = Some(Drive::default());
    lib.drive.as_mut().unwrap().account = "account".into();
    lib.drive_dirty = true;
    backend.fail_write.store(true, Relaxed);
    lib.save_now(9);
    assert!(lib.unsaved() && lib.drive_dirty && lib.due.is_some() && lib.problem.is_some());
    assert!(!dir.0.exists());
    backend.fail_write.store(false, Relaxed);
    lib.save_now(10);
    assert!(!lib.unsaved() && !lib.drive_dirty && lib.problem.is_none());
    assert_eq!(open().drive.unwrap().account, "account");
    assert!(lib.hold_back(Some("a".into())));
    lib.doc_mut().0.push_str(" draft");
    lib.save_now(11);
    assert!(open().doc().needs_review());
    backend.fail_write.store(true, Relaxed);
    lib.hold_back(None);
    assert!(lib.unsaved() && lib.doc().held());
    assert!(open().doc().needs_review());
    backend.fail_write.store(false, Relaxed);
    lib.save_now(12);
    let restored = open();
    assert_eq!(restored.doc().0, "one draft");
    assert!(!restored.doc().held());
}

#[test]
fn storage_prepare_failure_precedes_serialization_and_keeps_the_last_version() {
    let dir = Temp::new("storage-sidecar");
    let backend = Arc::new(Backend::default());
    let open = || Library::<Note>::open_with_storage(dir.0.clone(), Vec::new, backend.clone()).unwrap();
    let mut lib = open();
    lib.doc_mut().0 = "ready".into();
    lib.save_now(1);
    lib.doc_mut().0 = "missing sidecar".into();
    lib.save_now(2);
    assert!(lib.unsaved() && lib.problem.is_some());
    assert_eq!(backend.writes.load(Relaxed), 1);
    assert_eq!(open().doc().0, "ready");
    lib.doc_mut().0 = "recovered".into();
    lib.save_now(3);
    assert_eq!(open().doc().0, "recovered");
}
