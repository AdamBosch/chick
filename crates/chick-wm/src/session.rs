//! What belongs to logging in and out, with `--session`.
//!
//! Programs that D-Bus or systemd start have to know which display to use, and some of
//! them wait for a desktop to be there at all.

use std::process::{Command, Stdio};

use smithay::reexports::calloop::channel::{self, Event};

use crate::state::State;

/// Installed next to the entry for the login manager.
const TARGET: &str = "chick-session.target";

impl State {
    /// Prepares the session, and then starts the programs from the config.
    pub fn begin_session(&mut self) {
        let environment = self.environment();
        let names: Vec<&str> = environment.iter().map(|(name, _)| *name).collect();
        let mut tell = Command::new("dbus-update-activation-environment");
        tell.arg("--systemd").args(names);
        let mut start = Command::new("systemctl");
        start.args(["--user", "start", TARGET]);
        for command in [&mut tell, &mut start] {
            command.envs(environment.iter().map(|(name, value)| (name, value)));
        }

        let (done, wait) = channel::channel();
        let result = self
            .loop_handle
            .insert_source(wait, |event, (), state| match event {
                Event::Msg(()) => {
                    for command in state.config.autostart.clone() {
                        state.start_shell(&command);
                    }
                }
                Event::Closed => {}
            });
        if let Err(error) = result {
            tracing::error!("cannot start the programs from the config: {error}");
        }
        // Drawing cannot wait for these, but the programs have to.
        std::thread::spawn(move || {
            run(tell);
            // It may still be there if the last session crashed.
            stop_target();
            run(start);
            // Fails if the compositor ended already.
            let _ = done.send(());
        });
    }

    /// The next desktop should not find what belonged to this one.
    pub fn end_session(&self) {
        stop_target();
        let mut forget = Command::new("systemctl");
        forget.args(["--user", "unset-environment"]);
        forget.args(self.environment().iter().map(|(name, _)| name));
        run(forget);
    }
}

fn stop_target() {
    let mut stop = Command::new("systemctl");
    stop.args(["--user", "stop", TARGET]);
    run(stop);
}

/// Without these programs, or without systemd, the desktop still works.
fn run(mut command: Command) {
    let name = format!("{command:?}");
    command.stdin(Stdio::null()).stdout(Stdio::null());
    match command.stderr(Stdio::piped()).output() {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stderr);
            tracing::warn!("{name} failed: {}", text.trim());
        }
        Err(error) => tracing::warn!("cannot run {name}: {error}"),
    }
}
