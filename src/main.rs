#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod catalog;
mod managers;
mod plan;
mod views;
mod work;

use catalog::{Key as Id, Manager, Package};
use managers::Check;
use plan::{State, Status};
use pulse_ui::{Shell, body, eframe, egui::*, header, primary};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc::TryRecvError,
};
use work::{Job, Message, Task};

const NAV: &[(&str, &str)] = &[
    ("\u{e895}", "Updates"),
    ("\u{e9d5}", "Review plan"),
    ("\u{e8b7}", "Managers"),
    ("\u{e711}", "Exclusions"),
    ("\u{e81c}", "Activity"),
];

fn main() {
    pulse_ui::run("Patch", |_, shell| {
        let (state, blocked) = match State::load(&shell.dir) {
            Ok(state) => (state, None),
            Err(e) => (
                State::default(),
                Some(format!(
                    "Cannot load local data: {e:#}. Applying updates and changing exclusions are disabled. Check updates.json and exclusions.json in {} and restart.",
                    shell.dir.display()
                )),
            ),
        };
        Patch {
            shell,
            page: 0,
            state,
            blocked,
            enabled: Manager::ALL.into_iter().collect(),
            checks: BTreeMap::new(),
            selected: BTreeSet::new(),
            last_batch: vec![],
            view: views::Filters::default(),
            task: None,
            error: None,
            confirm: None,
            consent: false,
        }
    });
}

enum Confirm {
    Apply(Vec<Package>),
    Refresh,
}

struct Patch {
    shell: Shell,
    page: usize,
    state: State,
    blocked: Option<String>,
    enabled: BTreeSet<Manager>,
    checks: BTreeMap<Manager, Check>,
    selected: BTreeSet<Id>,
    last_batch: Vec<(Package, Option<Status>)>,
    view: views::Filters,
    task: Option<Task>,
    error: Option<String>,
    confirm: Option<Confirm>,
    consent: bool,
}

impl Patch {
    fn start(&mut self, job: Job, ctx: &Context) -> bool {
        if self.task.is_some() {
            return false;
        }
        match Task::start(job, ctx) {
            Ok(task) => {
                self.error = None;
                self.task = Some(task);
                true
            }
            Err(e) => {
                self.error = Some(format!("Could not start worker: {e}"));
                false
            }
        }
    }

    fn check(&mut self, ctx: &Context, refresh: bool) {
        if self.enabled.is_empty() {
            self.shell.notice("Choose at least one manager.");
            self.page = 2;
            return;
        }
        if self.start(
            Job::Check(self.enabled.iter().copied().collect(), refresh),
            ctx,
        ) {
            self.checks.clear();
            self.selected.clear();
            self.view.offset = 0;
            if self.page != 2 {
                self.page = 0;
            }
        }
    }

    fn review(&mut self, packages: Vec<Package>) {
        if let Err(e) = plan::validate(&packages, &self.state.exclusions) {
            self.error = Some(e.to_string());
        } else if self.blocked.is_none() && self.task.is_none() {
            self.confirm = Some(Confirm::Apply(packages));
            self.consent = false;
        }
    }

    fn apply(&mut self, ctx: &Context, plan: Vec<Package>) {
        let job = Job::Apply(plan.clone(), self.state.clone(), self.shell.dir.clone());
        if self.start(job, ctx) {
            self.page = 1;
            self.checks.clear();
            self.selected.clear();
            self.last_batch = plan.into_iter().map(|p| (p, None)).collect();
        }
    }

    fn toggle(&mut self, key: Id) {
        if self.task.is_some() || self.blocked.is_some() {
            return;
        }
        match self.state.toggle(&self.shell.dir, key.clone()) {
            Ok(()) => {
                self.selected.remove(&key);
                self.shell.notice("Exclusions saved.");
            }
            Err(e) => self.error = Some(format!("Exclusions unchanged: {e:#}")),
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(task) = &mut self.task else { return };
        task.keep_alive(ctx);
        loop {
            let msg = match task.rx.try_recv() {
                Ok(msg) => msg,
                Err(TryRecvError::Empty) => return,
                Err(_) => Message::Done(Err(anyhow::anyhow!(
                    "Worker stopped unexpectedly. Recheck manager status before retrying."
                ))),
            };
            match msg {
                Message::Progress(label) => task.label = label,
                Message::Catalog(check) => {
                    self.checks.insert(check.manager, check);
                }
                Message::Record(entry) => {
                    task.label =
                        format!("{}  ·  {}", entry.package.manager.name(), entry.package.id);
                    if let Some((_, status)) = self
                        .last_batch
                        .iter_mut()
                        .find(|(p, _)| p == &entry.package)
                    {
                        *status = Some(entry.status);
                    }
                    self.state.record(entry);
                }
                Message::Done(result) => {
                    match result {
                        Ok(msg) => self.shell.notice(msg),
                        Err(e) => {
                            self.error = Some(format!("{e:#}"));
                            for (_, status) in &mut self.last_batch {
                                if *status == Some(Status::Running) {
                                    *status = Some(Status::Interrupted);
                                }
                            }
                            if let Some(first) = self.state.history.first_mut()
                                && first.status == Status::Running
                            {
                                first.status = Status::Interrupted;
                            }
                        }
                    }
                    if task.closing {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    self.task = None;
                    return;
                }
            }
        }
    }
}

impl eframe::App for Patch {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        if self.task.is_none() && self.confirm.is_none() && ctx.input(|i| i.key_pressed(Key::F5)) {
            self.check(ctx, false);
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            NAV,
            "F5   Check updates\nCtrl+F   Search",
        );
        let t = self.shell.t;
        body(t).show(ctx, |ui| {
            header(ui, NAV[self.page].1, |ui| {
                ui.add_enabled_ui(self.task.is_none(), |ui| {
                    if primary(ui, t, "Check updates")
                        .on_hover_text("Refresh versions and listings. Clears the current plan.")
                        .clicked()
                    {
                        self.check(ctx, false);
                    }
                    if self.page != 1
                        && ui
                            .button(format!("Plan ({})", self.selected.len()))
                            .clicked()
                    {
                        self.page = 1;
                    }
                });
            });
            if let Some(task) = &self.task {
                task.show(ui, t);
            }
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .id_salt(("patch", self.page))
                .show(ui, |ui| {
                    if let Some(blocked) = &self.blocked {
                        ui.colored_label(t.warning, blocked);
                    }
                    if let Some(e) = &self.error {
                        ui.colored_label(t.warning, e);
                        if ui.small_button("Dismiss").clicked() {
                            self.error = None;
                        }
                    }
                    match self.page {
                        0 => self.updates(ui, t),
                        1 => self.plan(ui, t),
                        2 => self.managers(ui, t),
                        3 => self.exclusions(ui, t),
                        _ => self.history(ui, t),
                    }
                });
        });
        self.confirmation(ctx, t);
        self.shell.finish(ctx);
    }
}
