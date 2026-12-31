use crate::{
    catalog::{Exclusions, Key, Manager, Package, valid_id},
    managers::{Action, Runner, discover},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const LOG: &str = "updates.json";
const EXCLUSIONS: &str = "exclusions.json";
const RETAIN: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Status {
    Running,
    Completed,
    Restart,
    Changed,
    FailedCheck,
    Failed,
    Stopped,
    Interrupted,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Restart => "Restart needed",
            Self::Changed => "Plan changed",
            Self::FailedCheck => "Check failed",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Interrupted => "Unconfirmed",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::Running => "Checking the exact target and waiting for its manager.",
            Self::Completed => {
                "Manager reported success. Check for updates again to verify the installed version."
            }
            Self::Restart => {
                "Chocolatey reported a successful installation with restart required. Save work and restart when ready."
            }
            Self::Changed => {
                "Not run: package disappeared, was held or the proposed versions changed. Check again and review a new plan."
            }
            Self::FailedCheck => {
                "Not run: the manager could not confirm the package. Check sources, agreements and manager availability."
            }
            Self::Failed => {
                "Manager failed or could not start. Check permissions, agreements, network access and the manager’s own log before retrying."
            }
            Self::Stopped => "Not started. The batch was stopped.",
            Self::Interrupted => {
                "No final result was saved. Check installed versions before retrying."
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub package: Package,
    pub started: DateTime<Utc>,
    pub finished: Option<DateTime<Utc>>,
    pub status: Status,
    pub exit: Option<u32>,
}

#[derive(Clone, Default)]
pub struct State {
    pub exclusions: Exclusions,
    pub history: Vec<Entry>,
}

fn read<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let mut bytes = Vec::new();
    match File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        file => file?.take(2_097_153).read_to_end(&mut bytes)?,
    };
    ensure!(bytes.len() <= 2_097_152, "Local file is too large");
    Ok(serde_json::from_slice(&bytes)?)
}

impl State {
    pub fn load(dir: &Path) -> Result<Self> {
        let exclusions: Exclusions =
            read(&dir.join(EXCLUSIONS)).context("Cannot read exclusions.json")?;
        let mut history: Vec<Entry> = read(&dir.join(LOG)).context("Cannot read updates.json")?;
        ensure!(
            exclusions.len() <= 5000
                && exclusions
                    .iter()
                    .all(|k| valid_id(k.manager, &k.id) && k.id == k.id.to_ascii_lowercase()),
            "Invalid saved exclusions"
        );
        ensure!(
            history.len() <= RETAIN && history.iter().all(|e| e.package.valid()),
            "Invalid update log"
        );
        for entry in &mut history {
            if entry.status == Status::Running {
                entry.status = Status::Interrupted;
            }
        }
        Ok(Self {
            exclusions,
            history,
        })
    }

    pub fn toggle(&mut self, dir: &Path, key: Key) -> Result<()> {
        let mut next = self.exclusions.clone();
        if !next.remove(&key) {
            ensure!(next.len() < 5000, "Exclusion limit reached (5,000)");
            next.insert(key);
        }
        pulse_ui::save(&dir.join(EXCLUSIONS), serde_json::to_vec(&next)?)?;
        self.exclusions = next;
        Ok(())
    }

    pub fn record(&mut self, entry: Entry) {
        if let Some(previous) = self.history.first_mut()
            && previous.status == Status::Running
            && previous.started == entry.started
            && previous.package == entry.package
        {
            *previous = entry;
        } else {
            self.history.insert(0, entry);
            self.history.truncate(RETAIN);
        }
    }
}

pub fn persist(dir: &Path, log: &[Entry]) -> Result<()> {
    pulse_ui::save(&dir.join(LOG), serde_json::to_vec(log)?)
        .context("Unable to save update log; remaining tasks stopped. Recheck installed versions")
}

pub fn export(log: &[Entry], stop: &AtomicBool) -> Result<String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Patch activity", &["json"])
        .set_file_name("Patch-updates.json")
        .save_file()
    else {
        return Ok("Export cancelled".into());
    };
    ensure!(!stop.load(Ordering::Relaxed), "Cancelled");
    ensure!(
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json")),
        "Choose a .json filename"
    );
    let mut file = File::create_new(&path).context("Choose a new file in a writable folder")?;
    file.write_all(&serde_json::to_vec_pretty(log)?)?;
    file.sync_all()?;
    Ok(format!("Saved {}", path.display()))
}

pub fn validate(plan: &[Package], excluded: &Exclusions) -> Result<()> {
    ensure!(
        !plan.is_empty() && plan.len() <= 500,
        "Review between 1 and 500 updates at a time"
    );
    let mut unique = BTreeSet::new();
    for package in plan {
        ensure!(
            package.eligible(excluded) && unique.insert(package.key()),
            "A selected package is excluded, held, invalid or duplicated. Check for updates again."
        );
    }
    Ok(())
}

fn perform(runner: &impl Runner, p: &Package, stop: &AtomicBool) -> (Status, Option<u32>) {
    let response = discover(runner, p.manager);
    if stop.load(Ordering::Relaxed) {
        return (Status::Stopped, None);
    }
    let Ok(current) = response else {
        return (Status::FailedCheck, None);
    };
    if !current.packages.contains(p) {
        return (Status::Changed, None);
    }
    match runner.run(p.manager, Action::Upgrade(p)) {
        Ok(result) => {
            let status = match (p.manager, result.code) {
                (_, 0) => Status::Completed,
                (Manager::Chocolatey, 1641 | 3010) => Status::Restart,
                _ => Status::Failed,
            };
            (status, Some(result.code))
        }
        Err(_) => (Status::Failed, None),
    }
}

pub fn execute(
    runner: &impl Runner,
    plan: &[Package],
    state: &mut State,
    stop: &AtomicBool,
    mut save: impl FnMut(&[Entry]) -> Result<()>,
) -> Result<()> {
    validate(plan, &state.exclusions)?;
    for p in plan {
        let mut entry = Entry {
            package: p.clone(),
            started: Utc::now(),
            finished: None,
            status: Status::Running,
            exit: None,
        };
        if stop.load(Ordering::Relaxed) {
            entry.status = Status::Stopped;
        } else {
            state.record(entry.clone());
            save(&state.history)?;
            (entry.status, entry.exit) = perform(runner, p, stop);
        }
        entry.finished = Some(Utc::now());
        state.record(entry);
        save(&state.history)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::parse, managers::Response};
    use std::cell::RefCell;

    struct Mock {
        feed: &'static str,
        executed: RefCell<Vec<String>>,
    }
    impl Runner for Mock {
        fn run(&self, manager: Manager, action: Action<'_>) -> Result<Response> {
            assert_eq!(manager, Manager::Chocolatey);
            match action {
                Action::List => Ok(Response {
                    code: 0,
                    stdout: self.feed.into(),
                }),
                Action::Upgrade(p) => {
                    self.executed.borrow_mut().push(p.id.clone());
                    Ok(Response {
                        code: if p.id == "one" { 3010 } else { 1 },
                        stdout: String::new(),
                    })
                }
                _ => panic!("Unexpected operation"),
            }
        }
    }

    fn plan() -> Vec<Package> {
        parse(Manager::Chocolatey, "one|1|2|False\ntwo|1|2|False")
            .unwrap()
            .packages
    }

    #[test]
    fn exclusions_are_exact_and_validation_or_log_failure_blocks_all_commands() {
        let packages = plan();
        let mock = Mock {
            feed: "one|1|2|false",
            executed: RefCell::default(),
        };
        let mut state = State::default();
        state.exclusions.insert(packages[1].key());
        let stop = AtomicBool::new(false);
        assert!(execute(&mock, &packages, &mut state, &stop, |_| Ok(())).is_err());
        assert!(state.history.is_empty());
        assert!(
            execute(&mock, &packages[..1], &mut state, &stop, |_| anyhow::bail!(
                "disk full"
            ))
            .is_err()
        );
        assert!(mock.executed.borrow().is_empty());
        let mut other = packages[1].clone();
        other.manager = Manager::Scoop;
        assert!(other.eligible(&state.exclusions));
    }

    #[test]
    fn a_new_version_invalidates_review_and_status_is_written_before_and_after() {
        let mock = Mock {
            feed: "one|1|2|false\ntwo|1|3|false",
            executed: RefCell::default(),
        };
        let mut state = State::default();
        let mut writes = vec![];
        execute(&mock, &plan(), &mut state, &AtomicBool::new(false), |log| {
            let saved: Vec<Entry> = serde_json::from_slice(&serde_json::to_vec(log)?)?;
            writes.push(saved[0].status);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            writes,
            [
                Status::Running,
                Status::Restart,
                Status::Running,
                Status::Changed
            ]
        );
        assert_eq!(*mock.executed.borrow(), ["one"]);
        assert_eq!(state.history.len(), 2);
    }

    #[test]
    fn stop_between_tasks_does_not_start_next_manager_command() {
        let mock = Mock {
            feed: "one|1|2|false\ntwo|1|2|false",
            executed: RefCell::default(),
        };
        let stop = AtomicBool::new(false);
        let mut state = State::default();
        execute(&mock, &plan(), &mut state, &stop, |log| {
            if log[0].finished.is_some() {
                stop.store(true, Ordering::Relaxed);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(*mock.executed.borrow(), ["one"]);
        assert_eq!(state.history[0].status, Status::Stopped);
    }
}
