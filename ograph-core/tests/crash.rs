//! A process killed while it creates a store leaves a store that opens.

use ograph_core::store::Store;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const CHILD: &str = "OGRAPH_CRASH_CHILD_STORE";

/// The child creates one store; the parent kills it the moment the file it watches has a length:
/// the `.new` file redb is still writing, or the store once it is renamed in.
#[test]
fn a_store_whose_creator_was_killed_opens() {
    if let Ok(path) = std::env::var(CHILD) {
        Store::open(Path::new(&path)).unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }
    let root = std::env::temp_dir().join(format!("ograph-crash-test-{}", std::process::id()));
    for round in 0..10 {
        let dir = root.join(round.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("store.redb");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_store_whose_creator_was_killed_opens", "--test-threads", "1"])
            .env(CHILD, &path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Even rounds kill the child while it builds the `.new` file, odd ones once it is in place.
        let mut watched = path.clone().into_os_string();
        if round % 2 == 0 {
            watched.push(".new");
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let has_length = |p: &std::ffi::OsStr| std::fs::metadata(p).is_ok_and(|m| m.len() > 0);
        // The `.new` file lives only until the rename, so a poll that misses it stops at the store.
        while !has_length(&watched) && !has_length(path.as_os_str()) {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("round {round}: the child exited ({status}) before it made {}", path.display());
            }
            assert!(std::time::Instant::now() < deadline, "round {round}: no store after 60 s");
            std::thread::sleep(Duration::from_micros(50));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        Store::open(&path).unwrap_or_else(|e| panic!("round {round}: {} does not open: {e}", path.display())).snapshot().unwrap();
    }
    std::fs::remove_dir_all(&root).unwrap();
}
