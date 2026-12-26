//! Shows the login screen without logging anybody in. The password is `chick`.
//!
//! The login screen covers everything and takes the keyboard, so run this in a window:
//!
//! ```text
//! cargo build -p chick-greet --bins --examples
//! cargo run -p chick-wm -- --kiosk target/debug/examples/fake-daemon
//! ```

use std::error::Error;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use chick_greet::SOCKET_VARIABLE;
use chick_greet::message::{Channel, ToDaemon, ToScreen, listen_at};
use chick_greet::wait::wait_for;

fn main() -> Result<(), Box<dyn Error>> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let name = format!("chick-greet-fake-{}", std::process::id());
    let socket = PathBuf::from(folder).join(name);
    let listener = listen_at(&socket)?;

    let own = std::env::current_exe()?;
    let programs = own.parent().and_then(|folder| folder.parent());
    let program = programs.ok_or("no folder")?.join("chick-greet");
    let mut screen = Command::new(program)
        .env(SOCKET_VARIABLE, &socket)
        .spawn()?;

    let connected = wait_for(listener.as_fd(), Some(Duration::from_secs(10)))?;
    std::fs::remove_file(&socket)?;
    if connected && let Some(channel) = Channel::accept(&listener)? {
        let result = serve(&channel);
        println!("the end: {result:?}");
    }
    let _ = screen.kill();
    screen.wait()?;
    Ok(())
}

fn serve(channel: &Channel) -> Result<(), Box<dyn Error>> {
    loop {
        wait_for(channel.as_fd(), None)?;
        let Some(message) = channel.receive()? else {
            continue;
        };
        match message {
            ToDaemon::Hello => channel.send(&ToScreen::Welcome {
                user: std::env::var("FAKE_USER").unwrap_or_default(),
                session: "mango".into(),
                notice: std::env::var("FAKE_NOTICE").unwrap_or_default(),
            })?,
            ToDaemon::Login(login) => {
                let right = login.password.as_bytes() == b"chick";
                println!("{} wants {}: {right}", login.user, login.session);
                // Like PAM.
                std::thread::sleep(Duration::from_secs(1));
                if right {
                    channel.send(&ToScreen::Accepted)?;
                    std::thread::sleep(Duration::from_secs(1));
                    return Ok(());
                }
                channel.send(&ToScreen::Refused("Wrong password".into()))?;
            }
            ToDaemon::PowerOff | ToDaemon::Reboot => {
                println!("would turn off or restart");
                channel.send(&ToScreen::Refused("Not in a test".into()))?;
            }
        }
    }
}
