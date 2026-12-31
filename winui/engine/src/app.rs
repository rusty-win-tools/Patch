use anyhow::{Context, Result, bail, ensure};
use rusty_patch_engine::{
    TextFilter,
    catalog::{Key, Manager, Package},
    managers::{self, Check, Native},
    plan::{self, Entry, State, Status},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::Write,
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW},
    System::WindowsProgramming::DRIVE_REMOTE,
};

const PAGE: usize = 30;
type Checks = BTreeMap<Manager, Check>;

enum Progress {
    Checking(Manager),
    Checked(Check),
    Record(Entry),
}

struct Worker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Result<()>>,
    progress: Receiver<Progress>,
    total: usize,
    completed: usize,
    label: String,
}

impl Worker {
    fn start(
        total: usize,
        work: impl FnOnce(&AtomicBool, Sender<Progress>) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let (send, progress) = channel();
        let handle = thread::Builder::new()
            .name("Patch".into())
            .spawn(move || work(&signal, send))?;
        Ok(Self {
            stop,
            handle,
            progress,
            total,
            completed: 0,
            label: "Preparing…".into(),
        })
    }

    fn check(managers: Vec<Manager>, refresh: bool) -> Result<Self> {
        Self::start(managers.len(), move |stop, send| {
            let runner = Native { stop };
            for manager in managers {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                send.send(Progress::Checking(manager))?;
                send.send(Progress::Checked(managers::check(
                    &runner, manager, refresh,
                )))?;
            }
            Ok(())
        })
    }

    fn apply(dir: PathBuf, items: Vec<Package>, mut state: State) -> Result<Self> {
        Self::start(items.len(), move |stop, send| {
            plan::execute(&Native { stop }, &items, &mut state, stop, |history| {
                plan::persist(&dir, history)?;
                send.send(Progress::Record(history[0].clone()))?;
                Ok(())
            })
        })
    }
}

#[derive(Default)]
pub struct Engine {
    session: Option<File>,
    blocked: Option<String>,
    checks: Checks,
    selected: BTreeSet<Key>,
    serial: u64,
    review: Option<(u64, Vec<Package>)>,
    worker: Option<Worker>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop.store(true, Ordering::Relaxed);
            // Do not abandon a running installer or a source write on pipe closure.
            let _ = worker.handle.join();
        }
    }
}

fn page(total: usize, request: &Value) -> usize {
    (request["page"].as_u64().unwrap_or_default() as usize).min(total.saturating_sub(1) / PAGE)
}

fn key(request: &Value) -> Result<Key> {
    let mut key: Key = serde_json::from_value(request["key"].clone())?;
    key.id.make_ascii_lowercase();
    Ok(key)
}

fn manager_status(manager: Manager, check: Option<&Check>) -> Value {
    let updates = check.and_then(|c| c.result.as_ref().ok());
    json!({
        "name":manager.name(), "source":manager.source(), "setup":manager.setup(),
        "version":check.map(|c| &c.version), "at":check.map(|c| c.at),
        "error":check.and_then(|c| c.result.as_ref().err()),
        "count":updates.map(|c| c.packages.len()), "skipped":updates.map(|c| c.skipped)
    })
}

fn activity(entry: &Entry) -> Value {
    json!({
        "package":entry.package,"started":entry.started,"finished":entry.finished,"exit":entry.exit,
        "status":entry.status,"label":entry.status.label(),"detail":entry.status.detail(),
        "source":entry.package.manager.source()
    })
}

fn export_directory(dir: &Path) -> Result<()> {
    ensure!(
        crate::store::local(dir) && !dir.components().any(|c| c == Component::ParentDir),
        "Choose a local directory"
    );
    let root = [u16::from(dir.as_os_str().as_encoded_bytes()[0]), 58, 92, 0];
    ensure!(
        unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_REMOTE,
        "Choose a local directory"
    );
    for part in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = part.symlink_metadata()?;
        ensure!(
            metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Choose a directory without links or junctions"
        );
    }
    Ok(())
}

fn report_path(dir: &Path, name: &str) -> Result<PathBuf> {
    export_directory(dir)?;
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "AUX" | "NUL" | "PRN")
        || ["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.chars().count() == 1 && suffix.starts_with(char::is_numeric)
            })
        });
    ensure!(
        !base.is_empty()
            && !reserved
            && name.trim() == name
            && name.encode_utf16().count() <= 180
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "-_ ().".contains(c))
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
        "Choose a .json file name using letters, numbers, spaces, periods, hyphens, underscores or parentheses"
    );
    Ok(dir.join(name))
}

impl Engine {
    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        match request["op"].as_str() {
            Some("poll") => return self.poll(),
            Some("stop") => {
                if let Some(worker) = &self.worker {
                    worker.stop.store(true, Ordering::Relaxed);
                }
                return Ok(json!(true));
            }
            _ => {}
        }
        let dir = crate::data_dir()?;
        if self.session.is_none() {
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join("session.lock"))?;
            lock.try_lock()
                .context("Another Patch preview is managing this profile")?;
            self.session = Some(lock);
        }
        self.run(&dir, request)
    }

    fn reset(&mut self) {
        self.checks.clear();
        self.selected.clear();
        self.review = None;
    }

    fn packages(&self) -> impl Iterator<Item = &Package> {
        self.checks
            .values()
            .filter_map(|c| c.result.as_ref().ok())
            .flat_map(|c| &c.packages)
    }

    fn filtered(&self, state: &State, r: &Value) -> Vec<&Package> {
        let mut text = TextFilter::new(r["query"].as_str().unwrap_or_default());
        self.packages()
            .filter(|p| {
                let include = match r["scope"].as_str() {
                    Some("All") => true,
                    Some("In plan") => self.selected.contains(&p.key()),
                    Some("Excluded") => state.exclusions.contains(&p.key()),
                    Some("Held") => p.held,
                    _ => p.eligible(&state.exclusions),
                };
                include
                    && r["manager"].as_str().is_none_or(|m| m == p.manager.name())
                    && p.matches(&mut text)
            })
            .collect()
    }

    fn status(&self, state: &State) -> Value {
        let managers: Vec<_> = Manager::ALL
            .iter()
            .map(|&manager| manager_status(manager, self.checks.get(&manager)))
            .collect();
        let eligible = self
            .packages()
            .filter(|p| p.eligible(&state.exclusions))
            .count();
        let excluded = self
            .packages()
            .filter(|p| state.exclusions.contains(&p.key()))
            .count();
        let held = self.packages().filter(|p| p.held).count();
        json!({"managers":managers, "blocked":self.blocked,
            "selected":self.selected.len(), "excluded":state.exclusions.len(),
            "eligible":eligible,"excludedUpdates":excluded,"held":held,
            "records":state.history.len(), "checked":!self.checks.is_empty()})
    }

    fn poll(&mut self) -> Result<Value> {
        let worker = self.worker.as_mut().context("No update job is active")?;
        // Capture completion before draining so final records cannot arrive between these checks.
        let finished = worker.handle.is_finished();
        let mut entries = Vec::new();
        let mut managers = Vec::new();
        for message in worker.progress.try_iter() {
            match message {
                Progress::Checking(manager) => {
                    worker.label = format!("Checking {}", manager.name())
                }
                Progress::Checked(check) => {
                    worker.completed += 1;
                    managers.push(manager_status(check.manager, Some(&check)));
                    self.checks.insert(check.manager, check);
                }
                Progress::Record(entry) => {
                    if entry.status != Status::Running {
                        worker.completed += 1;
                    }
                    worker.label = format!(
                        "{}  ·  {}  ·  {}",
                        entry.package.manager.name(),
                        entry.package.id,
                        entry.status.label()
                    );
                    entries.push(activity(&entry));
                }
            }
        }
        let mut response = json!({"done":finished,"label":worker.label,"completed":worker.completed,
            "total":worker.total,"stopped":worker.stop.load(Ordering::Relaxed),
            "entries":entries,"managers":managers,"error":null});
        if finished {
            let worker = self.worker.take().context("Job finished")?;
            let outcome = worker.handle.join().unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "Worker stopped. Recheck manager status before retrying."
                ))
            });
            if let Err(error) = outcome {
                response["error"] = format!("{error:#}").into();
            }
        }
        Ok(response)
    }

    fn run(&mut self, dir: &Path, r: &Value) -> Result<Value> {
        let op = r["op"].as_str().unwrap_or_default();
        ensure!(
            self.worker.is_none(),
            "Wait for the current manager operation"
        );
        let mut state = match State::load(dir) {
            Ok(saved) => {
                self.blocked = None;
                saved
            }
            Err(error) => {
                self.review = None;
                let message = format!(
                    "Cannot read the preview profile: {error:#}. Checks are available, but exclusions, history and update actions are disabled. Repair exclusions.json or updates.json in {} and reload.",
                    dir.display()
                );
                self.blocked = Some(message.clone());
                ensure!(
                    matches!(op, "status" | "reset" | "updates" | "check" | "clear"),
                    "{message}"
                );
                State::default()
            }
        };
        match op {
            "status" => Ok(self.status(&state)),
            "reset" => {
                self.reset();
                Ok(self.status(&state))
            }
            "check" => {
                let managers: Vec<Manager> = serde_json::from_value(r["managers"].clone())?;
                ensure!(
                    !managers.is_empty()
                        && managers.len() <= 3
                        && managers.iter().collect::<BTreeSet<_>>().len() == managers.len(),
                    "Choose one or more different managers"
                );
                let refresh = r["refresh"] == true;
                ensure!(
                    r["approved"] == true && (!refresh || r["authorizeSources"] == true),
                    "Review and authorize the selected manager actions first"
                );
                self.worker = Some(Worker::check(managers, refresh)?);
                self.reset();
                Ok(json!(true))
            }
            "updates" => {
                let matches = self.filtered(&state, r);
                let index = page(matches.len(), r);
                let visible = matches
                    .iter()
                    .filter(|p| self.selected.contains(&p.key()))
                    .count();
                let addable = matches
                    .iter()
                    .filter(|p| {
                        self.blocked.is_none()
                            && p.eligible(&state.exclusions)
                            && !self.selected.contains(&p.key())
                    })
                    .count();
                let rows: Vec<_> = matches.iter().skip(index * PAGE).take(PAGE).map(|p| json!({
                    "package":p, "key":p.key(), "selected":self.selected.contains(&p.key()),
                    "excluded":state.exclusions.contains(&p.key()), "eligible":self.blocked.is_none() && p.eligible(&state.exclusions)
                })).collect();
                Ok(
                    json!({"rows":rows,"selected":self.selected.len(),"page":index,"pages":matches.len().div_ceil(PAGE),"count":matches.len(),
                        "hidden":self.selected.len().saturating_sub(visible),"addable":addable,"blocked":self.blocked}),
                )
            }
            "select" => {
                let key = key(r)?;
                if r["include"] == true {
                    ensure!(
                        self.selected.len() < 500,
                        "Review at most 500 updates at once"
                    );
                    ensure!(
                        self.packages()
                            .any(|p| p.key() == key && p.eligible(&state.exclusions)),
                        "This package cannot be selected"
                    );
                    self.selected.insert(key);
                } else {
                    self.selected.remove(&key);
                }
                self.review = None;
                Ok(self.status(&state))
            }
            "addMatches" | "removeMatches" => {
                let keys: Vec<_> = self
                    .filtered(&state, r)
                    .into_iter()
                    .filter(|p| op == "removeMatches" || p.eligible(&state.exclusions))
                    .map(Package::key)
                    .collect();
                for key in keys {
                    if op == "removeMatches" {
                        self.selected.remove(&key);
                    } else if self.selected.len() >= 500 {
                        break;
                    } else {
                        self.selected.insert(key);
                    }
                }
                self.review = None;
                Ok(self.status(&state))
            }
            "clear" => {
                self.selected.clear();
                self.review = None;
                Ok(self.status(&state))
            }
            "exclude" | "restore" => {
                let key = key(r)?;
                if op == "exclude" {
                    ensure!(
                        !state.exclusions.contains(&key) && self.packages().any(|p| p.key() == key),
                        "Choose an update to exclude"
                    );
                } else {
                    ensure!(
                        state.exclusions.contains(&key),
                        "This exclusion no longer exists"
                    );
                }
                state.toggle(dir, key.clone())?;
                self.selected.remove(&key);
                self.review = None;
                Ok(self.status(&state))
            }
            "review" => {
                self.review = None;
                let keys = if r["key"].is_null() {
                    self.selected.clone()
                } else {
                    BTreeSet::from([key(r)?])
                };
                let items: Vec<_> = self
                    .packages()
                    .filter(|p| keys.contains(&p.key()))
                    .cloned()
                    .collect();
                ensure!(
                    items.len() == keys.len(),
                    "Refresh before reviewing changed packages"
                );
                plan::validate(&items, &state.exclusions)?;
                self.serial += 1;
                let data = json!({"ticket":self.serial,"items":items});
                self.review = Some((self.serial, items));
                Ok(data)
            }
            "apply" => {
                ensure!(
                    r["approved"] == true,
                    "Review and authorize the manager actions"
                );
                let (ticket, items) = self
                    .review
                    .take()
                    .context("Review the selected versions first")?;
                ensure!(
                    r["ticket"].as_u64() == Some(ticket),
                    "This review has expired"
                );
                plan::validate(&items, &state.exclusions)?;
                self.worker = Some(Worker::apply(dir.to_owned(), items, state)?);
                self.reset();
                Ok(json!(true))
            }
            "exclusions" => Ok(json!(state.exclusions)),
            "history" => {
                let entries: Vec<_> = state.history.iter().map(activity).collect();
                Ok(json!(entries))
            }
            "export" => {
                ensure!(
                    r["approved"] == true && !state.history.is_empty(),
                    "Review the activity export first"
                );
                let folder = Path::new(r["path"].as_str().context("Choose a destination folder")?);
                let path = report_path(folder, r["name"].as_str().context("Name the JSON file")?)?;
                let destination = folder.canonicalize()?;
                for profile in [dir.to_owned(), dir.with_file_name("Patch")] {
                    if let Ok(profile) = profile.canonicalize() {
                        ensure!(
                            !destination
                                .to_string_lossy()
                                .eq_ignore_ascii_case(&profile.to_string_lossy()),
                            "Choose a destination outside the Patch data folders"
                        );
                    }
                }
                let mut out =
                    File::create_new(&path).context("Cannot create a new history file")?;
                out.write_all(&serde_json::to_vec_pretty(&state.history)?)?;
                out.sync_all()?;
                Ok(json!(path))
            }
            _ => bail!("Unknown Patch command"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_patch_engine::catalog;

    fn fixture() -> Result<Engine> {
        let mut engine = Engine::default();
        let manager = Manager::Chocolatey;
        engine.checks.insert(
            manager,
            Check {
                manager,
                at: chrono::Utc::now(),
                version: "1".into(),
                result: Ok(catalog::parse(
                    manager,
                    "one|1|2|false\ntwo|1|3|false\nheld|1|2|true",
                )?),
            },
        );
        Ok(engine)
    }

    #[test]
    fn exclusions_invalidate_review_and_held_rows_never_join_batches() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let dir = tmp.path();
        let mut e = fixture()?;
        let status = e.run(dir, &json!({"op":"addMatches","scope":"All"}))?;
        assert_eq!(status["selected"], 2);
        let review = e.run(dir, &json!({"op":"review"}))?;
        let key = json!({"manager":"Chocolatey","id":"ONE"});
        e.run(dir, &json!({"op":"exclude","key":key}))?;
        assert!(
            e.run(
                dir,
                &json!({"op":"apply","ticket":review["ticket"],"approved":true})
            )
            .is_err()
        );
        assert!(e.worker.is_none());
        assert_eq!(
            e.run(dir, &json!({"op":"review"}))?["items"][0]["id"],
            "two"
        );
        assert!(
            e.run(dir, &json!({"op":"select","key":key,"include":true}))
                .is_err()
        );
        assert_eq!(
            e.run(dir, &json!({"op":"restore","key":key}))?["excluded"],
            0
        );
        Ok(())
    }

    #[test]
    fn exact_review_ignores_client_versions_and_requires_authorization() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let dir = tmp.path();
        let mut e = fixture()?;
        let single =
            json!({"op":"review","key":{"manager":"Chocolatey","id":"one"},"available":"999"});
        let plan = e.run(dir, &single)?;
        assert_eq!(plan["items"][0]["available"], "2");
        assert!(
            e.run(dir, &json!({"op":"apply","ticket":plan["ticket"]}))
                .is_err()
        );
        assert!(
            e.run(
                dir,
                &json!({"op":"check","managers":["WinGet"],"refresh":true,"approved":true})
            )
            .is_err()
        );
        assert!(e.worker.is_none());
        Ok(())
    }

    #[test]
    fn matching_operations_count_hidden_targets_and_revoke_old_approval() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = fixture()?;
        let dir = tmp.path();
        engine.run(dir, &json!({"op":"addMatches"}))?;
        let reviewed = engine.run(dir, &json!({"op":"review"}))?;
        let matches = engine.run(dir, &json!({"op":"updates","query":"two"}))?;
        assert_eq!(matches["hidden"], 1);
        assert_eq!(matches["addable"], 0);
        let next = engine.run(dir, &json!({"op":"removeMatches","query":"two"}))?;
        assert_eq!(next["selected"], 1);
        assert_eq!(next["held"], 1);
        assert!(
            engine
                .run(
                    dir,
                    &json!({"op":"apply","ticket":reviewed["ticket"],"approved":true})
                )
                .is_err()
        );
        assert_eq!(
            engine.run(dir, &json!({"op":"review"}))?["items"][0]["id"],
            "one"
        );
        Ok(())
    }

    #[test]
    fn damaged_profile_keeps_listings_available_but_invalidates_approval() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let dir = tmp.path();
        let mut engine = fixture()?;
        engine.run(dir, &json!({"op":"addMatches"}))?;
        engine.run(dir, &json!({"op":"review"}))?;
        let profile = dir.join("exclusions.json");
        std::fs::write(&profile, "{")?;
        let status = engine.run(dir, &json!({"op":"status"}))?;
        assert!(
            status["blocked"]
                .as_str()
                .unwrap()
                .contains("exclusions.json")
        );
        assert!(engine.review.is_none());
        let listings = engine.run(dir, &json!({"op":"updates","scope":"All"}))?;
        assert_eq!(listings["count"], 3);
        assert_eq!(listings["rows"][0]["eligible"], false);
        assert!(engine.run(dir, &json!({"op":"review"})).is_err());
        assert!(
            engine
                .run(
                    dir,
                    &json!({"op":"exclude","key":listings["rows"][0]["key"]})
                )
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&profile)?, "{");
        std::fs::write(&profile, "[]")?;
        assert!(engine.run(dir, &json!({"op":"status"}))?["blocked"].is_null());
        assert!(engine.review.is_none());
        assert_eq!(
            engine.run(dir, &json!({"op":"review"}))?["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        Ok(())
    }

    #[test]
    fn named_activity_exports_require_consent_and_cannot_replace_or_escape() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let profile = tmp.path().join("profile");
        std::fs::create_dir(&profile)?;
        let mut engine = fixture()?;
        let entry = Entry {
            package: engine.packages().next().unwrap().clone(),
            status: Status::Restart,
            exit: Some(3010),
            started: chrono::Utc::now(),
            finished: Some(chrono::Utc::now()),
        };
        plan::persist(&profile, &[entry])?;
        let mut request = json!({"op":"export","path":tmp.path(),"name":"My report.json"});
        assert!(engine.run(&profile, &request).is_err());
        request["approved"] = true.into();
        for name in [
            r"..\elsewhere.json",
            "report.txt",
            "stream:one.json",
            "LPT1.json",
            "nul.data.json",
        ] {
            request["name"] = name.into();
            assert!(engine.run(&profile, &request).is_err());
        }
        request["name"] = "My report.json".into();
        request["path"] = json!(profile);
        assert!(engine.run(&profile, &request).is_err());
        request["path"] = json!(tmp.path());
        let output = tmp.path().join("My report.json");
        assert_eq!(engine.run(&profile, &request)?, json!(output));
        let saved: Vec<Entry> = serde_json::from_slice(&std::fs::read(&output)?)?;
        assert_eq!(saved[0].exit, Some(3010));
        assert_eq!(saved[0].status, Status::Restart);
        std::fs::write(&output, "existing file")?;
        assert!(engine.run(&profile, &request).is_err());
        assert_eq!(std::fs::read_to_string(output)?, "existing file");
        Ok(())
    }

    #[test]
    fn add_all_matches_across_pages_caps_the_plan_without_hiding_leftovers() -> Result<()> {
        let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let mut engine = fixture()?;
        let listing = (0..512)
            .map(|i| format!("item{i:03}|1|2|false"))
            .collect::<Vec<_>>()
            .join("\n");
        engine.checks.get_mut(&Manager::Chocolatey).unwrap().result =
            Ok(catalog::parse(Manager::Chocolatey, &listing)?);
        let dir = tmp.path();
        let selection = engine.run(dir, &json!({"op":"addMatches"}))?;
        assert_eq!(selection["selected"], 500);
        let last = engine.run(dir, &json!({"op":"updates","page":100}))?;
        assert_eq!(last["addable"], 12);
        assert_eq!(last["page"], 17);
        assert_eq!(last["rows"].as_array().unwrap().len(), 2);
        let review = engine.run(dir, &json!({"op":"review"}))?;
        assert_eq!(review["items"].as_array().unwrap().len(), 500);
        Ok(())
    }

    #[test]
    fn finished_poll_includes_final_records_even_on_a_later_write_error() -> Result<()> {
        let mut engine = fixture()?;
        let package = engine.packages().next().unwrap().clone();
        engine.worker = Some(Worker::start(2, move |_, send| {
            let mut entry = Entry {
                package,
                status: Status::Running,
                exit: None,
                started: chrono::Utc::now(),
                finished: None,
            };
            send.send(Progress::Record(entry.clone()))?;
            entry.status = Status::Restart;
            entry.exit = Some(3010);
            entry.finished = Some(chrono::Utc::now());
            send.send(Progress::Record(entry))?;
            bail!("Test persistence failure")
        })?);
        let mut statuses = Vec::new();
        loop {
            let poll = engine.poll()?;
            statuses.extend(poll["entries"].as_array().unwrap().iter().cloned());
            if poll["done"] == true {
                assert_eq!(poll["completed"], 1);
                assert_eq!(poll["error"], "Test persistence failure");
                break;
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[0]["status"], "Running");
        assert_eq!(statuses[1]["status"], "Restart");
        assert_eq!(statuses[1]["exit"], 3010);
        Ok(())
    }
}
