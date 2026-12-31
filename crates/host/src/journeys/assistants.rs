// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plays an assistant and the user it asks, for the journeys about assistants.
//!
//! A journey runs the real `sealedoff-ask`, which connects to the app as it would for any
//! assistant. What a user would do meanwhile, Touch ID and the answers to questions, is given in
//! advance and used up in order.
//!
//! How it works:
//! 1. [`test_assistant`] stores the next fingers and answers.
//! 2. [`test_assistant_tool`] runs the tool, and the app asks [`finger`] and [`question`] instead
//!    of the user.
//! 3. The next call of [`test_assistant`] returns the text of every question that was asked.
//!
//! Where it fits:
//! - `../control/` asks [`finger`] and [`question`] before it asks the Mac.
//! - The commands are called by the Mac app's journeys.

use super::enabled;
use sealedoff_command::command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

/// The answers for Touch ID that are still to be given, the next one first. When none is left, it
/// is as if nobody were at the Mac.
static FINGERS: Mutex<Vec<sealedoff_engine::assistants::Said>> = Mutex::new(Vec::new());
/// The answers for questions, used up in the same way.
static ANSWERS: Mutex<Vec<sealedoff_platform_macos::question::Answer>> = Mutex::new(Vec::new());
/// The title and text of each question asked since [`test_assistant`] last took them.
static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// How often a journey has ended all connections.
static ENDS: AtomicU64 = AtomicU64::new(0);
/// Whether the next question stays up until all connections are ended.
static STAYS: AtomicBool = AtomicBool::new(false);

/// Takes the first element out of the list, if there is one.
fn next<T>(of: &Mutex<Vec<T>>) -> Option<T> {
    let mut l = of.lock().unwrap();
    (!l.is_empty()).then(|| l.remove(0))
}

/// Returns the stored answer in place of Touch ID, or `None` if no test runs.
pub fn finger() -> Option<sealedoff_engine::assistants::Said> {
    use sealedoff_engine::assistants::Said;
    enabled().then(|| next(&FINGERS).unwrap_or(Said::Nothing))
}

/// Returns the stored answer to an assistant's question, or `None` if no test runs. The question is
/// noted.
pub fn question(title: &str, body: &str) -> Option<sealedoff_platform_macos::question::Answer> {
    use sealedoff_platform_macos::question::Answer;
    enabled().then(|| {
        use std::sync::atomic::Ordering::SeqCst;
        let ends = ENDS.load(SeqCst);
        ASKED.lock().unwrap().push(format!("{title}\n{body}"));
        // A question that has to stay up waits here for the connections to end, but no longer than
        // 30 seconds.
        if STAYS.swap(false, SeqCst) {
            for _ in 0..300 {
                if ENDS.load(SeqCst) != ends {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        next(&ANSWERS).unwrap_or(Answer::None)
    })
}

/// Stores the next answers and returns the questions asked so far.
///
/// A finger or an answer is `yes`, `no` or `nothing`. The answer `late-yes` is a yes that comes
/// only after the connection was ended.
#[command]
pub fn test_assistant(fingers: Vec<String>, answers: Vec<String>) -> Vec<String> {
    use sealedoff_engine::assistants::Said;
    use sealedoff_platform_macos::question::Answer;
    *FINGERS.lock().unwrap() = fingers
        .iter()
        .map(|f| match f.as_str() {
            "yes" => Said::Yes,
            "no" => Said::No,
            _ => Said::Nothing,
        })
        .collect();
    *ANSWERS.lock().unwrap() = answers
        .iter()
        .map(|a| match a.as_str() {
            "yes" => Answer::Yes,
            "late-yes" => {
                STAYS.store(true, Ordering::SeqCst);
                Answer::Yes
            }
            "no" => Answer::No,
            _ => Answer::None,
        })
        .collect();
    std::mem::take(&mut *ASKED.lock().unwrap())
}

/// The questions that the engine asked before the app changed something, and whether the next one is
/// answered with a no.
static SURE: Mutex<(Vec<String>, bool)> = Mutex::new((Vec::new(), false));

/// Notes a question before the app changes something, and answers it: yes, unless the test wants a no.
/// Returns `None` if no test runs.
pub fn sure(title: &str, body: &str) -> Option<bool> {
    enabled().then(|| {
        let mut s = SURE.lock().unwrap();
        s.0.push(format!("{title}\n{body}"));
        !std::mem::take(&mut s.1)
    })
}

/// Returns the questions that the engine asked since the last call. With `no`, the next one is
/// answered with a no, however often this is called before it comes.
#[command]
pub fn test_sure(no: bool) -> Vec<String> {
    let mut s = SURE.lock().unwrap();
    s.1 |= no;
    std::mem::take(&mut s.0)
}

/// Runs the real tool as an assistant would, and returns its exit code and what it printed.
///
/// Without `lines` it is used as a command in a shell. With `lines` it gets them on its standard
/// input, as an assistant does that uses it over MCP.
#[command]
pub async fn test_assistant_tool(
    args: Vec<String>,
    lines: Option<Vec<String>>,
) -> Result<(i32, String), String> {
    crate::shell::spawn_blocking(move || {
        let tool = crate::engine::ask_tool()?;
        use std::process::Stdio;
        let mut child = std::process::Command::new(tool)
            .args(args)
            .stdin(if lines.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut told = String::new();
        if let (Some(l), Some(mut to), Some(from)) =
            (lines, child.stdin.take(), child.stdout.as_mut())
        {
            use std::io::{BufRead, BufReader, Write};
            to.write_all((l.join("\n") + "\n").as_bytes())
                .map_err(|e| e.to_string())?;
            // The tool's input stays open until every request has its answer. An assistant that
            // closes the input is taken to have gone, and whatever it waits for is ended.
            let asked = l.iter().filter(|l| l.contains("\"id\":")).count();
            let mut from = BufReader::new(from);
            for _ in 0..asked {
                if from.read_line(&mut told).map_err(|e| e.to_string())? == 0 {
                    break;
                }
            }
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        told.push_str(&String::from_utf8_lossy(&out.stdout));
        Ok((out.status.code().unwrap_or(-1), told))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Ends every assistant's connection, as happens when the Mac locks.
#[command]
pub fn test_assistants_end() {
    crate::control::end_all();
    ENDS.fetch_add(1, Ordering::SeqCst);
}
