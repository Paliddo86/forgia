// SPDX-License-Identifier: MIT
//! What a `.f3d` file's history leaves open, asked once the file is in.
//!
//! A file states a text — its words, font, height — and the loops of its sketch, but never says
//! which loop the text is drawn into. The import goes in with the file's bodies, and its reply
//! names the questions in `needs`; after an open or an insert this module asks them: one row per
//! question, and the answer runs the command that brought the file in again with the `bindings`
//! that state it, so the history rebuilds instead of stopping at the text.
//!
//! The questions and the answers travel as the command's own JSON: the window names no reader's
//! type, and the `bindings` it builds are the object the command takes.
//!
//! A reply with no `needs` asks nothing: no dialog is shown for a file that leaves nothing open.
//! Answers are remembered by the file's content digest, in a bounded map as
//! [`crate::stand_up`] remembers stand-up answers, so opening the same file again asks nothing:
//! the profiles chosen are stated again for it, and "Don't ask again" leaves its bodies as they
//! came in.

use serde_json::{Value, json};

use crate::SolveApp;

/// Maximum remembered files; the oldest answer is evicted first.
const MAX_ANSWERS: usize = crate::stand_up::MAX_ANSWERS;

/// What was answered about one `.f3d` file, by its content digest.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Answer {
    /// Leave the file as it came in: its bodies, and no questions for it again.
    Leave,
    /// The profiles its texts draw, stated again when the file opens again.
    Bindings(Value),
}

#[derive(Clone, Debug, PartialEq)]
struct Remembered {
    digest: String,
    answer: Answer,
}

/// A bounded map in insertion order, by the file's content digest.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Answers(std::collections::VecDeque<Remembered>);

impl Answers {
    pub(crate) fn get(&self, digest: &str) -> Option<&Answer> {
        self.0.iter().find(|entry| entry.digest == digest).map(|entry| &entry.answer)
    }

    pub(crate) fn remember(&mut self, digest: String, answer: Answer) {
        if !crate::stand_up::valid_digest(&digest) {
            return;
        }
        self.0.retain(|entry| entry.digest != digest);
        while self.0.len() >= MAX_ANSWERS {
            self.0.pop_front();
        }
        self.0.push_back(Remembered { digest, answer });
    }
}

/// The questions a `.f3d` import left open, waiting for their answers.
pub(crate) struct Offer {
    /// The file the import read.
    path: String,
    /// The command that brought it in, `doc.open` or `file.insert_step`: the answers run it again.
    command: &'static str,
    /// The file's content digest, when its reply carries one: what an answer is remembered by.
    digest: Option<String>,
    /// The answers earlier confirms already state.
    bindings: Value,
    /// The questions this dialog asks, as the reply's `needs` states them.
    decisions: Vec<Value>,
    /// One per decision: 0 leaves that row as it is, and `i + 1` picks the row's `i`th candidate.
    pub picks: Vec<usize>,
}

impl Offer {
    /// The answers the picks make, over what earlier answers state, as the import's `bindings`
    /// object: `{texts: [{sketch, text, profile}], threads: [{hole, designation, class, depth,
    /// modeled}]}`.
    pub(crate) fn chosen_bindings(&self) -> Value {
        let mut texts: Vec<Value> = self.bindings.get("texts").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut threads: Vec<Value> = self.bindings.get("threads").and_then(Value::as_array).cloned().unwrap_or_default();
        for (decision, pick) in self.decisions.iter().zip(&self.picks) {
            if let Some((sketch, text, profiles)) = text_decision(decision) {
                let Some(chosen) = pick.checked_sub(1).and_then(|index| profiles.get(index)) else { continue };
                let Some(profile) = chosen.get("curves") else { continue };
                texts.retain(|binding| {
                    binding.get("sketch").and_then(Value::as_str) != Some(sketch.as_str())
                        || binding.get("text").and_then(Value::as_str) != Some(text.as_str())
                });
                texts.push(json!({ "sketch": sketch, "text": text, "profile": profile }));
                continue;
            }
            let Some((hole, candidates)) = thread_decision(decision) else { continue };
            let Some(chosen) = pick.checked_sub(1).and_then(|index| candidates.get(index)) else { continue };
            threads.retain(|binding| binding.get("hole").and_then(Value::as_str) != Some(hole.as_str()));
            threads.push(json!({
                "hole": hole,
                "designation": chosen.get("designation"),
                "class": chosen.get("class"),
                "depth": chosen.get("depth"),
                "modeled": false,
            }));
        }
        json!({ "texts": texts, "threads": threads })
    }
}

/// A text decision's sketch, text id and candidate profiles, `None` for another kind of question.
fn text_decision(decision: &Value) -> Option<(String, String, Vec<Value>)> {
    if decision.get("kind").and_then(Value::as_str) != Some("text_profile") {
        return None;
    }
    let sketch = decision.get("sketch").and_then(Value::as_str)?.to_string();
    let text = decision.get("text").and_then(|text| text.get("id")).and_then(Value::as_str)?.to_string();
    let profiles = decision.get("profiles").and_then(Value::as_array).cloned().unwrap_or_default();
    Some((sketch, text, profiles))
}

/// A thread decision's hole and the candidates a user can state for it, `None` for another kind of
/// question. A candidate the file's own geometry already holds as a helical form is no choice: the
/// binding states a cosmetic thread, so it is never offered.
fn thread_decision(decision: &Value) -> Option<(String, Vec<Value>)> {
    if decision.get("kind").and_then(Value::as_str) != Some("thread_on_hole") {
        return None;
    }
    let hole = decision.get("hole").and_then(Value::as_str)?.to_string();
    let candidates = decision.get("candidates").and_then(Value::as_array).cloned().unwrap_or_default();
    let candidates = candidates.into_iter().filter(|candidate| candidate.get("modeled").and_then(Value::as_bool) != Some(true)).collect();
    Some((hole, candidates))
}

/// Ask what the reply's `needs` names, unless the file was answered before. Nothing for a reply
/// that names no question: no dialog is shown.
pub(crate) fn offer(app: &mut SolveApp, path: &str, reply: &Value) {
    app.f3d_bindings = None;
    let Some(decisions) = questions(reply) else { return };
    let digest = reply.get("content_sha256").and_then(Value::as_str).filter(|digest| crate::stand_up::valid_digest(digest)).map(str::to_owned);
    let command = import_command(reply);
    if let Some(answer) = digest.as_deref().and_then(|digest| app.f3d_bindings_answers.get(digest)).cloned() {
        match answer {
            Answer::Leave => return,
            Answer::Bindings(bindings) => {
                if let Err(error) = rerun(app, path, command, &bindings) {
                    app.set_status(error, true);
                }
                return;
            }
        }
    }
    let picks = vec![0; decisions.len()];
    app.f3d_bindings = Some(Offer { path: path.to_string(), command, digest, bindings: json!({}), decisions, picks });
}

/// State the profiles the dialog chose: the import runs again with them, so the file's history
/// rebuilds. Every row left as it is answers "leave" for the file; questions the answers still
/// leave open come back in the next dialog.
pub(crate) fn confirm(app: &mut SolveApp) {
    let Some(offer) = app.f3d_bindings.take() else { return };
    let bindings = offer.chosen_bindings();
    let answered = ["texts", "threads"].into_iter().any(|key| bindings.get(key).and_then(Value::as_array).is_some_and(|stated| !stated.is_empty()));
    if !answered {
        remember(app, offer.digest.as_deref(), Answer::Leave);
        return;
    }
    match rerun(app, &offer.path, offer.command, &bindings) {
        Ok(reply) => match questions(&reply) {
            None => {
                remember(app, offer.digest.as_deref(), Answer::Bindings(bindings));
                if let Some(summary) = crate::timeline::import_warning_status(app, &reply) {
                    app.set_status(summary, false);
                }
            }
            Some(decisions) => {
                let picks = vec![0; decisions.len()];
                app.f3d_bindings = Some(Offer { path: offer.path, command: offer.command, digest: offer.digest, bindings, decisions, picks });
            }
        },
        Err(error) => app.set_status(error, true),
    }
}

/// Dismiss the dialog, leaving the file as its bodies came in. Nothing is remembered: opening the
/// file again asks again.
pub(crate) fn leave(app: &mut SolveApp) {
    app.f3d_bindings = None;
}

/// Dismiss the dialog for this file: its bodies, as they came in, are its answer from now on.
pub(crate) fn never(app: &mut SolveApp) {
    let Some(offer) = app.f3d_bindings.take() else { return };
    remember(app, offer.digest.as_deref(), Answer::Leave);
}

fn remember(app: &mut SolveApp, digest: Option<&str>, answer: Answer) {
    if let Some(digest) = digest {
        app.f3d_bindings_answers.remember(digest.to_string(), answer);
    }
}

/// The questions the reply names, `None` when it names none.
fn questions(reply: &Value) -> Option<Vec<Value>> {
    let needs = reply.get("needs").and_then(Value::as_array).filter(|needs| !needs.is_empty())?;
    Some(needs.clone())
}

/// The command that brought the file in: an insert's reply names the feature it made, an open's
/// names none.
fn import_command(reply: &Value) -> &'static str {
    if reply.get("feature").is_some() { "file.insert_step" } else { "doc.open" }
}

/// Run the import again with `bindings`, so the file's history rebuilds with the answers.
fn rerun(app: &mut SolveApp, path: &str, command: &str, bindings: &Value) -> Result<Value, String> {
    app.run(command, rerun_params(path, bindings))
}

/// What the import that states `bindings` for `path` takes: the same file, its history rebuilt,
/// and the answers.
pub(crate) fn rerun_params(path: &str, bindings: &Value) -> Value {
    json!({ "path": path, "history": "features", "bindings": bindings })
}

/// One row of the dialog: a text of the file and the loops its sketch offers, or a hole and the
/// threads the file states beside it.
enum Row {
    Text { caption: String, options: Vec<String> },
    Thread { caption: String, options: Vec<String> },
}

fn rows(offer: &Offer) -> Vec<Row> {
    offer
        .decisions
        .iter()
        .map(|decision| match text_decision(decision) {
            Some((_, _, profiles)) => {
                let words = decision.get("text");
                let word = |key: &str| words.and_then(|words| words.get(key));
                let height = word("height").and_then(Value::as_f64).unwrap_or(0.0);
                let caption = tr!(
                    "ui.f3d_binding_text",
                    text = word("text").and_then(Value::as_str).unwrap_or_default(),
                    font = word("font").and_then(Value::as_str).unwrap_or_default(),
                    height = format!("{height:.1}").as_str()
                );
                let options = std::iter::once(tr!("ui.f3d_binding_leave").to_string())
                    .chain(profiles.iter().enumerate().map(|(index, profile)| {
                        let number = (index + 1).to_string();
                        tr!("ui.f3d_binding_loop", number = number.as_str(), bbox = bbox(profile.get("bbox")).as_str())
                    }))
                    .collect();
                Row::Text { caption, options }
            }
            None => {
                let (hole, candidates) = thread_decision(decision).unwrap_or_default();
                let options = std::iter::once(tr!("ui.f3d_binding_thread_leave").to_string())
                    .chain(candidates.iter().map(|candidate| {
                        let designation = candidate.get("designation").and_then(Value::as_str).unwrap_or_default();
                        let class = candidate
                            .get("class")
                            .and_then(Value::as_str)
                            .map_or_else(|| tr!("ui.f3d_binding_thread_any_class").to_string(), str::to_string);
                        let depth = candidate
                            .get("depth")
                            .and_then(Value::as_f64)
                            .map_or_else(|| tr!("ui.f3d_binding_thread_through").to_string(), |depth| format!("{depth:.2}"));
                        tr!("ui.f3d_binding_thread_candidate", designation = designation, class = class.as_str(), depth = depth.as_str())
                    }))
                    .collect();
                Row::Thread { caption: tr!("ui.f3d_binding_thread", hole = hole.as_str()), options }
            }
        })
        .collect()
}

/// A loop's box in the sketch's millimetres, or that this import draws no geometry for it.
fn bbox(of: Option<&Value>) -> String {
    let numbers: Option<[f64; 4]> = of.and_then(|bbox| {
        let bbox = bbox.as_array()?;
        Some([bbox.first()?.as_f64()?, bbox.get(1)?.as_f64()?, bbox.get(2)?.as_f64()?, bbox.get(3)?.as_f64()?])
    });
    match numbers {
        Some([u0, v0, u1, v1]) => tr!(
            "ui.f3d_binding_bbox",
            u0 = format!("{u0:.1}").as_str(),
            u1 = format!("{u1:.1}").as_str(),
            v0 = format!("{v0:.1}").as_str(),
            v1 = format!("{v1:.1}").as_str()
        ),
        None => tr!("ui.f3d_binding_no_geometry").to_string(),
    }
}

/// The dialog, while a file's questions wait for their answers.
pub(crate) fn show(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(offer) = app.f3d_bindings.as_ref() else { return };
    let rows = rows(offer);
    let mut picks = offer.picks.clone();
    picks.resize(rows.len(), 0);
    let (closed, action) = crate::ui_kit::Window::new(egui::Id::unique("sc_f3d_bindings"), "move", tr!("ui.f3d_bindings_title"))
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 140.0))
        .actions(tr!("ui.f3d_bindings_apply"), tr!("ui.cancel"), Some(tr!("ui.f3d_bindings_never")))
        .show(ctx, true, |ui| {
            crate::ui_kit::text(ui, tr!("ui.f3d_bindings_why"), crate::ui_kit::Text::Report("why", false));
            for (index, row) in rows.iter().enumerate() {
                match row {
                    Row::Text { caption, options } => {
                        crate::ui_kit::text(ui, caption, crate::ui_kit::Text::Report("text", false));
                        let options: Vec<&str> = options.iter().map(String::as_str).collect();
                        crate::ui_kit::choice_row(ui, tr!("ui.f3d_binding_profile"), &format!("f3d_bindings:{index}"), &mut picks[index], &options);
                    }
                    Row::Thread { caption, options } if options.len() > 1 => {
                        crate::ui_kit::text(ui, caption, crate::ui_kit::Text::Report("thread", false));
                        let options: Vec<&str> = options.iter().map(String::as_str).collect();
                        crate::ui_kit::choice_row(
                            ui,
                            tr!("ui.f3d_binding_thread_choice"),
                            &format!("f3d_bindings:{index}"),
                            &mut picks[index],
                            &options,
                        );
                    }
                    Row::Thread { caption, .. } => {
                        crate::ui_kit::text(ui, caption, crate::ui_kit::Text::Note("thread"));
                    }
                }
            }
        });
    for (handle, key) in [("f3d_bindings:apply", "dialog:ok"), ("f3d_bindings:never", "dialog:apply"), ("f3d_bindings:leave", "dialog:cancel")] {
        if let Some(at) = crate::scenario::handle_at(key) {
            crate::scenario::publish_handle(handle, at);
        }
    }
    if let Some(offer) = app.f3d_bindings.as_mut() {
        offer.picks = picks;
    }
    match action {
        crate::ui_kit::Action::Ok => confirm(app),
        crate::ui_kit::Action::Cancel => leave(app),
        crate::ui_kit::Action::Apply => never(app),
        crate::ui_kit::Action::None if closed => leave(app),
        crate::ui_kit::Action::None => {}
    }
}
