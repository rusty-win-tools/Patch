use crate::{
    Confirm, Patch,
    catalog::{Manager, Package},
    managers::Check,
    plan::Status,
    work::Job,
};
use pulse_ui::{Palette, TextFilter, badge, egui::*, empty, item, panel, primary, section, small};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Filters {
    query: String,
    manager: Option<Manager>,
    scope: usize,
    pub offset: usize,
    exclusions: String,
    exclusion_offset: usize,
    history: String,
    history_offset: usize,
    detail: Option<usize>,
}

fn packages(checks: &BTreeMap<Manager, Check>) -> impl Iterator<Item = &Package> {
    checks
        .values()
        .filter_map(|c| c.result.as_ref().ok())
        .flat_map(|c| &c.packages)
}

fn pages(ui: &mut Ui, t: Palette, offset: &mut usize, n: usize) -> std::ops::Range<usize> {
    let last = n.saturating_sub(1) / 35;
    *offset = (*offset).min(last);
    if last > 0 {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(*offset > 0, Button::new("Previous"))
                .clicked()
            {
                *offset -= 1;
            }
            ui.label(small(
                t,
                format!("Page {} of {}  ·  {n} matches", *offset + 1, last + 1),
            ));
            if ui
                .add_enabled(*offset < last, Button::new("Next"))
                .clicked()
            {
                *offset += 1;
            }
        });
    }
    *offset * 35..n.min((*offset + 1) * 35)
}

fn status(ui: &mut Ui, t: Palette, state: Status) {
    let color = match state {
        Status::Completed => t.series[0],
        Status::Failed | Status::FailedCheck => t.danger,
        Status::Running => t.accent,
        _ => t.warning,
    };
    ui.colored_label(color, state.label())
        .on_hover_text(state.detail());
}

impl Patch {
    pub fn updates(&mut self, ui: &mut Ui, t: Palette) {
        if self.checks.is_empty() && self.task.is_none() {
            panel(ui, t, |ui| {
                ui.label(section("Choose what changes"));
                ui.label("Check for newer versions, exclude specific packages or build a plan. No manager runs on launch. Checks can contact configured feeds.");
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, t, "Check selected managers").clicked() {
                        self.check(ui.ctx(), false);
                    }
                    if ui.button("Choose managers").clicked() {
                        self.page = 2;
                    }
                });
            });
            for manager in Manager::ALL {
                panel(ui, t, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(section(manager.name()));
                        badge(
                            ui,
                            t,
                            if self.enabled.contains(&manager) {
                                "Not checked"
                            } else {
                                "Off"
                            },
                        );
                    });
                    ui.label(small(t, manager.setup()));
                });
            }
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for c in self.checks.values() {
                let label = match &c.result {
                    Ok(list) => format!(
                        "{} · {}{}",
                        c.manager.name(),
                        list.packages.len(),
                        if list.skipped > 0 { " (partial)" } else { "" }
                    ),
                    Err(_) => format!("{} · unavailable", c.manager.name()),
                };
                if ui
                    .button(label)
                    .on_hover_text("Review versions and sources")
                    .clicked()
                {
                    self.page = 2;
                }
            }
        });
        let scopes = ["Available", "In plan", "Excluded", "Held", "All"];
        panel(ui, t, |ui| {
            let f = &mut self.view;
            let previous = (f.manager, f.scope);
            if pulse_ui::search(
                ui,
                &mut f.query,
                "Find name, ID, version or feed",
                ui.available_width() - 22.,
            )
            .changed()
            {
                f.offset = 0;
            }
            ui.horizontal_wrapped(|ui| {
                ComboBox::from_id_salt("manager")
                    .width(145.)
                    .selected_text(f.manager.map_or("All managers", Manager::name))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut f.manager, None, "All managers");
                        for m in Manager::ALL {
                            ui.selectable_value(&mut f.manager, Some(m), m.name());
                        }
                    });
                for (i, name) in scopes.iter().enumerate() {
                    ui.selectable_value(&mut f.scope, i, *name);
                }
                if ui.button("Reset").clicked() {
                    f.query.clear();
                    f.manager = None;
                    f.scope = 0;
                    f.offset = 0;
                }
            });
            if previous != (f.manager, f.scope) {
                f.offset = 0;
            }
        });
        let writable = self.task.is_none() && self.blocked.is_none();
        let mut text = TextFilter::new(self.view.query.trim());
        let visible: Vec<_> = packages(&self.checks)
            .filter(|p| {
                let scope = match self.view.scope {
                    0 => p.eligible(&self.state.exclusions),
                    1 => self.selected.contains(&p.key()),
                    2 => self.state.exclusions.contains(&p.key()),
                    3 => p.held,
                    _ => true,
                };
                scope && self.view.manager.is_none_or(|m| p.manager == m) && p.matches(&mut text)
            })
            .collect();
        if visible.is_empty() {
            let message = if self.checks.values().any(|c| c.result.is_err()) {
                "One or more managers could not report updates. Open Managers for details."
            } else {
                "Check filters, held packages and exclusions. Only recognized updates are shown."
            };
            empty(ui, t, "\u{e721}", "No matching updates", message);
            return;
        }
        let mut toggle = None;
        let mut review = None;
        panel(ui, t, |ui| {
            ui.horizontal_wrapped(|ui| {
                badge(ui, t, &format!("{} matches", visible.len()));
                if ui
                    .add_enabled(writable, Button::new("Add all matches"))
                    .on_hover_text(
                        "Adds eligible matches across all pages, up to the 500 item plan limit.",
                    )
                    .clicked()
                {
                    for p in &visible {
                        if self.selected.len() >= 500 {
                            break;
                        }
                        if p.eligible(&self.state.exclusions) {
                            self.selected.insert(p.key());
                        }
                    }
                }
                if ui
                    .add_enabled(
                        writable && !self.selected.is_empty(),
                        Button::new("Clear plan"),
                    )
                    .clicked()
                {
                    self.selected.clear();
                }
                if ui
                    .button(format!("Review plan ({})", self.selected.len()))
                    .clicked()
                {
                    self.page = 1;
                }
            });
            let range = pages(ui, t, &mut self.view.offset, visible.len());
            for p in &visible[range] {
                let key = p.key();
                let excluded = self.state.exclusions.contains(&key);
                let mut picked = self.selected.contains(&key);
                let can_apply = writable && p.eligible(&self.state.exclusions);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            can_apply && (picked || self.selected.len() < 500),
                            Checkbox::without_text(&mut picked),
                        )
                        .on_hover_text("Include in plan")
                        .changed()
                    {
                        if picked {
                            self.selected.insert(key.clone());
                        } else {
                            self.selected.remove(&key);
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                writable,
                                Button::new(if excluded { "Include" } else { "Exclude" }),
                            )
                            .clicked()
                        {
                            toggle = Some(key.clone());
                        }
                        if p.held {
                            ui.colored_label(t.warning, "Held");
                        } else if ui
                            .add_enabled(can_apply, Button::new("Review"))
                            .on_hover_text("Review this update alone")
                            .clicked()
                        {
                            review = Some((*p).clone());
                        }
                        let detail = format!(
                            "{}   ·   {}   ·   {}",
                            p.manager.name(),
                            p.transition(),
                            p.id
                        );
                        if item(ui, t, &p.name, &detail, picked)
                            .on_hover_text(format!("{}\n{detail}", p.name))
                            .clicked()
                            && can_apply
                        {
                            review = Some((*p).clone());
                        }
                    });
                });
            }
        });
        if let Some(key) = toggle {
            self.toggle(key);
        } else if let Some(p) = review {
            self.review(vec![p]);
        }
    }

    pub fn managers(&mut self, ui: &mut Ui, t: Palette) {
        panel(ui, t, |ui| {
            ui.label(section("Sources and versions"));
            ui.label("Checks use installed managers only and may contact their configured feeds. Changing managers or checking again clears the plan.");
            ui.add_enabled_ui(self.task.is_none() && !self.enabled.is_empty(), |ui| {
                if ui.button("Refresh sources and check…").clicked() {
                    self.confirm = Some(Confirm::Refresh);
                    self.consent = false;
                }
            });
        });
        for manager in Manager::ALL {
            panel(ui, t, |ui| {
                let mut enabled = self.enabled.contains(&manager);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            self.task.is_none(),
                            Checkbox::new(&mut enabled, section(manager.name())),
                        )
                        .changed()
                    {
                        if enabled {
                            self.enabled.insert(manager);
                        } else {
                            self.enabled.remove(&manager);
                        }
                        self.selected.clear();
                        self.checks.clear();
                    }
                    badge(ui, t, manager.source());
                });
                if let Some(check) = self.checks.get(&manager) {
                    ui.label(small(
                        t,
                        format!(
                            "{} UTC   ·   {}",
                            check.at.format("%Y-%m-%d %H:%M:%S"),
                            check.version
                        ),
                    ));
                    match &check.result {
                        Ok(list) => {
                            ui.label(format!("{} recognized updates", list.packages.len()));
                            if list.skipped > 0 {
                                ui.colored_label(
                                    t.warning,
                                    format!(
                                        "{} ambiguous, unsupported or incomplete rows skipped.",
                                        list.skipped
                                    ),
                                );
                            }
                        }
                        Err(e) => {
                            ui.colored_label(t.warning, format!("Unavailable: {e}"));
                        }
                    }
                } else {
                    ui.label(if enabled {
                        "Not checked"
                    } else {
                        "Disabled for this session"
                    });
                }
                ui.label(small(t, manager.setup()));
            });
        }
    }

    pub fn plan(&mut self, ui: &mut Ui, t: Palette) {
        let plan: Vec<_> = packages(&self.checks)
            .filter(|p| self.selected.contains(&p.key()))
            .cloned()
            .collect();
        if !plan.is_empty() {
            panel(ui, t, |ui| {
                ui.label(section(format!("{} selected updates", plan.len())));
                ui.label(small(t, "Includes selections hidden by filters. Each target is checked again before its manager starts."));
                ui.add_enabled_ui(self.task.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if primary(ui, t, "Review and apply…").clicked() {
                            self.review(plan.clone());
                        }
                        if ui.button("Clear plan").clicked() {
                            self.selected.clear();
                        }
                    });
                    for p in plan {
                        ui.horizontal(|ui| {
                            if ui.button("Remove").clicked() {
                                self.selected.remove(&p.key());
                            }
                            item(
                                ui,
                                t,
                                &p.id,
                                &format!(
                                    "{}   ·   {}   ·   {}",
                                    p.manager.name(),
                                    p.transition(),
                                    p.manager.source()
                                ),
                                false,
                            )
                            .on_hover_text(format!(
                                "{}\n{}",
                                p.name,
                                p.transition()
                            ));
                        });
                    }
                });
            });
        } else if self.last_batch.is_empty() {
            empty(
                ui,
                t,
                "\u{e9d5}",
                "Nothing selected",
                "Check updates and select packages to build a plan. Excluded and held items cannot be added.",
            );
            if ui.button("Browse updates").clicked() {
                self.page = 0;
            }
        }
        if !self.last_batch.is_empty() {
            let running = self.task.as_ref().is_some_and(|j| j.applying);
            panel(ui, t, |ui| {
                ui.label(section(if running {
                    "Batch in progress"
                } else {
                    "Last batch"
                }));
                let done = self
                    .last_batch
                    .iter()
                    .filter(|(_, s)| s.is_some_and(|s| s != Status::Running))
                    .count();
                ui.label(format!("{done} of {} finished", self.last_batch.len()));
                pulse_ui::meter(ui, t, done as f32 / self.last_batch.len() as f32, t.accent);
                if !running {
                    ui.label("Check updates again to verify results. Open Activity for recorded outcomes.");
                }
                for (p, outcome) in &self.last_batch {
                    ui.horizontal(|ui| {
                        if let Some(state) = outcome {
                            status(ui, t, *state);
                        } else {
                            ui.label(if running { "Queued" } else { "Not run" });
                        }
                        if item(
                            ui,
                            t,
                            &p.id,
                            &format!("{}  ·  {}", p.manager.name(), p.transition()),
                            false,
                        )
                        .clicked()
                        {
                            self.page = 4;
                        }
                    });
                }
            });
        }
    }

    pub fn exclusions(&mut self, ui: &mut Ui, t: Palette) {
        if self.state.exclusions.is_empty() {
            empty(
                ui,
                t,
                "\u{e711}",
                "No excluded packages",
                "Use Exclude on an update to leave that manager’s exact ID out of future plans. This does not change manager pins.",
            );
            return;
        }
        let mut restore = None;
        panel(ui, t, |ui| {
            ui.label(small(
                t,
                "Exclusions persist across restarts. Restoring a package never installs it.",
            ));
            if pulse_ui::search(
                ui,
                &mut self.view.exclusions,
                "Filter exclusions",
                ui.available_width() - 22.,
            )
            .changed()
            {
                self.view.exclusion_offset = 0;
            }
            let mut text = TextFilter::new(&self.view.exclusions);
            let matches: Vec<_> = self
                .state
                .exclusions
                .iter()
                .filter(|k| text.matches(&k.id) || text.matches(k.manager.name()))
                .collect();
            let range = pages(ui, t, &mut self.view.exclusion_offset, matches.len());
            if matches.is_empty() {
                ui.label("No matching exclusions.");
            }
            for key in &matches[range] {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.task.is_none(), Button::new("Restore"))
                        .clicked()
                    {
                        restore = Some((*key).clone());
                    }
                    item(ui, t, &key.id, key.manager.name(), false).on_hover_text(&key.id);
                });
            }
        });
        if let Some(key) = restore {
            self.toggle(key);
        }
    }

    pub fn history(&mut self, ui: &mut Ui, t: Palette) {
        if self.state.history.is_empty() {
            empty(
                ui,
                t,
                "\u{e81c}",
                "No recorded update tasks",
                "Reviewed applications appear here when started. Discovery and source refresh are not package installations.",
            );
            return;
        }
        panel(ui, t, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(section("Latest 500 tasks"));
                if ui.add_enabled(self.task.is_none(), Button::new("Export all JSON…")).on_hover_text("Includes package names, versions, timestamps and result codes. Choose a new file.").clicked() {
                    self.start(Job::Export(self.state.history.clone()), ui.ctx());
                }
            });
            if pulse_ui::search(
                ui,
                &mut self.view.history,
                "Filter ID, version, manager or result",
                ui.available_width() - 22.,
            )
            .changed()
            {
                self.view.history_offset = 0;
                self.view.detail = None;
            }
            let mut text = TextFilter::new(&self.view.history);
            let matches: Vec<_> = self
                .state
                .history
                .iter()
                .enumerate()
                .filter(|(_, e)| e.package.matches(&mut text) || text.matches(e.status.label()))
                .collect();
            let range = pages(ui, t, &mut self.view.history_offset, matches.len());
            if matches.is_empty() {
                ui.label("No matching activity.");
            }
            for &(i, entry) in &matches[range] {
                let active = self.view.detail == Some(i);
                let p = &entry.package;
                ui.horizontal(|ui| {
                    status(ui, t, entry.status);
                    let line = format!(
                        "{} UTC  ·  {}  ·  {}",
                        entry.started.format("%Y-%m-%d %H:%M"),
                        p.manager.name(),
                        p.transition()
                    );
                    if item(ui, t, &p.id, &line, active)
                        .on_hover_text(&p.name)
                        .clicked()
                    {
                        self.view.detail = (!active).then_some(i);
                    }
                });
                if active {
                    ui.label(format!(
                        "{}   ·   {}   ·   {}",
                        p.id,
                        p.manager.source(),
                        p.transition()
                    ));
                    ui.label(entry.status.detail());
                    if let Some(code) = entry.exit {
                        ui.monospace(format!("Exit {code} (0x{code:08X})"));
                    }
                    if let Some(at) = entry.finished {
                        ui.label(small(
                            t,
                            format!("Finished {} UTC", at.format("%Y-%m-%d %H:%M:%S")),
                        ));
                    }
                }
            }
        });
    }

    pub fn confirmation(&mut self, ctx: &Context, t: Palette) {
        let Some(confirm) = &self.confirm else { return };
        let mut start = false;
        let modal = Modal::new("authorize".into()).frame(pulse_ui::card(t)).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 120.).min(670.));
            let title = match confirm {
                Confirm::Apply(plan) => format!("Apply {} reviewed updates?", plan.len()),
                Confirm::Refresh => "Refresh selected sources?".into(),
            };
            ui.label(section(title));
            ScrollArea::vertical().max_height((ctx.content_rect().height() - 260.).max(160.)).show(ui, |ui| {
                match confirm {
                    Confirm::Apply(plan) => {
                        ui.label("Save work and close affected apps. Managers can download and run installers, install dependencies and request permission. A restart may be required. There is no automatic rollback.");
                        if plan.iter().any(|p| p.manager == Manager::Chocolatey) {
                            ui.colored_label(t.warning, "Chocolatey uses --yes: package prompts and scripts are approved for these changes. Review and accept their terms before continuing.");
                        }
                        if plan.iter().any(|p| p.manager == Manager::Scoop) {
                            ui.label("Scoop updates by exact app name to its current bucket version. It may refresh itself or its buckets; the final version can change.");
                        }
                        for p in plan {
                            ui.separator();
                            ui.label(RichText::new(format!("{}  ·  {}", p.manager.name(), p.id)).strong());
                            ui.label(format!("{}   ·   {}   ·   {}", p.name, p.transition(), p.manager.source()));
                        }
                    }
                    Confirm::Refresh => {
                        ui.label("This clears the plan, contacts configured feeds, then checks manager versions and available updates.");
                        for m in &self.enabled {
                            ui.label(match m {
                                Manager::WinGet => "WinGet: refresh the winget community catalog.",
                                Manager::Chocolatey => "Chocolatey: query enabled feeds; no configuration change.",
                                Manager::Scoop => "Scoop: run scoop update, which can update Scoop itself and its buckets, not installed apps.",
                            });
                        }
                    }
                }
            });
            ui.checkbox(&mut self.consent, "I reviewed and authorize these manager actions.");
            ui.horizontal(|ui| {
                ui.add_enabled_ui(self.consent, |ui| {
                    let label = if matches!(confirm, Confirm::Apply(_)) { "Apply updates" } else { "Refresh sources" };
                    start = primary(ui, t, label).clicked();
                });
                ui.button("Cancel").clicked()
            }).inner
        });
        if start && self.consent {
            match self.confirm.take().unwrap() {
                Confirm::Apply(plan) => self.apply(ctx, plan),
                Confirm::Refresh => self.check(ctx, true),
            }
        } else if modal.inner || modal.should_close() {
            self.confirm = None;
        }
    }
}
