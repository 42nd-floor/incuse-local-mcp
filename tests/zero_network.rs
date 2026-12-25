//! No HTTP, TLS or socket client may enter the lockfile or the source.
use incuse_local_mcp::network;
use std::{fs, path::Path};

#[test]
fn lockfile_has_no_network_crates() {
    let (total, denied) = network::locked_packages();
    assert!(total > 50, "Cargo.lock was not parsed");
    assert!(denied.is_empty(), "network crates: {denied:?}");
}

#[test]
fn source_opens_no_sockets() {
    fn visit(folder: &Path, files: &mut usize) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, files);
                continue;
            }
            *files += 1;
            let text = fs::read_to_string(&path).unwrap();
            for api in [
                "std::net",
                "TcpStream",
                "TcpListener",
                "UdpSocket",
                "UnixStream",
            ] {
                assert!(!text.contains(api), "{api} in {}", path.display());
            }
        }
    }
    let mut files = 0;
    visit(Path::new("src"), &mut files);
    assert!(files > 10);
}
