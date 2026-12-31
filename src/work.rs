use crate::{
    catalog::{Manager, Package},
    managers::{self, Check, Native},
    plan::{self, Entry, State},
};
use anyhow::Result;
use pulse_ui::{Palette, egui, small};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

pub enum Job {
    Check(Vec<Manager>, bool),
    Apply(Vec<Package>, State, PathBuf),
    Export(Vec<Entry>),
}

pub enum Message {
    Progress(String),
    Catalog(Check),
    Record(Entry),
    Done(Result<String>),
}

fn run(job: Job, stop: &AtomicBool, send: &Sender<Message>) -> Result<String> {
    let runner = Native { stop };
    match job {
        Job::Check(managers, refresh) => {
            for manager in managers {
                if stop.load(Ordering::Relaxed) {
                    return Ok("Check stopped. Results are partial.".into());
                }
                send.send(Message::Progress(format!("Checking {}…", manager.name())))?;
                let result = managers::check(&runner, manager, refresh);
                send.send(Message::Catalog(result))?;
            }
            Ok("Check finished. Review manager status and proposed updates.".into())
        }
        Job::Apply(plan, mut state, dir) => {
            plan::execute(&runner, &plan, &mut state, stop, |log| {
                plan::persist(&dir, log)?;
                send.send(Message::Record(log[0].clone()))?;
                Ok(())
            })?;
            Ok(
                "Batch finished. Review the activity log and check for updates again to verify."
                    .into(),
            )
        }
        Job::Export(log) => plan::export(&log, stop),
    }
}

pub struct Task {
    pub rx: Receiver<Message>,
    pub label: String,
    pub applying: bool,
    pub closing: bool,
    stop: Arc<AtomicBool>,
    start: Instant,
}

impl Task {
    pub fn start(job: Job, ctx: &egui::Context) -> Result<Self> {
        let ctx = ctx.clone();
        let applying = matches!(job, Job::Apply(..));
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let (tx, rx) = channel();
        thread::Builder::new()
            .name("Patch operations".into())
            .spawn(move || {
                let outcome = run(job, &signal, &tx);
                let _ = tx.send(Message::Done(outcome));
                ctx.request_repaint();
            })?;
        Ok(Self {
            rx,
            label: "Preparing…".into(),
            applying,
            closing: false,
            stop,
            start: Instant::now(),
        })
    }

    pub fn keep_alive(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.stop.store(true, Ordering::Relaxed);
            self.closing = true;
        }
        ctx.request_repaint_after(Duration::from_millis(150));
    }

    pub fn show(&self, ui: &mut egui::Ui, t: Palette) {
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(small(
                t,
                format!("{}   ·   {} s", self.label, self.start.elapsed().as_secs()),
            ));
            if self.stop.load(Ordering::Relaxed) {
                ui.label("Stopping safely. Finish any installer or close the file picker.");
            } else if ui
                .button(if self.applying {
                    "Stop after current"
                } else {
                    "Stop"
                })
                .clicked()
            {
                self.stop.store(true, Ordering::Relaxed);
            }
        });
    }
}
