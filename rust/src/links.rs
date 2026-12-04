use crate::forward::Target;
use anyhow::{Result, ensure};
use regex::Regex;
use std::sync::LazyLock;
pub const EXTENSIONS: &str = "png|jpe?g|webp|bmp|gif|tiff?|mp4|webm|mkv|mov|avi|m4v|ogv|txt|log|md|json|ya?ml|toml|csv|py|sh|xml|ini|cfg|out|err|js|jsx|ts|tsx|c|h|cpp|hpp|rs|go|java|jl|css|html?|svg|sql|r|pdf|zip|gz|tar|npz|npy|ipynb";
// Used by VTE's PCRE2 matcher, not Rust's regex engine (lookarounds are intentional).
pub fn match_pattern() -> String {
    let c = r#"[^\s<>"'`|\\\[\]()]"#;
    let loc = r"(?::[1-9]\d*(?::[1-9]\d*)?|\#L[1-9]\d*(?:C[1-9]\d*)?(?:-L?\d+(?:C\d+)?)?)?";
    format!(
        r#"(?<![\w./:@%+~-])(?:\[[^\]\r\n]+\]\((?:<[^>\r\n]+>|(?:[^()\r\n]|\([^()\r\n]*\))+)\)|`[^`\r\n]+`|"[^"\r\n]+"|'[^'\r\n]+'|[A-Za-z][A-Za-z0-9+.-]*://[^\s<>"'`|\\()]+|(?:(?:/|~/|\.\.?/|[\w.-]+/){c}+|[\w.-]+\.(?i:{EXTENSIONS}){loc}(?![\w./-])))"#
    )
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}
impl FileLink {
    pub fn relative(&self) -> bool {
        !self.path.starts_with('/') && !self.path.starts_with("~/") && self.path != "~"
    }
    pub fn remote_path(&self, directory: Option<&str>) -> Result<String> {
        if self.path == "~" {
            return Ok(".".into());
        }
        if let Some(rest) = self.path.strip_prefix("~/") {
            return Ok(if rest.is_empty() { "." } else { rest }.into());
        }
        if !self.relative() {
            return Ok(self.path.clone());
        }
        let d = directory.unwrap_or("");
        ensure!(
            d.starts_with('/') || d.starts_with("~/") || d == "~",
            "Choose an absolute remote folder or a folder starting with ~/."
        );
        let d = if d == "~" {
            "."
        } else {
            d.strip_prefix("~/").unwrap_or(d)
        };
        Ok(format!("{}/{}", d.trim_end_matches('/'), self.path))
    }
}
fn clean(s: &str) -> bool {
    !s.chars().any(|c| c < ' ' || c == '\u{7f}')
}
fn location(value: &str) -> (&str, Option<u32>, Option<u32>) {
    static LOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?::([1-9]\d*)(?::([1-9]\d*))?|#L([1-9]\d*)(?:C([1-9]\d*))?(?:-L?\d+(?:C\d+)?)?)$",
        )
        .unwrap()
    });
    let Some(c) = LOC.captures(value) else {
        return (value, None, None);
    };
    let n = |s: regex::Match<'_>| {
        s.as_str()
            .parse::<u32>()
            .unwrap_or(i32::MAX as u32)
            .min(i32::MAX as u32)
    };
    (
        &value[..c.get(0).unwrap().start()],
        c.get(1).or(c.get(3)).map(n),
        c.get(2).or(c.get(4)).map(n),
    )
}
fn file_uri(value: &str) -> Option<&str> {
    let s = value.strip_prefix("file:")?;
    let s = if let Some(authority) = s.strip_prefix("//") {
        &authority[authority.find('/')?..]
    } else {
        s
    };
    if !s.starts_with('/') || s.contains('?') {
        return None;
    }
    Some(s)
}
fn normalized(value: &str, hyperlink: bool) -> Option<&str> {
    if value.is_empty() || value.len() > 8192 || !clean(value) {
        return None;
    }
    let mut v = value.trim();
    let mut markdown = false;
    if !hyperlink {
        if v.starts_with('[')
            && v.ends_with(')')
            && let Some(i) = v.find("](")
        {
            v = &v[i + 2..v.len() - 1];
            markdown = true;
        }
        if v.len() > 1
            && [("`", "`"), ("\"", "\""), ("'", "'"), ("<", ">")]
                .iter()
                .any(|(a, b)| v.starts_with(a) && v.ends_with(b))
        {
            v = &v[1..v.len() - 1];
        } else if !markdown {
            v = v.trim_end_matches(['.', ',', ';', '!']);
        }
    }
    Some(v)
}
pub fn parse(value: &str, hyperlink: bool) -> Option<FileLink> {
    let v = normalized(value, hyperlink)?;
    let (path, line, column) = if v.starts_with("file:") {
        let u = file_uri(v)?;
        let (p, l, c) = location(u);
        let p = if l.is_none() { p.split('#').next()? } else { p };
        (
            percent_encoding::percent_decode_str(p)
                .decode_utf8()
                .ok()?
                .into_owned(),
            l,
            c,
        )
    } else {
        let (p, l, c) = location(v);
        static EXT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(&format!(r"(?i)\.({EXTENSIONS})$")).unwrap());
        static SCHEME: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());
        if SCHEME.is_match(p)
            || (p != "~"
                && !p.starts_with('/')
                && !p.starts_with("~/")
                && !p.starts_with("./")
                && !p.starts_with("../")
                && !p.contains('/')
                && !EXT.is_match(p))
        {
            return None;
        }
        (p.to_string(), l, c)
    };
    if path.is_empty() || !clean(&path) || path.contains("://") {
        return None;
    }
    Some(FileLink { path, line, column })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebLink {
    pub target: Target,
    scheme: String,
    suffix: String,
}
impl WebLink {
    pub fn parse(value: &str, hyperlink: bool) -> Option<Self> {
        let value = normalized(value, hyperlink)?;
        if value.chars().any(|c| c.is_whitespace() || c == '\\')
            || percent_encoding::percent_decode_str(value).any(|c| c < 32 || c == 127)
        {
            return None;
        }
        let (scheme, rest) = value.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        let (host, port) = if authority.starts_with('[') {
            let end = authority.find(']')? + 1;
            (&authority[..end], &authority[end..])
        } else {
            let end = authority.find(':').unwrap_or(authority.len());
            (&authority[..end], &authority[end..])
        };
        let port = if port.is_empty() {
            if scheme == "https" { 443 } else { 80 }
        } else {
            let port = port.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            port.parse::<u16>().ok()?
        };
        let target = Target::new(host, port)?;
        let suffix = &rest[end..];
        Some(Self {
            target,
            scheme,
            suffix: if suffix.starts_with('/') {
                suffix.into()
            } else {
                format!("/{suffix}")
            },
        })
    }
    pub fn local_url(&self, port: u16) -> String {
        format!("{}://127.0.0.1:{port}{}", self.scheme, self.suffix)
    }
    pub fn for_target(target: Target) -> Self {
        Self {
            target,
            scheme: "http".into(),
            suffix: "/".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalLink {
    File(FileLink),
    Web(WebLink),
}
pub fn parse_terminal(value: &str, hyperlink: bool) -> Option<TerminalLink> {
    WebLink::parse(value, hyperlink)
        .map(TerminalLink::Web)
        .or_else(|| parse(value, hyperlink).map(TerminalLink::File))
}
pub fn terminal_directory(uri: &str) -> Option<String> {
    let p = file_uri(uri)?;
    if p.contains('#') {
        return None;
    }
    let p = percent_encoding::percent_decode_str(p)
        .decode_utf8()
        .ok()?
        .into_owned();
    clean(&p).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_links_preserve_paths_tokens_and_fragments() {
        for raw in [
            "http://localhost:8080/view?token=a%2Bb%2Fz#camera",
            "[Viser](http://0.0.0.0:8080/view?token=a%2Bb%2Fz#camera)",
            "`http://127.0.0.1:8080/view?token=a%2Bb%2Fz#camera`",
        ] {
            let Some(TerminalLink::Web(link)) = parse_terminal(raw, false) else {
                panic!("{raw}");
            };
            assert_eq!(link.target, Target::new("localhost", 8080).unwrap());
            assert_eq!(
                link.local_url(18080),
                "http://127.0.0.1:18080/view?token=a%2Bb%2Fz#camera"
            );
        }
        let link = WebLink::parse("http://localhost:8888?token=abc!", true).unwrap();
        assert_eq!(link.local_url(18081), "http://127.0.0.1:18081/?token=abc!");
        let link = WebLink::parse("http://localhost:8888,", false).unwrap();
        assert_eq!(link.local_url(18081), "http://127.0.0.1:18081/");
    }
    #[test]
    fn web_links_support_ipv6_and_default_ports() {
        for host in ["[::]", "[::1]"] {
            let link = WebLink::parse(&format!("http://{host}:8080/"), true).unwrap();
            assert_eq!(link.target.label(), "[::1]:8080");
            assert_eq!(link.local_url(19000), "http://127.0.0.1:19000/");
        }
        assert_eq!(
            WebLink::parse("HTTPS://LOCALHOST", true)
                .unwrap()
                .target
                .label(),
            "127.0.0.1:443"
        );
        assert_eq!(
            WebLink::parse("http://localhost", true)
                .unwrap()
                .target
                .label(),
            "127.0.0.1:80"
        );
    }
    #[test]
    fn web_links_reject_ambiguous_authorities_and_invalid_ports() {
        for raw in [
            "http://localhost:0",
            "http://localhost:65536",
            "http://localhost:-1",
            "http://localhost:+8080",
            "http://localhost:",
            "http://localhost:80:90",
            "http://user@localhost:8080/",
            "http://localhost:8080@evil.test/",
            "http://localhost.evil.test:8080/",
            "http://127.1:8080/",
            "http://2130706433:8080/",
            "http://%6cocalhost:8080/",
            "http://localhost:8080\\@evil.test/",
            "http://localhost:8080/\n",
            "http://localhost:8080/%0D%0A",
            "http://localhost:8080/a b",
            "http://[::1]evil:8080/",
            "http://[::2]:8080/",
            "http://[::1]:/",
            "https://example.com/image.png",
            "javascript:alert(1)",
            "ssh://localhost:22",
        ] {
            assert!(parse_terminal(raw, true).is_none(), "{raw}");
        }
        assert!(matches!(
            parse_terminal("/tmp/plot.png", false),
            Some(TerminalLink::File(_))
        ));
        assert!(matches!(
            parse_terminal("[source](src/main.rs:12)", false),
            Some(TerminalLink::File(_))
        ));
    }
    #[test]
    fn codex_formats() {
        for (raw, path, line) in [
            ("[plot](</tmp/a b.png>)", "/tmp/a b.png", None),
            ("`src/main.rs:12:3`", "src/main.rs", Some(12)),
            ("file://host/home/a%20b.png#L9", "/home/a b.png", Some(9)),
            ("./x.png,", "./x.png", None),
        ] {
            let l = parse(raw, false).unwrap();
            assert_eq!(l.path, path);
            assert_eq!(l.line, line);
        }
    }
    #[test]
    fn rejects_web_and_control_links() {
        for s in [
            "https://site/x.png",
            "javascript:evil",
            "file:///x%0aevil",
            "file:///x?query",
            "foo",
            "file:///x%FF",
        ] {
            assert!(parse(s, true).is_none(), "{s}");
        }
    }
    #[test]
    fn relative_paths_use_remote_cwd() {
        let l = parse("results/x.png", false).unwrap();
        assert!(l.remote_path(None).is_err());
        assert_eq!(
            l.remote_path(Some("/home/user")).unwrap(),
            "/home/user/results/x.png"
        );
        assert_eq!(
            parse("~/x.png", false).unwrap().remote_path(None).unwrap(),
            "x.png"
        );
        assert_eq!(
            terminal_directory("file://remote/home/a%20b").unwrap(),
            "/home/a b"
        );
    }
    #[test]
    fn preserve_quotes_and_decode_once() {
        assert_eq!(parse("'/tmp/x.png!'", false).unwrap().path, "/tmp/x.png!");
        assert_eq!(
            parse("file:///tmp/%2520.png", true).unwrap().path,
            "/tmp/%20.png"
        );
    }
}
