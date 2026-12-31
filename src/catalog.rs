use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Manager {
    WinGet,
    Chocolatey,
    Scoop,
}

impl Manager {
    pub const ALL: [Self; 3] = [Self::WinGet, Self::Chocolatey, Self::Scoop];

    pub fn name(self) -> &'static str {
        match self {
            Self::WinGet => "WinGet",
            Self::Chocolatey => "Chocolatey",
            Self::Scoop => "Scoop",
        }
    }

    pub fn source(self) -> &'static str {
        match self {
            Self::WinGet => "winget community source",
            Self::Chocolatey => "Enabled Chocolatey feeds",
            Self::Scoop => "Local Scoop buckets",
        }
    }

    pub fn setup(self) -> &'static str {
        match self {
            Self::WinGet => {
                "Requires Microsoft App Installer with the current user’s winget.exe alias enabled. Check source agreements in WinGet."
            }
            Self::Chocolatey => {
                "Requires choco.exe in ChocolateyInstall\\bin or the standard ProgramData installation. Configured feeds may require sign-in."
            }
            Self::Scoop => {
                "Requires the Scoop PowerShell entry point under SCOOP or the current profile’s scoop directory. Check script policy and installed buckets."
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub manager: Manager,
    pub id: String,
}

pub type Exclusions = BTreeSet<Key>;

fn token(input: &str) -> bool {
    input.len() <= 150
        && input.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !input.contains("..")
        && !input.ends_with('.')
        && input
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
}

pub fn valid_id(manager: Manager, id: &str) -> bool {
    token(id)
        && !id.eq_ignore_ascii_case("all")
        && match manager {
            Manager::WinGet => id.contains('.'),
            Manager::Chocolatey => !id.contains('+'),
            Manager::Scoop => !id.eq_ignore_ascii_case("scoop"),
        }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub manager: Manager,
    pub name: String,
    pub id: String,
    pub installed: String,
    pub available: String,
    pub held: bool,
}

impl Package {
    pub fn key(&self) -> Key {
        Key {
            manager: self.manager,
            id: self.id.to_ascii_lowercase(),
        }
    }

    pub fn valid(&self) -> bool {
        valid_id(self.manager, &self.id)
            && token(&self.available)
            && !self.available.eq_ignore_ascii_case("unknown")
            && !self.available.eq_ignore_ascii_case("latest")
            && self.installed != self.available
            && !self.installed.is_empty()
            && self.installed.len() <= 160
            && !self.installed.contains(['…', '\u{fffd}'])
            && !self.installed.contains("...")
            && !self.name.trim().is_empty()
            && self.name.len() <= 512
            && !self
                .name
                .chars()
                .chain(self.installed.chars())
                .any(char::is_control)
    }

    pub fn eligible(&self, excluded: &Exclusions) -> bool {
        self.valid() && !self.held && !excluded.contains(&self.key())
    }

    pub fn matches(&self, text: &mut pulse_ui::TextFilter) -> bool {
        [
            &self.name,
            &self.id,
            &self.installed,
            &self.available,
            self.manager.name(),
            self.manager.source(),
        ]
        .iter()
        .any(|s| text.matches(s))
    }

    pub fn transition(&self) -> String {
        format!("{} → {}", self.installed, self.available)
    }
}

#[derive(Default, Debug)]
pub struct Catalog {
    pub packages: Vec<Package>,
    pub skipped: usize,
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        } else if c == '\r' || c == '\n' {
            out.push('\n');
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

// WinGet right-pads display cells, not UTF-8 bytes. Reject shifted or elided IDs
// instead of guessing the boundary between a display name and an argument.
fn columns<'a>(line: &'a str, starts: &[usize]) -> Option<Vec<&'a str>> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut width = 0;
    for (i, ch) in line.char_indices() {
        if let Some(&boundary) = starts.get(result.len() + 1) {
            if width > boundary {
                return None;
            }
            if width == boundary {
                let part = &line[start..i];
                if !part.ends_with(' ') {
                    return None;
                }
                result.push(part.trim());
                start = i;
            }
        }
        width += ch.width().unwrap_or_default();
    }
    result.push(line[start..].trim());
    (result.len() == starts.len()).then_some(result)
}

fn winget(lines: &[&str], out: &mut Catalog) -> Result<()> {
    let mut table = false;
    let mut starts = Vec::new();
    for (i, line) in lines.iter().copied().enumerate() {
        if line.len() >= 12 && line.bytes().all(|b| b == b'-') && i > 0 {
            let header = lines[i - 1];
            starts = header
                .match_indices(|c: char| !c.is_whitespace())
                .filter(|(pos, _)| *pos == 0 || header[..*pos].ends_with(' '))
                .map(|(pos, _)| header[..pos].width())
                .collect();
            ensure!(
                matches!(starts.len(), 4 | 5),
                "Unsupported WinGet column layout. Try updating App Installer."
            );
            table = true;
            continue;
        }
        if !table || line.split_whitespace().count() < 4 {
            continue;
        }
        if let Some(fields) = columns(line, &starts)
            && fields
                .get(4)
                .is_none_or(|s| s.eq_ignore_ascii_case("winget"))
        {
            out.packages.push(Package {
                manager: Manager::WinGet,
                name: fields[0].to_owned(),
                id: fields[1].to_owned(),
                installed: fields[2].to_owned(),
                available: fields[3].to_owned(),
                held: false,
            });
        } else {
            out.skipped += 1;
        }
    }
    ensure!(
        table
            || lines.iter().any(|s| s.starts_with("No installed package")
                || s.starts_with("No available upgrade")
                || s.starts_with("No applicable upgrade")),
        "WinGet did not return a recognizable update table. Check App Installer, agreements and source access."
    );
    Ok(())
}

fn chocolatey(lines: &[&str], out: &mut Catalog) -> Result<()> {
    let mut understood = lines.is_empty();
    for line in lines {
        let parts: Vec<_> = line.split('|').map(str::trim).collect();
        if let [id, installed, available, pinned] = parts.as_slice()
            && let Ok(held) = pinned.to_ascii_lowercase().parse::<bool>()
        {
            understood = true;
            out.packages.push(Package {
                manager: Manager::Chocolatey,
                name: (*id).into(),
                id: (*id).into(),
                installed: (*installed).into(),
                available: (*available).into(),
                held,
            });
        } else if line.contains("0 package(s) are outdated") {
            understood = true;
        } else {
            out.skipped += 1;
        }
    }
    ensure!(
        understood,
        "Chocolatey did not return its expected limited-output format. Check its feeds and version."
    );
    Ok(())
}

fn scoop(lines: &[&str], out: &mut Catalog) -> Result<()> {
    let mut table = false;
    for line in lines {
        let heading = line.to_ascii_lowercase();
        if heading.starts_with("name ")
            && heading.contains("installed")
            && heading.contains("latest")
        {
            table = true;
            continue;
        }
        if !table || line.starts_with("---") {
            continue;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        if let [id, installed, available, extra @ ..] = words.as_slice() {
            out.packages.push(Package {
                manager: Manager::Scoop,
                name: (*id).into(),
                id: (*id).into(),
                installed: (*installed).into(),
                available: (*available).into(),
                // Status annotations include held/global apps and missing dependencies.
                held: !extra.is_empty(),
            });
        } else {
            out.skipped += 1;
        }
    }
    ensure!(
        table
            || lines
                .iter()
                .any(|s| s.contains("Everything is ok") || s.contains("All apps are up to date")),
        "No recognizable Scoop status table. Check script policy, Scoop version and bucket access."
    );
    Ok(())
}

pub fn parse(manager: Manager, text: &str) -> Result<Catalog> {
    let clean = clean(text);
    let lines: Vec<_> = clean
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    ensure!(
        lines.len() <= 25_000 && lines.iter().all(|s| s.len() <= 8192),
        "Unexpected package listing size"
    );
    let mut out = Catalog::default();
    match manager {
        Manager::WinGet => winget(&lines, &mut out)?,
        Manager::Chocolatey => chocolatey(&lines, &mut out)?,
        Manager::Scoop => scoop(&lines, &mut out)?,
    }
    let mut counts = BTreeMap::new();
    for p in &out.packages {
        *counts.entry(p.key()).or_insert(0) += 1;
    }
    let previous = out.packages.len();
    out.packages.retain(|p| p.valid() && counts[&p.key()] == 1);
    out.skipped += previous - out.packages.len();
    ensure!(
        out.packages.len() <= 5000,
        "Manager returned too many updates"
    );
    out.packages.sort_by_cached_key(|p| p.name.to_lowercase());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winget_uses_display_width_and_never_guesses_elided_names_as_ids() {
        let fixture = "\r-\r\u{1b}[32mName          Id                 Version    Available  Source\u{1b}[0m\r\n----------------------------------------------------------------\r\n\
            A 名称        Editor.Product     1.2.1      1.2.3      winget\n\
            Tool          Vendor.Trunc…      1.0        2.1        winget\n\
            Sample        Vendor.Product     3.7        4.0        other\n\
            Example       Vendor.Third       1.0        2.0…       winget\n\
            4 upgrades available.";
        let result = parse(Manager::WinGet, fixture).unwrap();
        assert_eq!(result.skipped, 3);
        assert_eq!(result.packages.len(), 1);
        assert_eq!(result.packages[0].id, "Editor.Product");
        assert_eq!(result.packages[0].transition(), "1.2.1 → 1.2.3");
        assert!(parse(Manager::WinGet, "Please accept agreements").is_err());
    }

    #[test]
    fn chocolatey_reserved_colliding_and_pinned_ids_do_not_enter_a_plan() {
        let catalog = parse(
            Manager::Chocolatey,
            "pkg|1|2|false\nPKG|1|3|False\nall|1|2|false\nsafe|1|2|True\nbad|1|--command|false",
        )
        .unwrap();
        assert_eq!(catalog.skipped, 4);
        assert_eq!(catalog.packages[0].id, "safe");
        assert!(!catalog.packages[0].eligible(&Exclusions::new()));
        assert!(parse(Manager::Chocolatey, "Unexpected warning").is_err());
    }

    #[test]
    fn scoop_requires_a_real_table_and_blocks_annotated_rows_and_globs() {
        let text = "Scoop is up to date.\nName    Installed Version Latest Version Missing Dependencies Info\n----   ------- ------- ----\nhello   0.1    0.2\nheldpkg   1.0  2.0   Held\n* 1.0 2.0";
        let list = parse(Manager::Scoop, text).unwrap();
        assert_eq!(list.skipped, 1);
        let eligible: Vec<_> = list
            .packages
            .iter()
            .filter(|p| p.eligible(&Exclusions::new()))
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(eligible, ["hello"]);
        assert!(
            parse(Manager::Scoop, "Everything is ok!")
                .unwrap()
                .packages
                .is_empty()
        );
        assert!(parse(Manager::Scoop, "Policy error").is_err());
    }
}
