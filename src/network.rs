//! The dependency side of the zero-network guarantee, checked against the lockfile this
//! binary was built from. scripts/check_zero_network.py applies the same list and rule.
const LOCK: &str = include_str!("../Cargo.lock");
const DENYLIST: &str = include_str!("../scripts/network-denylist.txt");

/// Matches a denied crate and its family, so `hyper` also covers `hyper-util`.
fn is_denied(package: &str) -> bool {
    let package = package.replace('_', "-");
    DENYLIST.lines().any(|denied| {
        package
            .strip_prefix(&denied.replace('_', "-"))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    })
}
fn scan(lock: &str) -> (usize, Vec<&str>) {
    let names: Vec<_> = lock
        .lines()
        .filter_map(|l| l.strip_prefix("name = \"")?.strip_suffix('"'))
        .collect();
    let denied = names.iter().copied().filter(|n| is_denied(n)).collect();
    (names.len(), denied)
}
/// Number of locked packages and those that can open a network connection.
pub fn locked_packages() -> (usize, Vec<&'static str>) {
    scan(LOCK)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_network_crates_and_their_families() {
        let lock = |names: &[&str]| -> String {
            let entry = |n| format!("[[package]]\nname = \"{n}\"\nversion = \"1.0.0\"\n");
            names.iter().map(entry).collect()
        };
        let bad = [
            "reqwest",
            "hyper-util",
            "ureq",
            "tokio-tungstenite",
            "rustls",
            "rustls-pki-types",
            "openssl-sys",
            "curl",
            "curl-sys",
            "tiny_http",
            "socket2",
        ];
        assert_eq!(scan(&lock(&bad)), (bad.len(), bad.to_vec()));
        assert_eq!(scan(&lock(&["httparse", "smallvec", "h2o"])), (3, vec![]));
    }
}
