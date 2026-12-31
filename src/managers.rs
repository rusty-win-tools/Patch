use crate::catalog::{self, Catalog, Manager, Package};
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use std::{
    ffi::OsString,
    io::Read,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Component, Path, PathBuf, Prefix},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW,
};

pub struct Check {
    pub manager: Manager,
    pub at: DateTime<Utc>,
    pub version: String,
    pub result: Result<Catalog, String>,
}

#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    Version,
    List,
    Refresh,
    Upgrade(&'a Package),
}

pub struct Response {
    pub code: u32,
    pub stdout: String,
}

pub trait Runner {
    fn run(&self, manager: Manager, action: Action<'_>) -> Result<Response>;
}

fn args(manager: Manager, action: Action<'_>) -> Result<Vec<String>> {
    let flags: &[&str] = match (manager, action) {
        (_, Action::Version) => &["--version"],
        (Manager::WinGet, Action::List) => &[
            "list",
            "--upgrade-available",
            "--source",
            "winget",
            "--disable-interactivity",
        ],
        (Manager::Chocolatey, Action::List) => &["outdated", "--limit-output", "--no-color"],
        (Manager::Scoop, Action::List) => &["status"],
        (Manager::WinGet, Action::Refresh) => &[
            "source",
            "update",
            "--name",
            "winget",
            "--disable-interactivity",
        ],
        (Manager::Scoop, Action::Refresh) => &["update"],
        (Manager::Chocolatey, Action::Refresh) => {
            bail!("Chocolatey queries enabled feeds during discovery")
        }
        (_, Action::Upgrade(package)) => {
            ensure!(
                package.manager == manager && package.valid() && !package.held,
                "Invalid or protected package"
            );
            return Ok(match manager {
                Manager::WinGet => vec![
                    "upgrade".into(),
                    "--id".into(),
                    package.id.clone(),
                    "--exact".into(),
                    "--version".into(),
                    package.available.clone(),
                    "--source".into(),
                    "winget".into(),
                    "--disable-interactivity".into(),
                ],
                Manager::Chocolatey => vec![
                    "upgrade".into(),
                    package.id.clone(),
                    format!("--version={}", package.available),
                    "--skip-if-not-installed".into(),
                    "--yes".into(),
                    "--no-progress".into(),
                    "--no-color".into(),
                ],
                Manager::Scoop => vec!["update".into(), package.id.clone()],
            });
        }
    };
    Ok(flags.iter().map(|arg| (*arg).into()).collect())
}

fn local(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && !path.components().any(|c| matches!(c, Component::ParentDir))
        && !path.to_string_lossy()[2..].contains(':')
}

fn system_dir() -> Result<PathBuf> {
    let mut dir = [0u16; 32768];
    let n = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    ensure!(
        (1..dir.len()).contains(&n),
        "Cannot find the Windows system directory"
    );
    Ok(PathBuf::from(OsString::from_wide(&dir[..n])))
}

fn binary(manager: Manager) -> Result<PathBuf> {
    let env = |key: &str| std::env::var_os(key).map(PathBuf::from);
    let path = match manager {
        Manager::WinGet => env("LOCALAPPDATA").map(|p| p.join(r"Microsoft\WindowsApps\winget.exe")),
        Manager::Chocolatey => env("ChocolateyInstall")
            .or_else(|| env("ProgramData").map(|p| p.join("chocolatey")))
            .map(|p| p.join(r"bin\choco.exe")),
        Manager::Scoop => env("SCOOP")
            .or_else(|| env("USERPROFILE").map(|p| p.join("scoop")))
            .map(|p| p.join(r"apps\scoop\current\bin\scoop.ps1")),
    }
    .context("Installation folder unavailable")?;
    ensure!(local(&path), "No supported local installation path");
    // App Execution Aliases can be launchable even when a normal file probe fails.
    if manager != Manager::WinGet {
        ensure!(path.is_file(), "Not found: {}", path.display());
    }
    Ok(path)
}

pub struct Native<'a> {
    pub stop: &'a AtomicBool,
}

impl Runner for Native<'_> {
    fn run(&self, manager: Manager, action: Action<'_>) -> Result<Response> {
        let args = args(manager, action)?;
        let system = system_dir()?;
        let path = binary(manager)?;
        let mut command = if manager == Manager::Scoop {
            let mut ps = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
            ps.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
                .arg(&path);
            ps
        } else {
            Command::new(&path)
        };
        let read_only = matches!(action, Action::Version | Action::List);
        ensure!(!self.stop.load(Ordering::Relaxed), "Stopped");
        let mut child = command
            .args(args)
            .current_dir(system)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(if read_only {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .spawn()
            .with_context(|| format!("Cannot start {} at {}", manager.name(), path.display()))?;
        let (tx, rx) = sync_channel(1);
        if let Some(stream) = child.stdout.take() {
            thread::spawn(move || {
                let mut data = vec![];
                let read = stream.take(4 * 1024 * 1024 + 1).read_to_end(&mut data);
                let _ = tx.send(read.map(|_| data));
            });
        }
        // Never interrupt a running installer or a source write. Stop the batch
        // at a safe boundary, even when the user is closing the window.
        let status = if read_only {
            let start = Instant::now();
            loop {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
                if self.stop.load(Ordering::Relaxed) || start.elapsed().as_secs() >= 120 {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("Check stopped or timed out after 120 seconds");
                }
                thread::sleep(Duration::from_millis(100));
            }
        } else {
            child.wait()?
        };
        let stdout = if read_only {
            let data = rx
                .recv_timeout(Duration::from_secs(3))
                .context("Incomplete package manager output")??;
            ensure!(data.len() <= 4 * 1024 * 1024, "Listing exceeds 4 MiB");
            String::from_utf8_lossy(&data).into_owned()
        } else {
            String::new()
        };
        Ok(Response {
            code: status.code().unwrap_or(-1) as u32,
            stdout,
        })
    }
}

pub fn discover(runner: &impl Runner, manager: Manager) -> Result<Catalog> {
    let output = runner.run(manager, Action::List)?;
    if manager == Manager::WinGet && output.code == 0x8a150014 {
        return Ok(Catalog::default());
    }
    ensure!(
        output.code == 0 || (manager == Manager::Chocolatey && output.code == 2),
        "{} listing failed (0x{:08X}). Check sources and manager permissions.",
        manager.name(),
        output.code
    );
    catalog::parse(manager, &output.stdout)
}

pub fn check(runner: &impl Runner, manager: Manager, refresh: bool) -> Check {
    let mut version = String::new();
    let result = (|| -> Result<Catalog> {
        if refresh && manager != Manager::Chocolatey {
            let response = runner.run(manager, Action::Refresh)?;
            ensure!(
                response.code == 0,
                "Source refresh failed (0x{:08X}). Run a separate update check.",
                response.code
            );
        }
        let output = runner.run(manager, Action::Version)?;
        ensure!(
            output.code == 0,
            "Version check failed (0x{:08X})",
            output.code
        );
        version = output
            .stdout
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.ends_with(':'))
            .unwrap_or("Version not reported")
            .chars()
            .take(120)
            .collect();
        discover(runner, manager)
    })()
    .map_err(|e| format!("{e:#}"));
    Check {
        manager,
        at: Utc::now(),
        version,
        result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Listings(RefCell<Vec<Vec<String>>>);

    impl Runner for Listings {
        fn run(&self, manager: Manager, action: Action<'_>) -> Result<Response> {
            self.0.borrow_mut().push(args(manager, action)?);
            if manager != Manager::WinGet {
                bail!("Manager not installed");
            }
            let stdout = match action {
                Action::Version => "v1.12.0",
                Action::List => {
                    "Name       Id             Version Available\n------------------------------------------\nExample    Vendor.App     1.0     2.0"
                }
                Action::Refresh => "",
                Action::Upgrade(_) => panic!("No updates should be applied during checks"),
            };
            Ok(Response {
                code: 0,
                stdout: stdout.into(),
            })
        }
    }

    #[test]
    fn catalog_refresh_is_explicit_and_a_missing_manager_is_not_an_empty_list() {
        let mock = Listings(RefCell::default());
        let result = check(&mock, Manager::WinGet, false);
        assert_eq!(result.version, "v1.12.0");
        assert_eq!(result.result.unwrap().packages[0].id, "Vendor.App");
        assert_eq!(mock.0.borrow().len(), 2);
        assert_eq!(mock.0.borrow()[1][0], "list");
        assert!(check(&mock, Manager::WinGet, true).result.is_ok());
        assert_eq!(mock.0.borrow()[2][..2], ["source", "update"]);
        assert!(check(&mock, Manager::Chocolatey, false).result.is_err());
    }

    fn package(manager: Manager, id: &str) -> Package {
        Package {
            manager,
            name: "Sample".into(),
            id: id.into(),
            installed: "1".into(),
            available: "2.3".into(),
            held: false,
        }
    }

    #[test]
    fn exact_upgrades_do_not_forward_display_names_or_bulk_arguments() {
        let mut p = package(Manager::WinGet, "Vendor.App");
        p.name = "--all & example".into();
        let command = args(p.manager, Action::Upgrade(&p)).unwrap();
        assert_eq!(
            command,
            [
                "upgrade",
                "--id",
                "Vendor.App",
                "--exact",
                "--version",
                "2.3",
                "--source",
                "winget",
                "--disable-interactivity"
            ]
        );
        assert!(args(Manager::Scoop, Action::Upgrade(&p)).is_err());
        for manager in Manager::ALL {
            for id in [
                "*", "all", "ALL", "--force", "foo;bar", r"a\b", "a b", "foo…", "test|a", "foo@1.0",
            ] {
                assert!(args(manager, Action::Upgrade(&package(manager, id))).is_err());
            }
        }
        let choco = package(Manager::Chocolatey, "tool");
        let flags = args(choco.manager, Action::Upgrade(&choco)).unwrap();
        assert!(flags.contains(&"--skip-if-not-installed".into()));
        let scoop = package(Manager::Scoop, "test");
        assert_eq!(
            args(scoop.manager, Action::Upgrade(&scoop)).unwrap(),
            ["update", "test"]
        );
    }
}
