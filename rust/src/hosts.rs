use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

fn port() -> u16 {
    22
}
fn saved() -> String {
    "saved".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub name: String,
    pub destination: String,
    #[serde(default)]
    pub user: String,
    #[serde(default = "port")]
    pub port: u16,
    #[serde(default)]
    pub identity: String,
    #[serde(default = "saved")]
    pub source: String,
}

impl Host {
    pub fn new(name: &str, destination: &str) -> Self {
        Self {
            name: name.into(),
            destination: destination.into(),
            user: String::new(),
            port: 22,
            identity: String::new(),
            source: saved(),
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 160,
            "Enter a name between 1 and 160 characters."
        );
        ensure!(
            !self.destination.is_empty()
                && !self.destination.starts_with('-')
                && self
                    .destination
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_.:@%+[]-".contains(c)),
            "Enter a valid host address or SSH alias."
        );
        ensure!(
            self.user.is_empty()
                || (self
                    .user
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && self
                        .user
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_.@-".contains(c))),
            "Enter a valid username."
        );
        ensure!(self.port > 0, "Port must be between 1 and 65535.");
        ensure!(
            !self.identity.contains(['\0', '\n', '\r']),
            "Invalid SSH key path."
        );
        Ok(())
    }
    pub fn options(&self) -> Vec<String> {
        if self.source != "saved" {
            return vec![];
        }
        let mut args = vec!["-p".into(), self.port.to_string()];
        if !self.user.is_empty() {
            args.extend(["-l".into(), self.user.clone()]);
        }
        if !self.identity.is_empty() {
            args.extend([
                "-i".into(),
                expand_home(&self.identity, &home())
                    .to_string_lossy()
                    .into(),
            ]);
        }
        args
    }
    pub fn subtitle(&self) -> String {
        if self.source != "saved" {
            format!("SSH config · {}", self.destination)
        } else {
            format!(
                "{}{}:{}",
                if self.user.is_empty() {
                    String::new()
                } else {
                    format!("{}@", self.user)
                },
                self.destination,
                self.port
            )
        }
    }
}
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}
pub fn expand_home(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        home.to_owned()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        path.into()
    }
}
pub fn store_path() -> PathBuf {
    // Keep the original settings location so rebranding does not lose saved hosts.
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
        .join("ssh-deck/hosts.json")
}
pub fn load(path: &Path) -> Result<Vec<Host>> {
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut hosts: Vec<Host> =
        serde_json::from_slice(&data).context("Invalid saved host settings")?;
    for host in &mut hosts {
        host.source = saved();
        host.validate()?;
    }
    Ok(hosts)
}
pub fn save(path: &Path, hosts: &[Host]) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    for host in hosts {
        host.validate()?;
    }
    let parent = path.parent().context("Missing settings directory")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut tmp, hosts)?;
    writeln!(tmp)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
pub fn discover(config: &Path, home: &Path) -> Result<Vec<Host>> {
    fn visit(
        path: &Path,
        home: &Path,
        depth: usize,
        seen: &mut HashSet<PathBuf>,
        found: &mut BTreeMap<String, Host>,
    ) -> Result<()> {
        if depth > 16 || !seen.insert(fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())) {
            return Ok(());
        }
        let text = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).with_context(|| format!("Cannot read {}", path.display())),
        };
        for line in text.lines() {
            let line = line.trim_start();
            let line = if let Some(i) = line.find('=') {
                if line[..i].trim().chars().all(|c| c.is_ascii_alphabetic()) {
                    format!("{} {}", &line[..i], &line[i + 1..])
                } else {
                    line.into()
                }
            } else {
                line.into()
            };
            let Some(parts) = shlex::split(&line) else {
                continue;
            };
            let Some(key) = parts.first() else { continue };
            if key.eq_ignore_ascii_case("host") {
                for alias in &parts[1..] {
                    if alias.contains(['*', '?', '!']) {
                        continue;
                    }
                    let mut host = Host::new(alias, alias);
                    host.source = path.to_string_lossy().into();
                    if host.validate().is_ok() {
                        found.entry(alias.clone()).or_insert(host);
                    }
                }
            } else if key.eq_ignore_ascii_case("include") {
                for pattern in &parts[1..] {
                    let mut p = expand_home(pattern, home);
                    if p.is_relative() {
                        p = if path.starts_with("/etc/ssh") {
                            PathBuf::from("/etc/ssh")
                        } else {
                            home.join(".ssh")
                        }
                        .join(p);
                    }
                    if let Ok(paths) = glob::glob(&p.to_string_lossy()) {
                        for child in paths.flatten() {
                            visit(&child, home, depth + 1, seen, found)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
    let mut found = BTreeMap::new();
    visit(config, home, 0, &mut HashSet::new(), &mut found)?;
    let mut hosts: Vec<_> = found.into_values().collect();
    hosts.sort_by_key(|h| h.name.to_lowercase());
    Ok(hosts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_options_and_invalid_identity() {
        for dest in ["-oProxyCommand=id", "x y", "$(id)", "", "x\n"] {
            assert!(Host::new("test", dest).validate().is_err());
        }
        assert!(Host::new("ipv6", "[::1]").validate().is_ok());
    }
    #[test]
    fn discovers_include_and_preserves_config_options() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ssh = root.path().join(".ssh");
        fs::create_dir(&ssh)?;
        fs::write(
            ssh.join("config"),
            "Host=alpha wild* !no # ignored\nInclude parts/*\n",
        )?;
        fs::create_dir(ssh.join("parts"))?;
        fs::write(ssh.join("parts/a"), "Host beta\nInclude config\n")?;
        let hosts = discover(&ssh.join("config"), root.path())?;
        assert_eq!(
            hosts.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            ["alpha", "beta"]
        );
        assert!(hosts[0].options().is_empty());
        Ok(())
    }
    #[test]
    fn settings_round_trip_private() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let p = dir.path().join("hosts.json");
        let h = Host::new("lab", "lab");
        save(&p, std::slice::from_ref(&h))?;
        assert_eq!(load(&p)?, [h]);
        assert_eq!(fs::metadata(p)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }
}
